#![forbid(unsafe_code)]
//! Built-in audio transcode plugin: pure canvas queue monitor (`transcode.queue`)
//! and standalone task dispatch window (`transcode.dispatch`).

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::{TabRecord, TranscodePresetId};
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, NativeMenuSlot, PluginCategory, PluginEntry,
    PluginHost, PluginModule, ReopenAction, SelectionScope, Shortcut, SimplePluginModule,
    SubmenuItem, SurfaceKind, encode_state,
};

mod dispatch_view;
mod queue_view;
mod results;
mod state;

pub use dispatch_view::TranscodeDispatchView;
pub use queue_view::TranscodeQueueView;
pub use state::TranscodeDispatchState;

/// Test hooks and view re-exports for shared integration tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::dispatch_view::TranscodeDispatchView;
    pub use crate::queue_view::TranscodeQueueView;
    pub use crate::state::TranscodeDispatchState;
    pub use crate::{DISPATCH_ENTRY, QUEUE_ENTRY, TRANSCODE_PLUGIN};
}

/// Module identifier for the transcode plugin.
pub const TRANSCODE_PLUGIN: &str = "transcode";
/// Entry identifier for the form-free canvas queue monitor block.
pub const QUEUE_ENTRY: &str = "transcode.queue";
/// Entry identifier for the standalone task dispatch tool window.
pub const DISPATCH_ENTRY: &str = "transcode.dispatch";

const QUEUE_RUN_ID: &str = "queue";
const DISPATCH_RUN_ID: &str = "dispatch";

const QUEUE_MIN_WIDTH: Pixels = px(220.);
const QUEUE_MIN_HEIGHT: Pixels = px(140.);
const DISPATCH_DEFAULT_WIDTH: Pixels = px(520.);
const DISPATCH_DEFAULT_HEIGHT: Pixels = px(440.);
const DISPATCH_MIN_WIDTH: Pixels = px(420.);
const DISPATCH_MIN_HEIGHT: Pixels = px(360.);

#[derive(Debug)]
struct QueueEntry(EntryManifest);

#[derive(Debug)]
struct DispatchEntry(EntryManifest);

/// Create the built-in transcode plugin module (`"transcode"`), exporting
/// `"transcode.queue"` (`CanvasBlock`) and `"transcode.dispatch"` (`ToolWindow`).
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        TRANSCODE_PLUGIN,
        "transcode.name",
        vec![Rc::new(QueueEntry::new()), Rc::new(DispatchEntry::new())],
    )
}

impl QueueEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: QUEUE_ENTRY,
            module_id: TRANSCODE_PLUGIN,
            name_key: "transcode.queue.name",
            icon: IconName::RefreshCw,
            category: PluginCategory::Tool,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: QUEUE_RUN_ID,
                command_label_key: "transcode.queue.open",
                keywords: &["ffmpeg", "convert", "transcode", "queue"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (16, 12),
            },
            min_size: size(QUEUE_MIN_WIDTH, QUEUE_MIN_HEIGHT),
            menu_items: Vec::new(),
            commands: Vec::new(),
        })
    }
}

impl PluginEntry for QueueEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| TranscodeQueueView::new(tab_id, host, cx))
            .into()
    }
}

impl DispatchEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: DISPATCH_ENTRY,
            module_id: TRANSCODE_PLUGIN,
            name_key: "transcode.dispatch.name",
            icon: IconName::RefreshCw,
            category: PluginCategory::Tool,
            selection: SelectionScope::SingleOrMulti,
            launcher: None,
            surface: SurfaceKind::ToolWindow {
                default_size: size(DISPATCH_DEFAULT_WIDTH, DISPATCH_DEFAULT_HEIGHT),
            },
            min_size: size(DISPATCH_MIN_WIDTH, DISPATCH_MIN_HEIGHT),
            menu_items: vec![
                MenuContribution {
                    id: "add",
                    group: MenuGroup::Process,
                    order: 10,
                    label_key: |_| "transcode.menu.add",
                    enabled: |ctx| !ctx.track_ids.is_empty(),
                    action: MenuItemAction::Command("add"),
                },
                MenuContribution {
                    id: "transcode-as",
                    group: MenuGroup::Process,
                    order: 20,
                    label_key: |_| "transcode.menu.transcodeAs",
                    enabled: |ctx| !ctx.track_ids.is_empty(),
                    action: MenuItemAction::Submenu(|_, _, _| {
                        TranscodePresetId::ALL
                            .into_iter()
                            .map(|preset| {
                                let id = SharedString::from(preset.as_str());
                                SubmenuItem {
                                    label: id.clone(),
                                    arg: Some(id.clone()),
                                    id,
                                    command: "add",
                                }
                            })
                            .collect()
                    }),
                },
            ],
            commands: vec![CommandContribution {
                id: "add",
                label_key: "transcode.dispatch.name",
                keywords: &["ffmpeg", "convert", "transcode"],
                shortcuts: &[Shortcut {
                    mac: "cmd-t",
                    other: "ctrl-t",
                }],
                native_menu: Some(NativeMenuSlot::Edit),
                selection: SelectionScope::SingleOrMulti,
                hidden: false,
            }],
        })
    }
}

pub(crate) fn dedup_positive_ids(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::new();
    ids.iter()
        .copied()
        .filter(|&id| id > 0 && seen.insert(id))
        .collect()
}

fn parse_preset(arg: Option<&str>) -> Option<TranscodePresetId> {
    let arg = arg?;
    TranscodePresetId::ALL
        .into_iter()
        .find(|id| id.as_str() == arg)
}

impl PluginEntry for DispatchEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| TranscodeDispatchView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        if command_id != "add" {
            return None;
        }
        let track_ids = dedup_positive_ids(&invocation.track_ids);
        if track_ids.is_empty() {
            return None;
        }
        let preset_id = parse_preset(invocation.arg.as_deref()).unwrap_or_default();
        let state = encode_state(&TranscodeDispatchState {
            preset_id,
            dest_dir: String::new(),
            target_track_ids: track_ids,
            worklist_id: invocation.worklist_id.filter(|&id| id > 0),
        });
        Some(LaunchPlan {
            run_id: DISPATCH_RUN_ID.to_owned(),
            state,
            title: None,
        })
    }

    fn on_reopen(
        &self,
        existing: &TabRecord,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        if command_id != Some("add") {
            return ReopenAction::Focus;
        }
        let Some(invocation) = invocation else {
            return ReopenAction::Stay;
        };
        let track_ids = dedup_positive_ids(&invocation.track_ids);
        if track_ids.is_empty() {
            return ReopenAction::Stay;
        }
        let mut tab = TranscodeDispatchState::from_record(existing, host, cx);
        tab.target_track_ids = track_ids;
        tab.worklist_id = invocation.worklist_id.filter(|&id| id > 0);
        if let Some(preset) = parse_preset(invocation.arg.as_deref()) {
            tab.preset_id = preset;
        }
        let state = encode_state(&tab);
        if state != existing.state {
            host.services().set_tab_state(&existing.id, state, cx);
        }
        ReopenAction::Focus
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
    use std::time::{Duration, Instant};

    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{
        App, AppContext, Entity, Global, Pixels, RenderImage, Role, SharedString, Size,
        TestAppContext, Window, px, size,
    };
    use rv_app::{
        AppService, AppServiceConfig, EnqueueTranscodeInput, HeadlessDesktopShellHooks,
        TranscodeJobPhase,
    };
    use rv_core::{
        BackendEvent, Locale, TranscodeOutcome, TranscodeOutcomeStatus, TranscodeTracksResult,
        WorklistSummary,
    };
    use rv_plugin_api::{
        CoverLoad, HostEvent, HostEventBus, HostServices, KeepAliveId, KeepAliveKind, MenuContext,
        PlayerSnapshot, ResolvedTrackMenuItem, TabVisibility, decode_state,
    };
    use rv_ui_kit::components::ToastTone;
    use rv_ui_kit::theme::MonoTheme;
    use serde_json::{Value, json};
    use tokio::runtime::Handle;
    use tokio::task::AbortHandle;

    use super::*;
    use crate::dispatch_view::TranscodeDispatchView;
    use crate::queue_view::TranscodeQueueView;
    use crate::state::TranscodeDispatchState;

    macro_rules! unused_services {
        ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
                unreachable!("unused test host service: {}", stringify!($name))
            })*
        };
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rv-plugin-transcode-test-{}-{id}",
                std::process::id()
            ));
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

    fn init_runtime(cx: &mut TestAppContext) -> (PathBuf, Handle) {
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
    fn until(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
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

    struct FakeHost {
        app: Option<Arc<AppService>>,
        runtime: Option<Handle>,
        tabs: RefCell<BTreeMap<String, TabRecord>>,
        toasts: RefCell<Vec<(String, ToastTone)>>,
        closed_tabs: RefCell<Vec<String>>,
        imported_paths: RefCell<Vec<(Vec<String>, Option<i64>)>>,
        worklists: RefCell<Vec<WorklistSummary>>,
        active_worklist: RefCell<Option<i64>>,
        events: Entity<HostEventBus>,
    }

    impl FakeHost {
        fn with_tabs(tabs: Vec<TabRecord>, cx: &mut TestAppContext) -> Rc<Self> {
            let map = tabs
                .into_iter()
                .map(|tab| (tab.id.clone(), tab))
                .collect::<BTreeMap<_, _>>();
            let events = cx.update(|cx| cx.new(|_| HostEventBus));
            Rc::new(Self {
                app: None,
                runtime: None,
                tabs: RefCell::new(map),
                toasts: RefCell::default(),
                closed_tabs: RefCell::default(),
                imported_paths: RefCell::default(),
                worklists: RefCell::default(),
                active_worklist: RefCell::default(),
                events,
            })
        }

        fn with_app(
            app: Arc<AppService>,
            runtime: Handle,
            tabs: Vec<TabRecord>,
            cx: &mut App,
        ) -> Rc<Self> {
            let map = tabs
                .into_iter()
                .map(|tab| (tab.id.clone(), tab))
                .collect::<BTreeMap<_, _>>();
            let events = cx.new(|_| HostEventBus);
            Rc::new(Self {
                app: Some(app),
                runtime: Some(runtime),
                tabs: RefCell::new(map),
                toasts: RefCell::default(),
                closed_tabs: RefCell::default(),
                imported_paths: RefCell::default(),
                worklists: RefCell::default(),
                active_worklist: RefCell::default(),
                events,
            })
        }
    }

    impl HostServices for FakeHost {
        fn app(&self, _cx: &App) -> Arc<AppService> {
            self.app.clone().expect("test app configured")
        }

        fn tokio(&self, _cx: &App) -> Handle {
            self.runtime.clone().expect("test tokio handle configured")
        }

        fn locale(&self, _cx: &App) -> Locale {
            Locale::EnUs
        }

        fn theme(&self, _cx: &App) -> MonoTheme {
            MonoTheme::resolve(
                rv_core::ColorThemeId::StudioStone,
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
                let tab_id: SharedString = tab_id.to_owned().into();
                self.events.update(cx, |_, cx| {
                    cx.emit(HostEvent::TabStateChanged { tab_id });
                });
            }
        }

        fn close_tab(&self, tab_id: &str, _cx: &mut App) {
            self.closed_tabs.borrow_mut().push(tab_id.to_owned());
            self.tabs.borrow_mut().remove(tab_id);
        }

        fn worklists(&self, _cx: &App) -> Vec<WorklistSummary> {
            self.worklists.borrow().clone()
        }

        fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
            *self.active_worklist.borrow()
        }

        fn import_paths_to_worklist(
            &self,
            paths: Vec<String>,
            worklist_id: Option<i64>,
            _cx: &mut App,
        ) {
            self.imported_paths.borrow_mut().push((paths, worklist_id));
        }

        fn register_tab_task(
            &self,
            _tab_id: &str,
            _abort: AbortHandle,
            _cancel: Option<Box<dyn FnOnce() + Send>>,
            _keep_alive: Option<KeepAliveId>,
            _cx: &mut App,
        ) -> u64 {
            1
        }

        fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App) {}

        fn native_dialogs_enabled(&self, _cx: &App) -> bool {
            false
        }

        fn push_toast(&self, message: String, tone: ToastTone, _cx: &mut App) {
            self.toasts.borrow_mut().push((message, tone));
        }

        unused_services! {
            fn cover_thumbnail(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> Option<Arc<RenderImage>>;
            fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> CoverLoad;
            fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
            fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
            fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
            fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
            fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
            fn drafts_changed(&self, _cx: &mut App);
            fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
            fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
            fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
            fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
            fn acquire_keep_alive(&self, _tab_id: &str, _kind: KeepAliveKind, _ttl: Duration, _cx: &mut App) -> KeepAliveId;
            fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
            fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App);
            fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
            fn active_track_id(&self, _cx: &App) -> Option<i64>;
            fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
            fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
            fn reload_library(&self, _cx: &mut App);
            fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
            fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
            fn reload_after_write(&self, _cx: &mut App);
            fn modal_open(&self, _cx: &App) -> bool;
            fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
            fn bump_ai_catalog(&self, _cx: &mut App);
            fn player(&self, _cx: &App) -> PlayerSnapshot;
            fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
            fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
            fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
            fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
            fn search_query(&self, _cx: &App) -> Option<SharedString>;
        }
    }

    #[test]
    fn module_registers_queue_block_and_dispatch_tool_window() {
        let plugin_module = module();
        assert_eq!(plugin_module.id(), "transcode");
        assert_eq!(plugin_module.name_key(), "transcode.name");
        assert!(plugin_module.settings_pages().is_empty());

        let ids: Vec<_> = plugin_module
            .entries()
            .iter()
            .map(|entry| entry.manifest().id)
            .collect();
        assert_eq!(ids, vec!["transcode.queue", "transcode.dispatch"]);

        let queue = plugin_module.entries()[0].manifest();
        assert_eq!(queue.module_id, "transcode");
        assert_eq!(queue.name_key, "transcode.queue.name");
        assert_eq!(queue.category, PluginCategory::Tool);
        assert_eq!(queue.selection, SelectionScope::Any);
        assert_eq!(
            queue.surface,
            SurfaceKind::CanvasBlock {
                default_span: (16, 12),
            }
        );
        assert_eq!(queue.min_size, size(px(220.), px(140.)));
        assert_eq!(
            queue.launcher,
            Some(LauncherContribution {
                run_id: "queue",
                command_label_key: "transcode.queue.open",
                keywords: &["ffmpeg", "convert", "transcode", "queue"],
            })
        );
        assert!(queue.menu_items.is_empty());
        assert!(queue.commands.is_empty());

        let dispatch = plugin_module.entries()[1].manifest();
        assert_eq!(dispatch.module_id, "transcode");
        assert_eq!(dispatch.name_key, "transcode.dispatch.name");
        assert_eq!(dispatch.category, PluginCategory::Tool);
        assert_eq!(dispatch.selection, SelectionScope::SingleOrMulti);
        assert!(dispatch.launcher.is_none());
        assert_eq!(
            dispatch.surface,
            SurfaceKind::ToolWindow {
                default_size: size(px(520.), px(440.)),
            }
        );
        assert_eq!(dispatch.min_size, size(px(420.), px(360.)));
        assert_eq!(dispatch.commands.len(), 1);
        let cmd = &dispatch.commands[0];
        assert_eq!(cmd.id, "add");
        assert_eq!(cmd.selection, SelectionScope::SingleOrMulti);
        assert_eq!(cmd.native_menu, Some(NativeMenuSlot::Edit));
        assert!(!cmd.hidden);
        assert_eq!(cmd.shortcuts.len(), 1);
        assert_eq!(cmd.shortcuts[0].mac, "cmd-t");
        assert_eq!(cmd.shortcuts[0].other, "ctrl-t");

        assert_eq!(dispatch.menu_items.len(), 2);
        let empty = MenuContext {
            track_ids: vec![],
            worklist_id: None,
            row_has_cover: false,
        };
        let one = MenuContext {
            track_ids: vec![1],
            worklist_id: Some(1),
            row_has_cover: false,
        };
        for item in &dispatch.menu_items {
            assert!(!(item.enabled)(&empty));
            assert!((item.enabled)(&one));
        }
    }

    #[gpui_kit::test]
    fn dispatch_plan_command_rejects_empty_and_on_reopen_replaces_targets(cx: &mut TestAppContext) {
        let initial = TranscodeDispatchState {
            preset_id: TranscodePresetId::Wav,
            dest_dir: "/tmp/out".to_owned(),
            target_track_ids: vec![10],
            worklist_id: Some(1),
        };
        let services = FakeHost::with_tabs(
            vec![TabRecord {
                id: "dispatch-tab".to_owned(),
                plugin: DISPATCH_ENTRY.to_owned(),
                run_id: "dispatch".to_owned(),
                title: None,
                state: encode_state(&initial),
            }],
            cx,
        );
        let host = PluginHost::new(services.clone(), Some("dispatch-tab".into()));
        let plugin_module = module();
        let queue_entry = &plugin_module.entries()[0];
        let dispatch_entry = &plugin_module.entries()[1];

        cx.update(|cx| {
            let queue_plan = queue_entry.plan_default(&host, cx).expect("queue plan");
            assert_eq!(queue_plan.run_id, "queue");
            assert_eq!(queue_plan.title, None);
            assert_eq!(queue_plan.state, Value::Null);

            assert_eq!(dispatch_entry.plan_default(&host, cx), None);
            assert_eq!(
                dispatch_entry.plan_command(
                    "open",
                    Invocation {
                        track_ids: vec![1],
                        worklist_id: Some(1),
                        arg: None,
                    },
                    &host,
                    cx,
                ),
                None
            );
            assert_eq!(
                dispatch_entry.plan_command(
                    "add",
                    Invocation {
                        track_ids: vec![],
                        worklist_id: Some(7),
                        arg: Some("flac".into()),
                    },
                    &host,
                    cx,
                ),
                None
            );
            assert_eq!(
                dispatch_entry.plan_command(
                    "add",
                    Invocation {
                        track_ids: vec![0, -4],
                        worklist_id: None,
                        arg: None,
                    },
                    &host,
                    cx,
                ),
                None
            );

            let planned = dispatch_entry
                .plan_command(
                    "add",
                    Invocation {
                        track_ids: vec![5, 0, -2, 3, 5],
                        worklist_id: Some(7),
                        arg: Some("flac".into()),
                    },
                    &host,
                    cx,
                )
                .expect("dispatch plan");
            assert_eq!(planned.run_id, "dispatch");
            assert_eq!(planned.title, None);
            let decoded: TranscodeDispatchState = decode_state(&planned.state);
            assert_eq!(decoded.target_track_ids, vec![5, 3]);
            assert_eq!(decoded.worklist_id, Some(7));
            assert_eq!(decoded.preset_id, TranscodePresetId::Flac);
            assert!(decoded.dest_dir.is_empty());

            // Empty tracks on reopen returns Stay and leaves state untouched.
            let existing = services.tab("dispatch-tab", cx).expect("existing");
            let empty_inv = Invocation {
                track_ids: vec![],
                worklist_id: Some(9),
                arg: Some("flac".into()),
            };
            assert_eq!(
                dispatch_entry.on_reopen(
                    &existing,
                    Some("add"),
                    Some(&empty_inv),
                    &planned,
                    &host,
                    cx,
                ),
                ReopenAction::Stay
            );
            assert_eq!(
                decode_state::<TranscodeDispatchState>(
                    &services.tab("dispatch-tab", cx).unwrap().state
                ),
                initial
            );

            // Reopen without preset arg replaces targets + worklist_id and keeps existing preset + dest_dir.
            let replace_inv = Invocation {
                track_ids: vec![20, 30, 20, -1],
                worklist_id: Some(2),
                arg: None,
            };
            assert_eq!(
                dispatch_entry.on_reopen(
                    &existing,
                    Some("add"),
                    Some(&replace_inv),
                    &planned,
                    &host,
                    cx,
                ),
                ReopenAction::Focus
            );
            let updated: TranscodeDispatchState =
                decode_state(&services.tab("dispatch-tab", cx).unwrap().state);
            assert_eq!(updated.target_track_ids, vec![20, 30]);
            assert_eq!(updated.worklist_id, Some(2));
            assert_eq!(updated.preset_id, TranscodePresetId::Wav);
            assert_eq!(updated.dest_dir, "/tmp/out");

            // Reopen with explicit preset arg updates preset in place.
            let existing = services.tab("dispatch-tab", cx).expect("existing");
            let preset_inv = Invocation {
                track_ids: vec![40],
                worklist_id: None,
                arg: Some("flac".into()),
            };
            assert_eq!(
                dispatch_entry.on_reopen(
                    &existing,
                    Some("add"),
                    Some(&preset_inv),
                    &planned,
                    &host,
                    cx,
                ),
                ReopenAction::Focus
            );
            let updated: TranscodeDispatchState =
                decode_state(&services.tab("dispatch-tab", cx).unwrap().state);
            assert_eq!(updated.target_track_ids, vec![40]);
            assert_eq!(updated.worklist_id, None);
            assert_eq!(updated.preset_id, TranscodePresetId::Flac);
            assert_eq!(updated.dest_dir, "/tmp/out");
        });
    }

    #[gpui_kit::test]
    async fn queue_view_is_form_free_and_renders_jobs_from_app_service(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let hooks = Arc::new(HeadlessDesktopShellHooks::default());
        let mut config = AppServiceConfig::in_memory_for_testing(&dir);
        config.shell_hooks = Some(hooks.clone());
        let app = Arc::new(AppService::open(config).unwrap());
        let queue_tab = TabRecord {
            id: "q1".to_owned(),
            plugin: QUEUE_ENTRY.to_owned(),
            run_id: "queue".to_owned(),
            title: None,
            state: Value::Null,
        };
        let host = cx.update(|cx| {
            gpui_kit::init(cx);
            FakeHost::with_app(Arc::clone(&app), runtime, vec![queue_tab], cx)
        });
        let plugin_host = PluginHost::new(host.clone(), Some("q1".into()));
        let (window, view) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(540.), px(440.))),
            |_, cx| cx.new(|cx| TranscodeQueueView::new("q1".into(), plugin_host, cx)),
        );
        cx.run_until_parked();

        // Empty state + strictly form-free (no preset radios, no folder inputs, no start/add buttons).
        cx.update_window(window, |_, window, _| {
            assert!(window.try_find("transcode-queue-empty-q1").is_some());
            assert!(window.find_all_by_role(Role::RadioGroup).is_empty());
            assert!(window.find_all_by_role(Role::RadioButton).is_empty());
            assert!(window.find_all_by_role(Role::TextInput).is_empty());
            assert!(window.try_find("transcode-add-selected-q1").is_none());
            assert!(window.try_find("transcode-start-q1").is_none());
        })
        .unwrap();

        // Forward AppService transcode events to HostEventBus.
        let mut backend_rx = app.subscribe_events();
        let job_id = app
            .transcode_enqueue(EnqueueTranscodeInput {
                preset_id: TranscodePresetId::Flac,
                dest_dir: None,
                worklist_id: None,
                track_ids: vec![888_888],
            })
            .unwrap();

        until(cx, |cx| {
            let mut saw_change = false;
            while let Ok(ev) = backend_rx.try_recv() {
                if matches!(ev, BackendEvent::TranscodeQueueChanged(_)) {
                    saw_change = true;
                }
            }
            if saw_change {
                cx.update(|cx| {
                    host.events.update(cx, |_, cx| {
                        cx.emit(HostEvent::TranscodeQueueChanged);
                    });
                });
            }
            app.transcode_jobs_snapshot()
                .iter()
                .any(|j| j.job_id == job_id && matches!(j.phase, TranscodeJobPhase::Failed(_)))
        });
        cx.update(|cx| {
            host.events.update(cx, |_, cx| {
                cx.emit(HostEvent::TranscodeQueueChanged);
            });
        });
        cx.run_until_parked();

        cx.update_window(window, |_, window, _| {
            assert!(window.try_find("transcode-queue-empty-q1").is_none());
            assert!(
                window
                    .try_find(SharedString::from(format!(
                        "transcode-queue-job-q1-{job_id}"
                    )))
                    .is_some()
            );
            assert!(
                window
                    .try_find(SharedString::from(format!(
                        "transcode-queue-error-q1-{job_id}"
                    )))
                    .is_some()
            );
            assert!(window.find_all_by_role(Role::RadioGroup).is_empty());
            assert!(window.find_all_by_role(Role::RadioButton).is_empty());
            assert!(window.find_all_by_role(Role::TextInput).is_empty());
        })
        .unwrap();

        // Clear finished button removes finished jobs and restores empty state.
        cx.update_window(window, |_, window, cx| {
            window.click("transcode-queue-clear-q1", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(app.transcode_jobs_snapshot().is_empty());
        cx.update_window(window, |_, window, _| {
            assert!(window.try_find("transcode-queue-empty-q1").is_some());
        })
        .unwrap();

        // Test Queued + Running + Cancel + Completed phases with Reveal/Import actions.
        *host.worklists.borrow_mut() = vec![WorklistSummary {
            id: 5,
            name: "Exports".into(),
            position: 0,
            is_default: false,
            track_count: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }];
        let queued = rv_app::TranscodeJobRecord {
            job_id: 40,
            preset_id: TranscodePresetId::Wav,
            dest_dir: None,
            worklist_id: None,
            track_ids: vec![3],
            phase: TranscodeJobPhase::Queued,
        };
        let running = rv_app::TranscodeJobRecord {
            job_id: 41,
            preset_id: TranscodePresetId::Mp3Cbr320,
            dest_dir: None,
            worklist_id: None,
            track_ids: vec![1, 2],
            phase: TranscodeJobPhase::Running {
                processed: 1,
                total: 2,
                current_path: Some("/music/song.wav".into()),
            },
        };
        let completed = rv_app::TranscodeJobRecord {
            job_id: 42,
            preset_id: TranscodePresetId::Flac,
            dest_dir: None,
            worklist_id: Some(5),
            track_ids: vec![1],
            phase: TranscodeJobPhase::Completed(Arc::new(TranscodeTracksResult {
                completed: 1,
                failed: 0,
                skipped: 0,
                outcomes: vec![TranscodeOutcome {
                    track_id: 1,
                    source_path: "/music/in.wav".into(),
                    output_path: Some("/music/out.flac".into()),
                    status: TranscodeOutcomeStatus::Completed,
                    error_message: None,
                }],
            })),
        };
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                v.set_test_jobs(Some(vec![queued, running, completed]), cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            assert!(window.try_find("transcode-queue-job-q1-40").is_some());
            assert!(window.try_find("transcode-queue-cancel-q1-40").is_some());
            assert!(window.try_find("transcode-queue-job-q1-41").is_some());
            assert!(window.try_find("transcode-queue-progress-q1-41").is_some());
            assert!(window.try_find("transcode-queue-current-q1-41").is_some());
            assert!(window.try_find("transcode-queue-cancel-q1-41").is_some());
            assert!(window.try_find("transcode-queue-job-q1-42").is_some());
            assert!(window.try_find("transcode-reveal-q1-42-0").is_some());
            assert!(window.try_find("transcode-import-q1-42-0").is_some());
            window.click("transcode-queue-cancel-q1-41", cx);
            window.click("transcode-reveal-q1-42-0", cx);
            window.click("transcode-import-q1-42-0", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, _| {
            assert!(window.try_find("transcode-queue-cancelled-q1-41").is_some());
        })
        .unwrap();
        assert_eq!(
            hooks.log().revealed_paths,
            vec![PathBuf::from("/music/out.flac")]
        );
        assert_eq!(
            *host.imported_paths.borrow(),
            vec![(vec!["/music/out.flac".to_owned()], Some(5))]
        );
        hooks.set_fail_reveal(true);
        cx.update_window(window, |_, window, cx| {
            window.click("transcode-reveal-q1-42-0", cx);
        })
        .unwrap();
        assert_eq!(host.toasts.borrow().len(), 1);
        assert!(matches!(host.toasts.borrow()[0].1, ToastTone::Err));
    }

    #[gpui_kit::test]
    async fn dispatch_view_enqueues_and_closes_tab_on_start(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app =
            Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
        let initial_state = TranscodeDispatchState {
            preset_id: TranscodePresetId::Mp3Cbr320,
            dest_dir: "/tmp/exports".to_owned(),
            target_track_ids: vec![101, 102],
            worklist_id: None,
        };
        let dispatch_tab = TabRecord {
            id: "d1".to_owned(),
            plugin: DISPATCH_ENTRY.to_owned(),
            run_id: "dispatch".to_owned(),
            title: None,
            state: encode_state(&initial_state),
        };
        let host = cx.update(|cx| {
            gpui_kit::init(cx);
            FakeHost::with_app(Arc::clone(&app), runtime, vec![dispatch_tab], cx)
        });
        let plugin_host = PluginHost::new(host.clone(), Some("d1".into()));
        let (window, view) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(440.))),
            |window, cx| {
                cx.new(|cx| TranscodeDispatchView::new("d1".into(), plugin_host, window, cx))
            },
        );
        cx.run_until_parked();

        // Change preset to FLAC and click Start.
        cx.update_window(window, |_, window, cx| {
            window.click("transcode-dispatch-preset-d1-flac", cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.click("transcode-dispatch-start-d1", cx);
        })
        .unwrap();
        cx.run_until_parked();

        let jobs = app.transcode_jobs_snapshot();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].preset_id, TranscodePresetId::Flac);
        assert_eq!(jobs[0].dest_dir, Some(PathBuf::from("/tmp/exports")));
        assert_eq!(jobs[0].worklist_id, None);
        assert_eq!(jobs[0].track_ids, vec![101, 102]);
        assert_eq!(*host.closed_tabs.borrow(), vec!["d1".to_owned()]);
        assert!(!host.toasts.borrow().is_empty());

        // Error case: invalid track ID keeps dispatch window open and displays inline error.
        let bad_tab = TabRecord {
            id: "d2".to_owned(),
            plugin: DISPATCH_ENTRY.to_owned(),
            run_id: "dispatch".to_owned(),
            title: None,
            state: encode_state(&TranscodeDispatchState {
                preset_id: TranscodePresetId::Wav,
                dest_dir: String::new(),
                target_track_ids: vec![i64::MAX],
                worklist_id: None,
            }),
        };
        cx.update(|_cx| {
            host.tabs.borrow_mut().insert("d2".to_owned(), bad_tab);
            host.closed_tabs.borrow_mut().clear();
        });
        let plugin_host = PluginHost::new(host.clone(), Some("d2".into()));
        let (window2, _view2) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(440.))),
            |window, cx| {
                cx.new(|cx| TranscodeDispatchView::new("d2".into(), plugin_host, window, cx))
            },
        );
        cx.run_until_parked();
        cx.update_window(window2, |_, window, cx| {
            window.click("transcode-dispatch-start-d2", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(host.closed_tabs.borrow().is_empty());
        cx.update_window(window2, |_, window, _| {
            assert!(window.try_find("transcode-dispatch-error-d2").is_some());
        })
        .unwrap();

        // Reopen updates mounted dispatch view in place and clears the stale error banner.
        let plugin_module = module();
        let dispatch_entry = &plugin_module.entries()[1];
        cx.update(|cx| {
            let existing = host.tab("d2", cx).unwrap();
            let reopen_inv = Invocation {
                track_ids: vec![77, 88],
                worklist_id: Some(3),
                arg: Some("opus-160".into()),
            };
            let plan = dispatch_entry
                .plan_command(
                    "add",
                    reopen_inv.clone(),
                    &PluginHost::new(host.clone(), None),
                    cx,
                )
                .unwrap();
            assert_eq!(
                dispatch_entry.on_reopen(
                    &existing,
                    Some("add"),
                    Some(&reopen_inv),
                    &plan,
                    &PluginHost::new(host.clone(), Some("d2".into())),
                    cx,
                ),
                ReopenAction::Focus
            );
        });
        cx.run_until_parked();
        cx.update_window(window2, |_, window, _| {
            assert!(window.try_find("transcode-dispatch-error-d2").is_none());
        })
        .unwrap();

        // Cancel closes without enqueuing.
        cx.update_window(window2, |_, window, cx| {
            window.click("transcode-dispatch-cancel-d2", cx);
        })
        .unwrap();
        assert_eq!(*host.closed_tabs.borrow(), vec!["d2".to_owned()]);
        drop(view);
    }

    #[gpui_kit::test]
    fn corrupt_transcode_state_warns_once_per_tab_across_redraws(cx: &mut TestAppContext) {
        let services = FakeHost::with_tabs(
            vec![
                TabRecord {
                    id: "bad-1".to_owned(),
                    plugin: DISPATCH_ENTRY.to_owned(),
                    run_id: "dispatch".to_owned(),
                    title: None,
                    state: json!({"destDir": false}),
                },
                TabRecord {
                    id: "bad-2".to_owned(),
                    plugin: DISPATCH_ENTRY.to_owned(),
                    run_id: "dispatch".to_owned(),
                    title: None,
                    state: json!({"targetTrackIds": [0]}),
                },
            ],
            cx,
        );
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
            .finish();
        let host = PluginHost::new(services.clone(), None);
        tracing::subscriber::with_default(subscriber, || {
            cx.update(|cx| {
                for id in ["bad-1", "bad-2"] {
                    let record = services.tab(id, cx).unwrap();
                    for _ in 0..3 {
                        let parsed = TranscodeDispatchState::from_record(&record, &host, cx);
                        assert_eq!(parsed, TranscodeDispatchState::default());
                    }
                }
            });
        });
        let text = std::fs::read_to_string(log.path()).unwrap();
        let warnings: Vec<_> = text
            .lines()
            .filter(|line| line.contains("invalid transcode tab state"))
            .collect();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }
}
