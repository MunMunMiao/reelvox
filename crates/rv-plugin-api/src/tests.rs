use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyView, App, AppContext, Entity, Pixels, RenderImage, SharedString, Size, TestAppContext,
    Window, px, size,
};
use rv_app::AppService;
use rv_components::ToastTone;
use rv_core::{Locale, MenuAction, TabRecord, WorklistSummary};
use rv_ui_kit::theme::MonoTheme;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::state::try_encode_state;
use crate::{
    CoverLoad, DEFAULT_MIN_SIZE, EntryManifest, HostEvent, HostEventBus, HostServices, Invocation,
    KeepAliveId, KeepAliveKind, LaunchPlan, LauncherContribution, MenuContext, MenuGroup,
    PlayerSnapshot, PluginCategory, PluginEntry, PluginHost, PluginModule, ReopenAction,
    ResolvedTrackMenuAction, ResolvedTrackMenuItem, SelectionScope, SimplePluginModule,
    SubmenuItem, SurfaceKind, TabVisibility, decode_state, encode_state, track_set_key,
};

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Probe {
    x: i32,
}

#[test]
fn decode_state_falls_back_to_default_on_bad_json() {
    assert_eq!(
        decode_state::<Probe>(&json!({"x": "nope"})),
        Probe::default()
    );
}

#[test]
fn decode_empty_tab_state_uses_default() {
    assert_eq!(decode_state::<Probe>(&Value::Null), Probe::default());
}

#[test]
fn encode_then_decode_roundtrips() {
    let probe = Probe { x: 7 };
    let state = encode_state(&probe);
    assert_eq!(state, json!({"x": 7}));
    assert_eq!(decode_state::<Probe>(&state), probe);
}

#[test]
fn encode_distinguishes_failure_from_intentional_null() {
    let invalid = BTreeMap::from([((1, 2), "value")]);
    assert_eq!(try_encode_state(&invalid), None);
    assert_eq!(encode_state(&invalid), Value::Null);
    assert_eq!(try_encode_state(&()), Some(Value::Null));
}

#[test]
fn track_set_key_ignores_order_and_duplicates() {
    assert_eq!(track_set_key(&[3, 1, 3]), track_set_key(&[1, 3]));
    assert_eq!(track_set_key(&[3, 1, 3]), [1, 3]);
}

#[test]
fn selection_scope_matches_expected_cardinalities() {
    for len in [0, 1, 2, 5] {
        assert!(SelectionScope::Any.matches(len));
    }
    assert!(!SelectionScope::SingleOnly.matches(0));
    assert!(SelectionScope::SingleOnly.matches(1));
    assert!(!SelectionScope::SingleOnly.matches(2));

    assert!(!SelectionScope::SingleOrMulti.matches(0));
    assert!(SelectionScope::SingleOrMulti.matches(1));
    assert!(SelectionScope::SingleOrMulti.matches(2));

    assert!(!SelectionScope::MultiOnly.matches(0));
    assert!(!SelectionScope::MultiOnly.matches(1));
    assert!(SelectionScope::MultiOnly.matches(2));
    assert!(SelectionScope::MultiOnly.matches(5));
}

macro_rules! unused_services {
    ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
        $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
            unreachable!("unused test host service: {}", stringify!($name))
        })*
    };
}

#[derive(Debug, PartialEq, Eq)]
struct SelectionUpdate {
    worklist_id: Option<i64>,
    selected_ids: Arc<[i64]>,
    active_id: Option<i64>,
}

struct FakeHost {
    tabs: RefCell<BTreeMap<String, TabRecord>>,
    title_updates: RefCell<Vec<(String, Option<String>)>>,
    rebind_calls: RefCell<Vec<(String, String)>>,
    selection_updates: RefCell<Vec<SelectionUpdate>>,
    search_query_value: RefCell<Option<SharedString>>,
    track_menu: RefCell<Vec<ResolvedTrackMenuItem>>,
}

impl FakeHost {
    fn with_tabs(tabs: Vec<TabRecord>) -> Rc<Self> {
        let map = tabs
            .into_iter()
            .map(|tab| (tab.id.clone(), tab))
            .collect::<BTreeMap<_, _>>();
        Rc::new(Self {
            tabs: RefCell::new(map),
            title_updates: RefCell::default(),
            rebind_calls: RefCell::default(),
            selection_updates: RefCell::default(),
            search_query_value: RefCell::default(),
            track_menu: RefCell::default(),
        })
    }
}

impl HostServices for FakeHost {
    fn tab(&self, tab_id: &str, _cx: &App) -> Option<TabRecord> {
        self.tabs.borrow().get(tab_id).cloned()
    }

    fn set_tab_title(&self, tab_id: &str, title: Option<String>, _cx: &mut App) {
        self.title_updates
            .borrow_mut()
            .push((tab_id.to_owned(), title.clone()));
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.title = title;
        }
    }

    fn has_running_tab(&self, entry_id: &str, run_id: &str, _cx: &App) -> bool {
        self.tabs
            .borrow()
            .values()
            .any(|tab| tab.plugin == entry_id && tab.run_id == run_id)
    }

    fn rebind_tab_run_id(&self, tab_id: &str, new_run_id: String, _cx: &mut App) -> bool {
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
            true
        } else {
            false
        }
    }

    fn track_menu_items(&self, ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem> {
        let selection_len = ctx.track_ids.len();
        self.track_menu
            .borrow()
            .iter()
            .filter(|_| selection_len > 0)
            .cloned()
            .collect()
    }

    fn set_selection(
        &self,
        worklist_id: Option<i64>,
        selected_ids: Arc<[i64]>,
        active_id: Option<i64>,
        _cx: &mut App,
    ) {
        self.selection_updates.borrow_mut().push(SelectionUpdate {
            worklist_id,
            selected_ids,
            active_id,
        });
    }

    fn search_query(&self, _cx: &App) -> Option<SharedString> {
        self.search_query_value.borrow().clone()
    }

    unused_services! {
        fn app(&self, _cx: &App) -> Arc<AppService>;
        fn tokio(&self, _cx: &App) -> Handle;
        fn locale(&self, _cx: &App) -> Locale;
        fn theme(&self, _cx: &App) -> MonoTheme;
        fn is_rtl(&self, _cx: &App) -> bool;
        fn note_text_editing(&self, _active: bool, _cx: &mut App);
        fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<Pixels>;
        fn cover_thumbnail(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> Option<Arc<RenderImage>>;
        fn cover_full(&self, _track_id: i64, _cover_hash: Option<&str>, _cx: &mut App) -> CoverLoad;
        fn open_cover_lightbox(&self, _track_id: i64, _title: String, _subtitle: Option<String>, _window: &mut Window, _cx: &mut App);
        fn events(&self, _cx: &App) -> Entity<HostEventBus>;
        fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
        fn set_tab_state(&self, _tab_id: &str, _state: Value, _cx: &mut App);
        fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
        fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
        fn drafts_changed(&self, _cx: &mut App);
        fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
        fn close_tab(&self, _tab_id: &str, _cx: &mut App);
        fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
        fn acquire_keep_alive(&self, _tab_id: &str, _kind: KeepAliveKind, _ttl: Duration, _cx: &mut App) -> KeepAliveId;
        fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
        fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App);
        fn register_tab_task(&self, _tab_id: &str, _abort: AbortHandle, _cancel: Option<Box<dyn FnOnce() + Send>>, _keep_alive: Option<KeepAliveId>, _cx: &mut App) -> u64;
        fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App);
        fn worklists(&self, _cx: &App) -> Vec<WorklistSummary>;
        fn active_worklist_id(&self, _cx: &App) -> Option<i64>;
        fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
        fn active_track_id(&self, _cx: &App) -> Option<i64>;
        fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
        fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App);
        fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
        fn reload_library(&self, _cx: &mut App);
        fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
        fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
        fn reload_after_write(&self, _cx: &mut App);
        fn modal_open(&self, _cx: &App) -> bool;
        fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
        fn bump_ai_catalog(&self, _cx: &mut App);
        fn native_dialogs_enabled(&self, _cx: &App) -> bool;
        fn player(&self, _cx: &App) -> PlayerSnapshot;
        fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
        fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
        fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App);
    }
}

struct DemoEntry {
    manifest: EntryManifest,
}

impl DemoEntry {
    fn entry(id: &'static str, launcher: Option<LauncherContribution>) -> Rc<dyn PluginEntry> {
        Self::with_surface(
            id,
            launcher,
            SurfaceKind::CanvasBlock {
                default_span: (8, 6),
            },
        )
    }

    fn with_surface(
        id: &'static str,
        launcher: Option<LauncherContribution>,
        surface: SurfaceKind,
    ) -> Rc<dyn PluginEntry> {
        Rc::new(Self {
            manifest: EntryManifest {
                id,
                module_id: "demo",
                name_key: "demo.entry.name",
                icon: IconName::Music,
                category: PluginCategory::View,
                selection: SelectionScope::Any,
                launcher,
                surface,
                min_size: DEFAULT_MIN_SIZE,
                menu_items: Vec::new(),
                commands: Vec::new(),
            },
        })
    }
}

impl PluginEntry for DemoEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn create_view(
        &self,
        _tab_id: SharedString,
        _host: PluginHost,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyView {
        unreachable!("unit tests do not mount views")
    }
}

#[gpui_kit::test]
fn simple_plugin_module_and_entry_defaults_follow_contract(cx: &mut TestAppContext) {
    let services = FakeHost::with_tabs(Vec::new());
    let host = PluginHost::new(services, None);
    let live_entry = DemoEntry::entry(
        "demo.live",
        Some(LauncherContribution {
            run_id: "live",
            command_label_key: "demo.live.open",
            keywords: &["live"],
        }),
    );
    let track_entry = DemoEntry::entry("demo.track", None);
    let module: Rc<dyn PluginModule> =
        SimplePluginModule::new("demo", "demo.name", vec![live_entry.clone()]);

    assert_eq!(module.id(), "demo");
    assert_eq!(module.name_key(), "demo.name");
    assert_eq!(module.entries().len(), 1);
    assert_eq!(module.entries()[0].manifest().id, "demo.live");
    assert!(module.settings_pages().is_empty());

    cx.update(|cx| {
        assert!(module.settings_search_entries(&host, &[], cx).is_empty());
        assert_eq!(
            live_entry.plan_default(&host, cx),
            Some(LaunchPlan {
                run_id: "live".to_owned(),
                state: Value::Null,
                title: None,
            })
        );
        assert_eq!(track_entry.plan_default(&host, cx), None);
        assert_eq!(
            track_entry.plan_command(
                "open",
                Invocation {
                    track_ids: vec![1],
                    worklist_id: None,
                    arg: None,
                },
                &host,
                cx,
            ),
            None
        );
    });

    let tab_a = TabRecord {
        id: "t1".to_owned(),
        plugin: "demo.live".to_owned(),
        run_id: "live".to_owned(),
        title: None,
        state: json!({"zoom": 1.0}),
    };
    let mut tab_same_subject = TabRecord {
        id: "t1".to_owned(),
        plugin: "demo.live".to_owned(),
        run_id: "live".to_owned(),
        title: Some("Renamed".to_owned()),
        state: json!({"corrupt": "ignored"}),
    };
    let tab_other_subject = TabRecord {
        id: "t1".to_owned(),
        plugin: "demo.live".to_owned(),
        run_id: "track:42".to_owned(),
        title: None,
        state: Value::Null,
    };
    assert!(!live_entry.tab_subject_changed(&tab_a, &tab_same_subject));
    assert!(live_entry.tab_subject_changed(&tab_a, &tab_other_subject));

    let plan = LaunchPlan {
        run_id: "live".to_owned(),
        state: Value::Null,
        title: None,
    };
    cx.update(|cx| {
        assert!(!live_entry.has_unsaved_changes(&tab_a, cx));
        assert!(!live_entry.reconcile_replaced_tab(Some(&tab_a), &mut tab_same_subject, cx));
        assert_eq!(
            live_entry.on_reopen(&tab_a, None, None, &plan, &host, cx),
            ReopenAction::Focus
        );
    });
}

#[gpui_kit::test]
fn plugin_host_delegates_run_id_set_title_and_rebind_and_noops_unscoped(cx: &mut TestAppContext) {
    let services = FakeHost::with_tabs(vec![
        TabRecord {
            id: "tab-1".to_owned(),
            plugin: "chat".to_owned(),
            run_id: "new".to_owned(),
            title: None,
            state: Value::Null,
        },
        TabRecord {
            id: "tab-2".to_owned(),
            plugin: "chat".to_owned(),
            run_id: "session:9".to_owned(),
            title: Some("Existing".to_owned()),
            state: Value::Null,
        },
    ]);
    let unscoped = PluginHost::new(services.clone(), None);
    let scoped = PluginHost::new(services.clone(), Some("tab-1".into()));

    cx.update(|cx| {
        assert_eq!(unscoped.run_id(cx), None);
        unscoped.set_title(Some("Ignored".to_owned()), cx);
        assert!(!unscoped.rebind_run_id("session:1", cx));
        assert!(services.title_updates.borrow().is_empty());
        assert!(services.rebind_calls.borrow().is_empty());

        assert_eq!(scoped.run_id(cx).as_deref(), Some("new"));
        scoped.set_title(Some("First Session".to_owned()), cx);
        assert_eq!(
            services.tab("tab-1", cx).and_then(|t| t.title),
            Some("First Session".to_owned())
        );
        scoped.set_title(None, cx);
        assert_eq!(services.tab("tab-1", cx).and_then(|t| t.title), None);
        assert_eq!(
            *services.title_updates.borrow(),
            vec![
                ("tab-1".to_owned(), Some("First Session".to_owned())),
                ("tab-1".to_owned(), None),
            ]
        );

        assert!(!scoped.rebind_run_id("", cx));
        assert!(!scoped.rebind_run_id("session:9", cx));
        assert_eq!(scoped.run_id(cx).as_deref(), Some("new"));

        assert!(scoped.rebind_run_id("session:1", cx));
        assert_eq!(scoped.run_id(cx).as_deref(), Some("session:1"));
        assert!(services.has_running_tab("chat", "session:1", cx));
        assert!(!services.has_running_tab("chat", "new", cx));
    });
}

struct AdaptiveEntry {
    manifest: EntryManifest,
}

impl AdaptiveEntry {
    fn new() -> Self {
        Self {
            manifest: EntryManifest {
                id: "adaptive",
                module_id: "demo",
                name_key: "demo.adaptive.name",
                icon: IconName::Music,
                category: PluginCategory::View,
                selection: SelectionScope::Any,
                launcher: None,
                surface: SurfaceKind::CanvasBlock {
                    default_span: (48, 4),
                },
                min_size: size(px(320.), px(56.)),
                menu_items: Vec::new(),
                commands: Vec::new(),
            },
        }
    }
}

impl PluginEntry for AdaptiveEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn create_view(
        &self,
        _tab_id: SharedString,
        _host: PluginHost,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyView {
        unreachable!("unit tests do not mount views")
    }

    fn min_size_for_span(&self, (col_span, row_span): (u16, u16)) -> Size<Pixels> {
        if row_span <= 6 || col_span >= row_span.saturating_mul(2) {
            size(px(320.), px(56.))
        } else {
            size(px(200.), px(240.))
        }
    }
}

#[test]
fn surface_kind_default_min_size_and_span_aware_sizing_match_contract() {
    assert_eq!(DEFAULT_MIN_SIZE, size(px(200.), px(140.)));

    let canvas_entry = DemoEntry::with_surface(
        "demo.canvas",
        None,
        SurfaceKind::CanvasBlock {
            default_span: (16, 12),
        },
    );
    let tool_entry = DemoEntry::with_surface(
        "demo.tool",
        None,
        SurfaceKind::ToolWindow {
            default_size: size(px(520.), px(440.)),
        },
    );
    assert_eq!(
        canvas_entry.manifest().surface,
        SurfaceKind::CanvasBlock {
            default_span: (16, 12)
        }
    );
    assert_eq!(
        tool_entry.manifest().surface,
        SurfaceKind::ToolWindow {
            default_size: size(px(520.), px(440.)),
        }
    );
    assert_ne!(
        canvas_entry.manifest().surface,
        tool_entry.manifest().surface
    );

    // Default `PluginEntry::min_size_for_span` delegates to `manifest().min_size`.
    assert_eq!(canvas_entry.min_size_for_span((48, 4)), DEFAULT_MIN_SIZE);
    assert_eq!(canvas_entry.min_size_for_span((18, 24)), DEFAULT_MIN_SIZE);

    // Custom override adapts to bar vs card span.
    let adaptive = AdaptiveEntry::new();
    assert_eq!(adaptive.min_size_for_span((48, 4)), size(px(320.), px(56.)));
    assert_eq!(
        adaptive.min_size_for_span((18, 24)),
        size(px(200.), px(240.))
    );
}

#[gpui_kit::test]
fn host_services_menu_aggregation_selection_search_and_default_noops(cx: &mut TestAppContext) {
    let services = FakeHost::with_tabs(Vec::new());
    *services.search_query_value.borrow_mut() = Some("ambient".into());
    *services.track_menu.borrow_mut() = vec![
        ResolvedTrackMenuItem {
            plugin_id: "properties",
            item_id: "view",
            group: MenuGroup::View,
            icon: IconName::Info,
            label: "View Properties".into(),
            enabled: true,
            action: ResolvedTrackMenuAction::Command("view"),
        },
        ResolvedTrackMenuItem {
            plugin_id: "transcode.dispatch",
            item_id: "as",
            group: MenuGroup::Process,
            icon: IconName::Disc3,
            label: "Transcode As".into(),
            enabled: true,
            action: ResolvedTrackMenuAction::Submenu(vec![SubmenuItem {
                id: "flac".into(),
                label: "FLAC".into(),
                command: "as",
                arg: Some("flac".into()),
            }]),
        },
    ];
    let host = PluginHost::new(services.clone(), None);

    cx.update(|cx| {
        let empty_ctx = MenuContext {
            track_ids: Vec::new(),
            worklist_id: None,
            row_has_cover: false,
        };
        assert!(host.services().track_menu_items(&empty_ctx, cx).is_empty());

        let ctx = MenuContext {
            track_ids: vec![10, 20],
            worklist_id: Some(3),
            row_has_cover: true,
        };
        let items = host.services().track_menu_items(&ctx, cx);
        assert_eq!(items.len(), 2);
        let cloned = items.clone();
        assert_eq!(cloned[0].plugin_id, "properties");
        assert_eq!(cloned[0].group, MenuGroup::View);
        assert_eq!(cloned[0].label, "View Properties");
        assert!(cloned[0].enabled);
        assert_eq!(cloned[0].action, ResolvedTrackMenuAction::Command("view"));
        assert_eq!(
            cloned[1].action,
            ResolvedTrackMenuAction::Submenu(vec![SubmenuItem {
                id: "flac".into(),
                label: "FLAC".into(),
                command: "as",
                arg: Some("flac".into()),
            }])
        );

        let selected: Arc<[i64]> = Arc::from([10, 20]);
        host.services()
            .set_selection(Some(3), selected.clone(), Some(20), cx);
        assert_eq!(
            *services.selection_updates.borrow(),
            vec![SelectionUpdate {
                worklist_id: Some(3),
                selected_ids: selected,
                active_id: Some(20),
            }]
        );
        assert_eq!(host.services().search_query(cx).as_deref(), Some("ambient"));

        // Verify the 4 default no-op HostServices methods compile and run without overrides.
        host.services().set_search_query(Some("ignored".into()), cx);
        host.services().report_locate_result(10, true, cx);
        host.services().open_import_files_dialog(Some(3), cx);
        host.services().open_import_folder_dialog(None, cx);
    });
}

#[gpui_kit::test]
fn host_event_bus_delivers_new_canvas_and_library_events(cx: &mut TestAppContext) {
    let bus = cx.update(|cx| cx.new(|_| HostEventBus));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let seen_handle = seen.clone();

    let _sub = cx.update(|cx| {
        cx.subscribe(&bus, move |_, event, _| {
            let label = match event {
                HostEvent::TranscodeQueueChanged => "transcode-queue".to_owned(),
                HostEvent::SearchQueryChanged => "search-query".to_owned(),
                HostEvent::LocateRequested {
                    track_id,
                    worklist_id,
                } => format!("locate:{track_id}:{worklist_id:?}"),
                HostEvent::MenuAction(action) => format!("menu:{action}"),
                _ => "other".to_owned(),
            };
            seen_handle.borrow_mut().push(label);
        })
    });

    cx.update(|cx| {
        bus.update(cx, |_, cx| {
            cx.emit(HostEvent::TranscodeQueueChanged);
            cx.emit(HostEvent::SearchQueryChanged);
            cx.emit(HostEvent::LocateRequested {
                track_id: 42,
                worklist_id: Some(7),
            });
            cx.emit(HostEvent::MenuAction(MenuAction::ViewToggleEditLayout));
        });
    });

    assert_eq!(
        *seen.borrow(),
        vec![
            "transcode-queue",
            "search-query",
            "locate:42:Some(7)",
            "menu:view:toggleEditLayout",
        ]
    );
}
