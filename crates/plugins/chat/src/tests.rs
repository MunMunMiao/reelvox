mod v2_settings;
mod v2_ui;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, Entity, Global, Pixels, RenderImage, SharedString, Size, TestAppContext,
    Window, px, size,
};
use rv_app::{AppService, AppServiceConfig};
use rv_components::ToastTone;
use rv_core::{
    ConversationSummary, CreateConversationInput, CreateProviderInput, Locale, ModelSource,
    ProviderKind, ProviderModelEntry, RenameConversationParams, TabRecord, WorklistSummary,
};
use rv_plugin_api::{
    CoverLoad, HostEvent, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind,
    LaunchPlan, LauncherContribution, MenuContext, PlayerSnapshot, PluginHost, ReopenAction,
    ResolvedTrackMenuItem, SelectionScope, SurfaceKind, TabVisibility, encode_state,
};
use rv_ui_kit::theme::MonoTheme;
use serde_json::Value;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::{ChatTabState, ChatView, module, session_run_id, test_support};

macro_rules! unused_services {
    ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
            unreachable!("unused test host service: {}", stringify!($name))
        })*
    };
}

pub(super) struct TempDir {
    pub(super) path: PathBuf,
}

impl TempDir {
    pub(super) fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rv-plugin-chat-test-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct TokioWake(Rc<Receiver<()>>);

impl Global for TokioWake {}

pub(super) fn init_runtime(cx: &mut TestAppContext) -> (PathBuf, Handle) {
    cx.background_executor.allow_parking();
    let dir = TempDir::new();
    let path = dir.path.clone();
    let (wake, parked) = sync_channel(1);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .on_thread_park(move || {
            let _ = wake.try_send(());
        })
        .enable_all()
        .build()
        .unwrap();
    let handle = runtime.handle().clone();
    cx.update(|cx| cx.set_global(TokioWake(Rc::new(parked))));
    cx.on_quit(move || {
        drop(runtime);
        drop(dir);
    });
    (path, handle)
}

#[track_caller]
pub(super) fn until(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
    const SLICE: Duration = Duration::from_millis(10);
    let parked = cx.read(|cx| cx.global::<TokioWake>().0.clone());
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for _ in 0..4 {
            cx.run_until_parked();
            if ready(cx) {
                return;
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for UI work");
        let woke = parked.recv_timeout(remaining.min(SLICE));
        assert!(
            !matches!(woke, Err(RecvTimeoutError::Disconnected)),
            "the test's Tokio runtime shut down while waiting for UI work"
        );
    }
}

pub(super) struct FakeHost {
    pub(super) app: Arc<AppService>,
    pub(super) runtime: Handle,
    pub(super) events: Entity<HostEventBus>,
    pub(super) tabs: RefCell<BTreeMap<String, TabRecord>>,
    pub(super) title_updates: RefCell<Vec<(String, Option<String>)>>,
    pub(super) rebind_calls: RefCell<Vec<(String, String)>>,
    pub(super) launch_defaults: RefCell<Vec<&'static str>>,
    pub(super) commands: RefCell<Vec<(&'static str, &'static str, Invocation)>>,
    pub(super) closed_tabs: RefCell<Vec<String>>,
    pub(super) opened_settings: RefCell<Vec<(&'static str, &'static str)>>,
    pub(super) catalog_bumps: RefCell<usize>,
    pub(super) selected_tracks: RefCell<Arc<[i64]>>,
    pub(super) active_track: RefCell<Option<(i64, String)>>,
    pub(super) worklists_list: RefCell<Vec<WorklistSummary>>,
    pub(super) active_worklist: RefCell<Option<i64>>,
    pub(super) last_batch_id: RefCell<Option<i64>>,
    pub(super) locale_override: RefCell<Locale>,
    next_keep_alive: RefCell<u64>,
    next_task: RefCell<u64>,
}

impl FakeHost {
    pub(super) fn new(
        app: Arc<AppService>,
        runtime: Handle,
        events: Entity<HostEventBus>,
        tabs: Vec<TabRecord>,
    ) -> Rc<Self> {
        let map = tabs
            .into_iter()
            .map(|tab| (tab.id.clone(), tab))
            .collect::<BTreeMap<_, _>>();
        Rc::new(Self {
            app,
            runtime,
            events,
            tabs: RefCell::new(map),
            title_updates: RefCell::default(),
            rebind_calls: RefCell::default(),
            launch_defaults: RefCell::default(),
            commands: RefCell::default(),
            closed_tabs: RefCell::default(),
            opened_settings: RefCell::default(),
            catalog_bumps: RefCell::new(0),
            selected_tracks: RefCell::new(Arc::from([])),
            active_track: RefCell::new(None),
            worklists_list: RefCell::default(),
            active_worklist: RefCell::new(None),
            last_batch_id: RefCell::new(None),
            locale_override: RefCell::new(Locale::EnUs),
            next_keep_alive: RefCell::new(1),
            next_task: RefCell::new(1),
        })
    }

    fn emit_tab_changed(&self, tab_id: &str, cx: &mut App) {
        let tab_id: SharedString = tab_id.to_owned().into();
        self.events.update(cx, |_, cx| {
            cx.emit(HostEvent::TabStateChanged { tab_id });
        });
    }
}

impl HostServices for FakeHost {
    fn app(&self, _cx: &App) -> Arc<AppService> {
        Arc::clone(&self.app)
    }

    fn tokio(&self, _cx: &App) -> Handle {
        self.runtime.clone()
    }

    fn locale(&self, _cx: &App) -> Locale {
        *self.locale_override.borrow()
    }

    fn theme(&self, _cx: &App) -> MonoTheme {
        MonoTheme::resolve(
            rv_core::ColorThemeId::ArchivalStone,
            rv_core::ThemePreference::Dark,
            true,
        )
    }

    fn is_rtl(&self, _cx: &App) -> bool {
        false
    }

    fn note_text_editing(&self, _active: bool, _cx: &mut App) {}

    fn pane_size(&self, _tab_id: &str, window: &Window, _cx: &App) -> Size<Pixels> {
        window.viewport_size()
    }

    fn events(&self, _cx: &App) -> Entity<HostEventBus> {
        self.events.clone()
    }

    fn tab(&self, tab_id: &str, _cx: &App) -> Option<TabRecord> {
        self.tabs.borrow().get(tab_id).cloned()
    }

    fn set_tab_state(&self, tab_id: &str, state: Value, cx: &mut App) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state;
            self.emit_tab_changed(tab_id, cx);
        }
    }

    fn set_tab_state_quiet(&self, tab_id: &str, state: Value, _cx: &mut App) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state;
        }
    }

    fn set_tab_state_and_title(
        &self,
        tab_id: &str,
        state: Value,
        title: Option<String>,
        cx: &mut App,
    ) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state;
            tab.title = title;
            self.emit_tab_changed(tab_id, cx);
        }
    }

    fn set_tab_title(&self, tab_id: &str, title: Option<String>, cx: &mut App) {
        self.title_updates
            .borrow_mut()
            .push((tab_id.to_owned(), title.clone()));
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.title = title;
            self.emit_tab_changed(tab_id, cx);
        }
    }

    fn has_running_tab(&self, entry_id: &str, run_id: &str, _cx: &App) -> bool {
        self.tabs
            .borrow()
            .values()
            .any(|tab| tab.plugin == entry_id && tab.run_id == run_id)
    }

    fn rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, cx: &mut App) -> bool {
        self.rebind_calls
            .borrow_mut()
            .push((tab_id.to_owned(), new_run_id.clone()));
        if new_run_id.is_empty() {
            return false;
        }
        let mut tabs = self.tabs.borrow_mut();
        let Some(plugin) = tabs.get(tab_id).map(|tab| tab.plugin.clone()) else {
            return false;
        };
        if tabs
            .values()
            .any(|tab| tab.id != tab_id && tab.plugin == plugin && tab.run_id == new_run_id)
        {
            return false;
        }
        if let Some(tab) = tabs.get_mut(tab_id) {
            tab.run_id = new_run_id;
            drop(tabs);
            self.emit_tab_changed(tab_id, cx);
            true
        } else {
            false
        }
    }

    fn launch_default(&self, entry_id: &'static str, _cx: &mut App) {
        self.launch_defaults.borrow_mut().push(entry_id);
    }

    fn close_tab(&self, tab_id: &str, _cx: &mut App) {
        self.closed_tabs.borrow_mut().push(tab_id.to_owned());
        self.tabs.borrow_mut().remove(tab_id);
    }

    fn acquire_keep_alive(
        &self,
        _tab_id: &str,
        _kind: KeepAliveKind,
        _ttl: Duration,
        _cx: &mut App,
    ) -> KeepAliveId {
        let mut next = self.next_keep_alive.borrow_mut();
        let id = *next;
        *next += 1;
        KeepAliveId(id)
    }

    fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool {
        true
    }

    fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App) {}

    fn register_tab_task(
        &self,
        _tab_id: &str,
        _abort: AbortHandle,
        _cancel: Option<Box<dyn FnOnce() + Send>>,
        _keep_alive: Option<KeepAliveId>,
        _cx: &mut App,
    ) -> u64 {
        let mut next = self.next_task.borrow_mut();
        let id = *next;
        *next += 1;
        id
    }

    fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App) {}

    fn worklists(&self, _cx: &App) -> Vec<WorklistSummary> {
        self.worklists_list.borrow().clone()
    }

    fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
        *self.active_worklist.borrow()
    }

    fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]> {
        Arc::clone(&self.selected_tracks.borrow())
    }

    fn active_track_id(&self, _cx: &App) -> Option<i64> {
        self.active_track.borrow().as_ref().map(|(id, _)| *id)
    }

    fn cached_track_title(&self, track_id: i64, _cx: &App) -> Option<String> {
        self.active_track
            .borrow()
            .as_ref()
            .filter(|(id, _)| *id == track_id)
            .map(|(_, title)| title.clone())
    }

    fn last_edit_batch_id(&self, _cx: &App) -> Option<i64> {
        *self.last_batch_id.borrow()
    }

    fn set_last_edit_batch_id(&self, id: Option<i64>, _cx: &mut App) {
        *self.last_batch_id.borrow_mut() = id;
    }

    fn reload_after_write(&self, _cx: &mut App) {}

    fn open_settings_page(&self, plugin: &'static str, page: &'static str, _cx: &mut App) {
        self.opened_settings.borrow_mut().push((plugin, page));
    }

    fn bump_ai_catalog(&self, cx: &mut App) {
        *self.catalog_bumps.borrow_mut() += 1;
        self.events.update(cx, |_, cx| {
            cx.emit(HostEvent::AiCatalogChanged);
        });
    }

    fn native_dialogs_enabled(&self, _cx: &App) -> bool {
        false
    }

    fn drafts_changed(&self, _cx: &mut App) {}

    fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App) {}

    fn reload_library(&self, _cx: &mut App) {}

    fn modal_open(&self, _cx: &App) -> bool {
        false
    }

    fn run_plugin_command(
        &self,
        plugin: &'static str,
        command: &'static str,
        invocation: Invocation,
        _cx: &mut App,
    ) {
        self.commands
            .borrow_mut()
            .push((plugin, command, invocation));
    }

    fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App) {}

    unused_services! {
        fn cover_thumbnail(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> Option<Arc<RenderImage>>;
        fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> CoverLoad;
        fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
        fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
        fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
        fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
        fn player(&self, _cx: &App) -> PlayerSnapshot;
        fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
        fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
        fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
        fn search_query(&self, _cx: &App) -> Option<SharedString>;
    }
}

pub(super) fn tab_record(id: &str, run_id: &str, conversation_id: Option<i64>) -> TabRecord {
    TabRecord {
        id: id.to_owned(),
        plugin: "chat".to_owned(),
        run_id: run_id.to_owned(),
        title: None,
        state: encode_state(&ChatTabState {
            conversation_id,
            ..ChatTabState::default()
        }),
    }
}

pub(super) fn seed_local_provider(app: &AppService, model_id: &str) -> rv_core::ProviderSummary {
    app.providers_create(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "Local OpenAI".into(),
        openai_api_mode: None,
        api_url: Some("http://127.0.0.1:9/v1".into()),
        models_url: None,
        models: Some(vec![ProviderModelEntry {
            id: model_id.to_owned(),
            display_name: Some(model_id.to_owned()),
            enabled: true,
            source: ModelSource::Manual,
            supported_reasoning_efforts: vec![],
        }]),
        options: None,
        enabled: Some(true),
        api_key: None,
    })
    .unwrap()
}

pub(super) fn boot_chat(
    cx: &mut TestAppContext,
    tabs: Vec<TabRecord>,
    active_tab_id: &str,
) -> (
    Arc<AppService>,
    Rc<FakeHost>,
    gpui_kit::AnyWindowHandle,
    Entity<ChatView>,
) {
    let (dir, runtime) = init_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let host = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let events = cx.new(|_| HostEventBus);
        FakeHost::new(Arc::clone(&app), runtime, events, tabs)
    });
    let plugin_host = PluginHost::new(host.clone(), Some(active_tab_id.to_owned().into()));
    let (window, pane) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(800.), px(600.))),
        |window, cx| cx.new(|cx| ChatView::new(plugin_host, window, cx)),
    );
    (app, host, window, pane)
}

#[gpui_kit::test]
fn module_manifest_and_open_session_plan_follow_contract(cx: &mut TestAppContext) {
    let (dir, runtime) = init_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let host_services = cx.update(|cx| {
        let events = cx.new(|_| HostEventBus);
        FakeHost::new(app, runtime, events, Vec::new())
    });
    let host = PluginHost::new(host_services, None);

    let chat_module = module();
    assert_eq!(chat_module.id(), "chat");
    assert_eq!(chat_module.name_key(), "chat.name");
    assert_eq!(rv_i18n::t(Locale::ZhHans, "chat.name"), "AI");
    assert_eq!(rv_i18n::t(Locale::EnUs, "chat.name"), "AI");
    assert_eq!(
        chat_module
            .settings_pages()
            .iter()
            .map(|page| page.id)
            .collect::<Vec<_>>(),
        vec!["providers", "skills", "mcp"]
    );
    assert_eq!(chat_module.entries().len(), 1);

    let entry = &chat_module.entries()[0];
    let manifest = entry.manifest();
    assert_eq!(manifest.id, "chat");
    assert_eq!(manifest.module_id, "chat");
    assert_eq!(manifest.name_key, "chat.name");
    assert_eq!(manifest.selection, SelectionScope::Any);
    assert_eq!(
        manifest.surface,
        SurfaceKind::CanvasBlock {
            default_span: (16, 28),
        }
    );
    assert_eq!(manifest.min_size, size(px(220.), px(220.)));
    assert!(manifest.menu_items.is_empty());
    assert_eq!(
        manifest.launcher,
        Some(LauncherContribution {
            run_id: "new",
            command_label_key: "shell.dock.newChat",
            keywords: &["new AI session", "conversation"],
        })
    );
    assert_eq!(manifest.commands.len(), 2);
    assert_eq!(manifest.commands[0].id, "open-session");
    assert_eq!(manifest.commands[0].selection, SelectionScope::Any);
    assert!(manifest.commands[0].hidden);
    assert_eq!(manifest.commands[1].id, "ask-prompt");
    assert_eq!(manifest.commands[1].selection, SelectionScope::Any);
    assert!(manifest.commands[1].hidden);

    assert_eq!(session_run_id(42), "session:42");
    assert_eq!(test_support::session_run_id(42), "session:42");

    cx.update(|cx| {
        assert_eq!(
            entry.plan_default(&host, cx),
            Some(LaunchPlan {
                run_id: "new".to_owned(),
                state: Value::Null,
                title: None,
            })
        );
        for invalid in [
            None,
            Some(""),
            Some("   "),
            Some("0"),
            Some("-3"),
            Some("abc"),
        ] {
            assert_eq!(
                entry.plan_command(
                    "open-session",
                    Invocation {
                        track_ids: vec![],
                        worklist_id: None,
                        arg: invalid.map(Into::into),
                    },
                    &host,
                    cx,
                ),
                None,
                "invalid arg {invalid:?} should be rejected"
            );
        }
        assert_eq!(
            entry.plan_command(
                "unknown",
                Invocation {
                    track_ids: vec![],
                    worklist_id: None,
                    arg: Some("42".into()),
                },
                &host,
                cx,
            ),
            None
        );
        assert_eq!(
            entry.plan_command(
                "open-session",
                Invocation {
                    track_ids: vec![],
                    worklist_id: None,
                    arg: Some("42".into()),
                },
                &host,
                cx,
            ),
            Some(LaunchPlan {
                run_id: "session:42".to_owned(),
                state: encode_state(&ChatTabState {
                    conversation_id: Some(42),
                    ..ChatTabState::default()
                }),
                title: None,
            })
        );
    });

    let tab_new = tab_record("t1", "new", None);
    let tab_42 = tab_record("t1", "session:42", Some(42));
    let mut tab_42_renamed = tab_record("t1", "session:42", Some(42));
    tab_42_renamed.title = Some("Renamed".to_owned());
    let tab_99 = tab_record("t1", "session:99", Some(99));

    assert!(!entry.tab_subject_changed(&tab_new, &tab_42));
    assert!(!entry.tab_subject_changed(&tab_new, &tab_new));
    assert!(!entry.tab_subject_changed(&tab_42, &tab_42_renamed));
    assert!(entry.tab_subject_changed(&tab_42, &tab_99));
    assert!(entry.tab_subject_changed(&tab_42, &tab_new));
}

#[gpui_kit::test]
async fn blank_new_tab_keeps_none_title_and_promotes_in_place_on_first_prompt(
    cx: &mut TestAppContext,
) {
    let (app, host, window, pane) =
        boot_chat(cx, vec![tab_record("tab-new", "new", None)], "tab-new");
    let provider = seed_local_provider(&app, "gpt-5.4");
    until(cx, |cx| cx.read(|cx| pane.read(cx).catalog_loaded));

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.providers = app.providers_list().unwrap();
            pane.catalog_loaded = true;
            pane.chat.provider_id = Some(provider.id);
            pane.chat.model = Some("gpt-5.4".into());
            pane.chat.draft = "Hello".into();
            pane.write_chat(cx);
        });
        assert_eq!(host.tabs.borrow()["tab-new"].title, None);
        assert_eq!(host.tabs.borrow()["tab-new"].run_id, "new");
    });

    let (gate_tx, gate_rx) = tokio::sync::oneshot::channel();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.start_gate = Some(gate_rx);
            pane.submit_text("First prompt".into(), true, cx);
        });
    });
    until(cx, |cx| {
        cx.read(|cx| pane.read(cx).chat.conversation_id.is_some())
    });

    let conv_id = cx.update(|cx| {
        let view = pane.read(cx);
        let id = view.chat.conversation_id.unwrap();
        let tab = &host.tabs.borrow()["tab-new"];
        assert_eq!(tab.run_id, session_run_id(id));
        assert_eq!(tab.title.as_deref(), Some("New Chat"));
        assert_eq!(view.tab_title, "New Chat");
        assert!(view.local_runs.contains_key(&Some(id)));
        id
    });

    app.agent_conversation_rename(&RenameConversationParams {
        conversation_id: conv_id,
        title: "Synced Title".into(),
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.conversations_epoch = pane.conversations_epoch.wrapping_add(1);
            pane.reload_conversations(cx);
        });
    });
    until(cx, |_| {
        host.tabs.borrow()["tab-new"].title.as_deref() == Some("Synced Title")
    });

    let _ = gate_tx.send(());
    until(cx, |cx| {
        cx.read(|cx| {
            let view = pane.read(cx);
            !view.busy_action && !view.is_streaming()
        })
    });

    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.begin_rename(cx);
            pane.rename.update(cx, |input, cx| {
                input.set_value("Renamed Via Commit".to_owned(), window, cx);
            });
            pane.commit_rename(cx);
        });
    })
    .unwrap();
    until(cx, |_| {
        host.tabs.borrow()["tab-new"].title.as_deref() == Some("Renamed Via Commit")
    });
    cx.update(|cx| {
        assert_eq!(pane.read(cx).tab_title, "Renamed Via Commit");
        assert!(host.title_updates.borrow().iter().any(|(id, title)| {
            id == "tab-new" && title.as_deref() == Some("Renamed Via Commit")
        }));
    });

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            let mut renamed = ConversationSummary {
                id: conv_id,
                title: Some("Renamed Title".into()),
                provider_id: provider.id,
                model: "gpt-5.4".into(),
                worklist_id: None,
                created_at: "2026-12-07T00:00:00Z".into(),
                message_count: 1,
            };
            renamed.title = Some("   ".into());
            assert_eq!(
                pane.resolve_session_title(renamed.title.as_deref(), cx),
                "New Chat"
            );
        });
    });
}

#[gpui_kit::test]
async fn select_conversation_focuses_running_rebinds_new_or_opens_sibling(cx: &mut TestAppContext) {
    let (app, host, _window, pane) = boot_chat(
        cx,
        vec![
            tab_record("tab-new", "new", None),
            tab_record("tab-open", "session:2", Some(2)),
        ],
        "tab-new",
    );
    let provider = seed_local_provider(&app, "gpt-5.4");
    let s1 = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-5.4".into()),
            title: Some("Session One".into()),
            worklist_id: None,
        })
        .unwrap();
    let s2 = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-5.4".into()),
            title: Some("Session Two".into()),
            worklist_id: None,
        })
        .unwrap();
    let s3 = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-5.4".into()),
            title: None,
            worklist_id: None,
        })
        .unwrap();
    cx.update(|cx| {
        host.rebind_tab_run_id("tab-open", session_run_id(s2.id), cx);
    });
    until(cx, |cx| cx.read(|cx| pane.read(cx).catalog_loaded));

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.conversations = app
                .agent_conversations_list(&rv_core::ConversationsListParams { worklist_id: None })
                .unwrap();
            pane.select_conversation(s2.id, cx);
        });
        assert_eq!(pane.read(cx).chat.conversation_id, None);
        assert_eq!(host.tabs.borrow()["tab-new"].run_id, "new");
        let commands = host.commands.borrow();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].0, "chat");
        assert_eq!(commands[0].1, "open-session");
        assert_eq!(
            commands[0].2.arg.as_deref(),
            Some(s2.id.to_string().as_str())
        );
    });

    cx.update(|cx| {
        host.commands.borrow_mut().clear();
        pane.update(cx, |pane, cx| {
            pane.select_conversation(s1.id, cx);
        });
        assert_eq!(pane.read(cx).chat.conversation_id, Some(s1.id));
        assert_eq!(host.tabs.borrow()["tab-new"].run_id, session_run_id(s1.id));
        assert_eq!(
            host.tabs.borrow()["tab-new"].title.as_deref(),
            Some("Session One")
        );
        assert!(host.commands.borrow().is_empty());

        pane.update(cx, |pane, cx| {
            pane.select_conversation(s3.id, cx);
        });
        assert_eq!(pane.read(cx).chat.conversation_id, Some(s1.id));
        let commands = host.commands.borrow();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].1, "open-session");
        assert_eq!(
            commands[0].2.arg.as_deref(),
            Some(s3.id.to_string().as_str())
        );

        pane.update(cx, |pane, cx| {
            pane.history_open = true;
            pane.new_chat(cx);
        });
        assert!(!pane.read(cx).history_open);
        assert_eq!(pane.read(cx).chat.conversation_id, Some(s1.id));
        assert_eq!(*host.launch_defaults.borrow(), vec!["chat"]);
    });

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.delete_active(cx);
        });
    });
    until(cx, |_| host.closed_tabs.borrow().len() == 1);
    assert_eq!(*host.closed_tabs.borrow(), vec!["tab-new".to_owned()]);
}

#[test]
fn cached_markdown_refs_fast_path_matches_full_parse_across_edge_cases() {
    let cases = [
        "",
        "Plain assistant reply with **bold**, *italic*, headings, and unicode 音乐 العربية.",
        "- item one\n- item two\n  continuation line\n> quoted text",
        "    indented_code_block()",
        "\ttab_indented_code()",
        "```rust\nfn main() {}\n```",
        "~~~\ncode\n~~~",
        "See [docs](https://example.com) and [ref][1].\n\n[1]: https://example.org",
        "Autolinks: <https://example.com> https://example.org www.example.net WWW.EXAMPLE.COM mail@example.com",
        ">     quoted indented code",
        "- item\n\n      list indented code",
    ];
    for case in cases {
        let fast = crate::transcript_cache::cached_markdown_refs(case);
        let full = crate::transcript_cache::parse_markdown_refs_uncached(case);
        assert_eq!(fast.0, full.0, "code_offsets mismatch for: {case:?}");
        assert_eq!(fast.1, full.1, "links mismatch for: {case:?}");
        assert_eq!(fast.2, full.2, "code_blocks mismatch for: {case:?}");
    }
}

#[test]
#[ignore = "benchmark: measures streaming markdown_refs fast path vs uncached AST parse"]
fn bench_streaming_markdown_refs() {
    use std::time::Instant;
    let paragraph = "I checked the selected albums and normalized the disc and track numbers. \
        The classical recordings now group cleanly by conductor and orchestra, with lossless FLAC \
        artwork preserved across all tracks. ";
    let full_text = paragraph.repeat(12);
    let prefixes: Vec<&str> = (1..=300)
        .map(|i| &full_text[..(i * full_text.len() / 300)])
        .collect();

    let t0 = Instant::now();
    let mut checksum = 0usize;
    for &p in &prefixes {
        let (o, l, b) = crate::transcript_cache::parse_markdown_refs_uncached(p);
        checksum += o.len() + l.len() + b.len();
    }
    let full_us = t0.elapsed().as_micros();

    let t1 = Instant::now();
    for &p in &prefixes {
        let (o, l, b) = crate::transcript_cache::cached_markdown_refs(p);
        checksum += o.len() + l.len() + b.len();
    }
    let fast_us = t1.elapsed().as_micros();
    assert_eq!(checksum, 0);
    println!(
        "\n=== CHAT STREAMING MARKDOWN REFS BENCHMARK ===\n\
         300_token_prefixes_full_ast_us={full_us} fast_path_us={fast_us} speedup={:.1}x",
        full_us as f64 / fast_us.max(1) as f64
    );
}

#[gpui_kit::test]
fn ask_prompt_plan_command_and_on_reopen_preserve_tab_state_and_sync_focused_composer(
    cx: &mut TestAppContext,
) {
    let (dir, runtime) = init_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let existing_state = ChatTabState {
        conversation_id: Some(77),
        draft: "old draft".to_owned(),
        provider_id: Some(5),
        model: Some("gpt-5".to_owned()),
        reasoning_effort: Some(rv_core::ReasoningEffort::High),
        attached_skills: vec!["audio-forensics".to_owned()],
    };
    let existing_tab = TabRecord {
        id: "tab-existing".to_owned(),
        plugin: "chat".to_owned(),
        run_id: "new".to_owned(),
        title: Some("Audio Audit".to_owned()),
        state: encode_state(&existing_state),
    };
    let host_services = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let events = cx.new(|_| HostEventBus);
        FakeHost::new(app, runtime, events, vec![existing_tab.clone()])
    });
    let host = PluginHost::new(host_services.clone(), Some("tab-existing".into()));
    let chat_module = module();
    let entry = &chat_module.entries()[0];
    let manifest = entry.manifest();
    assert_eq!(manifest.commands.len(), 2);
    let ask_cmd = manifest
        .commands
        .iter()
        .find(|cmd| cmd.id == "ask-prompt")
        .expect("ask-prompt command registered");
    assert_eq!(ask_cmd.selection, SelectionScope::Any);
    assert!(ask_cmd.hidden);

    let invocation = Invocation {
        track_ids: vec![1, 2],
        worklist_id: None,
        arg: Some("Analyze this track for brickwall cutoff".into()),
    };
    let plan = cx.update(|cx| {
        entry
            .plan_command("ask-prompt", invocation.clone(), &host, cx)
            .expect("ask-prompt plan")
    });
    assert_eq!(plan.run_id, "new");
    assert_eq!(
        plan.state,
        encode_state(&ChatTabState {
            draft: "Analyze this track for brickwall cutoff".to_owned(),
            ..ChatTabState::default()
        })
    );
    assert_eq!(plan.title, None);

    let reopen_action = cx.update(|cx| {
        entry.on_reopen(
            &existing_tab,
            Some("ask-prompt"),
            Some(&invocation),
            &plan,
            &host,
            cx,
        )
    });
    assert_eq!(reopen_action, ReopenAction::Focus);
    let updated_tab = host_services.tabs.borrow()["tab-existing"].clone();
    let decoded = ChatTabState::from_record(&updated_tab).expect("valid ChatTabState");
    assert_eq!(decoded.conversation_id, Some(77));
    assert_eq!(decoded.provider_id, Some(5));
    assert_eq!(decoded.model.as_deref(), Some("gpt-5"));
    assert_eq!(
        decoded.reasoning_effort,
        Some(rv_core::ReasoningEffort::High)
    );
    assert_eq!(decoded.attached_skills, vec!["audio-forensics".to_owned()]);
    assert_eq!(decoded.draft, "Analyze this track for brickwall cutoff");

    let (window, pane) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(800.), px(600.))),
        |window, cx| cx.new(|cx| ChatView::new(host.clone(), window, cx)),
    );
    cx.update_window(window, |_, window, cx| {
        pane.update(cx, |pane, cx| {
            pane.composer_focused = true;
            pane.draft_dirty = false;
            let next_inv = Invocation {
                track_ids: vec![],
                worklist_id: None,
                arg: Some("Tune Harman 2018 target".into()),
            };
            let snapshot_tab = host_services.tabs.borrow()["tab-existing"].clone();
            entry.on_reopen(
                &snapshot_tab,
                Some("ask-prompt"),
                Some(&next_inv),
                &plan,
                &host,
                cx,
            );
            pane.pull_tab(cx);
            assert_eq!(pane.chat.draft, "Tune Harman 2018 target");
            assert_eq!(
                pane.pending_composer.as_deref(),
                Some("Tune Harman 2018 target")
            );
            pane.prepare_inputs(window, cx);
            assert_eq!(
                pane.composer.read(cx).value().to_string(),
                "Tune Harman 2018 target"
            );
        });
    })
    .unwrap();
}
