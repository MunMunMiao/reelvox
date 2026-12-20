#![forbid(unsafe_code)]
//! Two-entry lyrics plugin module: playback-following `lyrics.live` viewer and
//! track-bound `lyrics.track` viewer/LRC tap-to-sync editor.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::TabRecord;
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, PluginCategory, PluginEntry, PluginHost,
    PluginModule, ReopenAction, SelectionScope, SettingsPageContribution,
    SettingsSearchContribution, SurfaceKind, decode_state, encode_state,
};

use crate::state::{
    LYRICS_PLUGIN, LiveLyricsTabState, LyricsConfig, LyricsMode, TrackLyricsTabState, track_run_id,
};

mod chrome;
mod editor_raw;
mod editor_tap;
mod live_view;
mod settings_page;
mod state;
mod view;
mod viewer;

/// Entry ID for the global playback-following live lyrics panel.
pub const LYRICS_LIVE_ENTRY: &str = "lyrics.live";
/// Entry ID for the single-track lyrics viewer and editor panel.
pub const LYRICS_TRACK_ENTRY: &str = "lyrics.track";
/// Alias for the single-track write-first + tap-sync lyrics editor entry.
pub const LYRICS_EDIT_ENTRY: &str = LYRICS_TRACK_ENTRY;

const LIVE_RUN_ID: &str = "live";

static PENDING_IMPORT_TRACK: std::sync::Mutex<Option<i64>> = std::sync::Mutex::new(None);

pub(crate) fn request_pending_import(track_id: i64) {
    *PENDING_IMPORT_TRACK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(track_id);
}

pub(crate) fn take_pending_import(track_id: i64) -> bool {
    let mut guard = PENDING_IMPORT_TRACK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if *guard == Some(track_id) {
        *guard = None;
        true
    } else {
        false
    }
}

pub use live_view::LiveLyricsView;
pub use view::{LyricsView, TrackLyricsView};

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use std::path::PathBuf;
    use std::sync::Mutex;

    pub use crate::settings_page::{LYRICS_SETTINGS_PAGE_ID, LyricsSettingsPage};
    pub use crate::state::{
        EditorStep, LYRICS_PLUGIN, LiveLyricsTabState, LyricsAlign, LyricsConfig, LyricsFontSize,
        LyricsMode, SyncedEditorSubTab, TrackLyricsTabState,
    };
    pub use crate::{
        LYRICS_EDIT_ENTRY, LYRICS_LIVE_ENTRY, LYRICS_TRACK_ENTRY, LiveLyricsView, LyricsView,
        TrackLyricsView,
    };

    pub(crate) static IMPORT_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
    pub(crate) static EXPORT_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Point the next import at `path` instead of opening a native file dialog.
    pub fn seed_import_file_for_test(path: PathBuf) {
        *IMPORT_FILE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }

    /// Point the next export at `path` instead of opening a native save dialog.
    pub fn seed_export_path_for_test(path: PathBuf) {
        *EXPORT_PATH
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(path);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_import_file_for_test() -> Option<std::path::PathBuf> {
    test_support::IMPORT_FILE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn take_export_path_for_test() -> Option<std::path::PathBuf> {
    test_support::EXPORT_PATH
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

const LIVE_MIN_W: Pixels = px(200.);
const LIVE_MIN_H: Pixels = px(160.);
const TRACK_DEFAULT_W: Pixels = px(560.);
const TRACK_DEFAULT_H: Pixels = px(620.);
const TRACK_MIN_W: Pixels = px(360.);
const TRACK_MIN_H: Pixels = px(360.);

struct LyricsModule {
    entries: Vec<Rc<dyn PluginEntry>>,
    settings_pages: Vec<SettingsPageContribution>,
}

struct LiveLyricsEntry(EntryManifest);
struct TrackLyricsEntry(EntryManifest);

/// Create the built-in lyrics plugin module (`"lyrics"`), registering `"lyrics.live"` and `"lyrics.track"`.
pub fn module() -> Rc<dyn PluginModule> {
    Rc::new(LyricsModule {
        entries: vec![LiveLyricsEntry::entry(), TrackLyricsEntry::entry()],
        settings_pages: vec![SettingsPageContribution {
            id: settings_page::LYRICS_SETTINGS_PAGE_ID,
            label_key: "settings.nav.lyricsGeneral",
            icon: IconName::MicVocal,
        }],
    })
}

impl PluginModule for LyricsModule {
    fn id(&self) -> &'static str {
        LYRICS_PLUGIN
    }

    fn name_key(&self) -> &'static str {
        "lyrics.name"
    }

    fn entries(&self) -> &[Rc<dyn PluginEntry>] {
        &self.entries
    }

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &self.settings_pages
    }

    fn settings_page(
        &self,
        page_id: &str,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        (page_id == settings_page::LYRICS_SETTINGS_PAGE_ID)
            .then(|| settings_page::create_settings_page(host, cx))
    }

    fn settings_search_entries(
        &self,
        host: &PluginHost,
        _views: &[(&'static str, AnyView)],
        cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        settings_page::settings_search_entries(host, cx)
    }
}

impl LiveLyricsEntry {
    fn entry() -> Rc<dyn PluginEntry> {
        Rc::new(Self(EntryManifest {
            id: LYRICS_LIVE_ENTRY,
            module_id: LYRICS_PLUGIN,
            name_key: "lyrics.live.name",
            icon: IconName::Captions,
            category: PluginCategory::View,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: LIVE_RUN_ID,
                command_label_key: "lyrics.live.open",
                keywords: &["lyrics", "lrc", "live", "sync"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (16, 20),
            },
            min_size: size(LIVE_MIN_W, LIVE_MIN_H),
            menu_items: Vec::new(),
            commands: Vec::new(),
        }))
    }
}

impl PluginEntry for LiveLyricsEntry {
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
        cx.new(|cx| LiveLyricsView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: LIVE_RUN_ID.to_owned(),
            state: encode_state(&LiveLyricsTabState::default()),
            title: None,
        })
    }
}

impl TrackLyricsEntry {
    fn entry() -> Rc<dyn PluginEntry> {
        Rc::new(Self(EntryManifest {
            id: LYRICS_TRACK_ENTRY,
            module_id: LYRICS_PLUGIN,
            name_key: "lyrics.track.name",
            icon: IconName::Captions,
            category: PluginCategory::Edit,
            selection: SelectionScope::SingleOnly,
            launcher: None,
            surface: SurfaceKind::ToolWindow {
                default_size: size(TRACK_DEFAULT_W, TRACK_DEFAULT_H),
            },
            min_size: size(TRACK_MIN_W, TRACK_MIN_H),
            menu_items: vec![
                MenuContribution {
                    id: "view",
                    group: MenuGroup::View,
                    order: 30,
                    label_key: |_| "lyrics.menu.view",
                    enabled: |_| true,
                    action: MenuItemAction::Command("view"),
                },
                MenuContribution {
                    id: "edit",
                    group: MenuGroup::Edit,
                    order: 20,
                    label_key: |_| "lyrics.menu.edit",
                    enabled: |_| true,
                    action: MenuItemAction::Command("edit"),
                },
            ],
            commands: vec![
                CommandContribution {
                    id: "view",
                    label_key: "lyrics.menu.view",
                    keywords: &["lyrics", "view"],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::SingleOnly,
                    hidden: false,
                },
                CommandContribution {
                    id: "edit",
                    label_key: "lyrics.menu.edit",
                    keywords: &["lyrics", "edit", "lrc"],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::SingleOnly,
                    hidden: false,
                },
            ],
        }))
    }
}

impl PluginEntry for TrackLyricsEntry {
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
        cx.new(|cx| TrackLyricsView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<LaunchPlan> {
        let mode = match command_id {
            "view" => LyricsMode::View,
            "edit" => LyricsMode::Edit,
            _ => return None,
        };
        let [track_id] = invocation.track_ids.as_slice() else {
            return None;
        };
        let track_id = *track_id;
        if track_id <= 0 {
            return None;
        }
        Some(LaunchPlan {
            run_id: track_run_id(track_id),
            state: encode_state(&TrackLyricsTabState {
                track_id,
                mode,
                config: LyricsConfig::default(),
            }),
            title: host.services().cached_track_title(track_id, cx),
        })
    }

    fn on_reopen(
        &self,
        existing: &TabRecord,
        command_id: Option<&str>,
        _invocation: Option<&Invocation>,
        plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        let requested_mode = match command_id {
            Some("view") => Some(LyricsMode::View),
            Some("edit") => Some(LyricsMode::Edit),
            _ => None,
        };
        if let Some(requested_mode) = requested_mode {
            let mut current = TrackLyricsTabState::from_record(existing);
            if current.track_id <= 0 {
                let planned: TrackLyricsTabState = decode_state(&plan.state);
                current.track_id = planned.track_id;
            }
            if current.mode != requested_mode && !self.has_unsaved_changes(existing, cx) {
                current.mode = requested_mode;
                host.set_state(&current, cx);
            }
        }
        ReopenAction::Focus
    }

    fn has_unsaved_changes(&self, tab: &TabRecord, cx: &App) -> bool {
        state::is_tab_dirty(&tab.id, cx)
    }

    fn reconcile_replaced_tab(
        &self,
        previous: Option<&TabRecord>,
        incoming: &mut TabRecord,
        cx: &mut App,
    ) -> bool {
        let subject_changed =
            previous.is_none_or(|previous| self.tab_subject_changed(previous, incoming));
        if subject_changed {
            state::clear_tab_dirty(&incoming.id, cx);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use gpui_kit::{Entity, Pixels, RenderImage, Size, TestAppContext};
    use rv_app::AppService;
    use rv_components::ToastTone;
    use rv_core::{Locale, WorklistSummary};
    use rv_plugin_api::{
        CoverLoad, HostEventBus, HostServices, KeepAliveId, KeepAliveKind, MenuContext,
        PlayerSnapshot, ResolvedTrackMenuItem, TabVisibility,
    };
    use rv_ui_kit::theme::MonoTheme;
    use serde_json::Value;
    use tokio::runtime::Handle;
    use tokio::task::AbortHandle;

    use super::*;
    use crate::state::{LyricsAlign, LyricsFontSize};

    macro_rules! unused_services {
        ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
                unreachable!("unused test host service: {}", stringify!($name))
            })*
        };
    }

    struct FakeHost {
        tabs: RefCell<BTreeMap<String, TabRecord>>,
        cached_titles: RefCell<BTreeMap<i64, String>>,
        events: Entity<HostEventBus>,
        drafts_changed_calls: RefCell<usize>,
    }

    impl FakeHost {
        fn with_tabs(
            tabs: Vec<TabRecord>,
            cached_titles: BTreeMap<i64, String>,
            events: Entity<HostEventBus>,
        ) -> Rc<Self> {
            let map = tabs
                .into_iter()
                .map(|tab| (tab.id.clone(), tab))
                .collect::<BTreeMap<_, _>>();
            Rc::new(Self {
                tabs: RefCell::new(map),
                cached_titles: RefCell::new(cached_titles),
                events,
                drafts_changed_calls: RefCell::new(0),
            })
        }
    }

    impl HostServices for FakeHost {
        fn tab(&self, tab_id: &str, _cx: &App) -> Option<TabRecord> {
            self.tabs.borrow().get(tab_id).cloned()
        }

        fn set_tab_state(&self, tab_id: &str, state: Value, _cx: &mut App) {
            if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
                tab.state = state;
            }
        }

        fn cached_track_title(&self, track_id: i64, _cx: &App) -> Option<String> {
            self.cached_titles.borrow().get(&track_id).cloned()
        }

        fn events(&self, _cx: &App) -> Entity<HostEventBus> {
            self.events.clone()
        }

        fn drafts_changed(&self, _cx: &mut App) {
            *self.drafts_changed_calls.borrow_mut() += 1;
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
            fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
            fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
            fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
            fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
            fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
            fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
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
            fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
            fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
            fn search_query(&self, _cx: &App) -> Option<SharedString>;
        }
    }

    #[gpui_kit::test]
    fn module_registers_live_and_track_entries_with_settings_page(cx: &mut TestAppContext) {
        let lyrics_module = module();
        assert_eq!(lyrics_module.id(), "lyrics");
        assert_eq!(lyrics_module.name_key(), "lyrics.name");
        assert_eq!(lyrics_module.settings_pages().len(), 1);
        assert_eq!(
            lyrics_module.settings_pages()[0].id,
            settings_page::LYRICS_SETTINGS_PAGE_ID
        );
        assert_eq!(
            lyrics_module.settings_pages()[0].label_key,
            "settings.nav.lyricsGeneral"
        );
        assert_eq!(lyrics_module.settings_pages()[0].icon, IconName::MicVocal);

        assert_eq!(lyrics_module.entries().len(), 2);
        let live = &lyrics_module.entries()[0];
        let track = &lyrics_module.entries()[1];

        let live_manifest = live.manifest();
        assert_eq!(live_manifest.id, LYRICS_LIVE_ENTRY);
        assert_eq!(live_manifest.module_id, "lyrics");
        assert_eq!(live_manifest.name_key, "lyrics.live.name");
        assert_eq!(live_manifest.category, PluginCategory::View);
        assert_eq!(live_manifest.selection, SelectionScope::Any);
        assert_eq!(
            live_manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (16, 20),
            }
        );
        assert_eq!(live_manifest.min_size, size(px(200.), px(160.)));
        let launcher = live_manifest.launcher.expect("live launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "lyrics.live.open");
        assert_eq!(launcher.keywords, &["lyrics", "lrc", "live", "sync"]);
        assert!(live_manifest.menu_items.is_empty());
        assert!(live_manifest.commands.is_empty());

        let track_manifest = track.manifest();
        assert_eq!(track_manifest.id, LYRICS_TRACK_ENTRY);
        assert_eq!(track_manifest.module_id, "lyrics");
        assert_eq!(track_manifest.name_key, "lyrics.track.name");
        assert_eq!(track_manifest.category, PluginCategory::Edit);
        assert_eq!(track_manifest.selection, SelectionScope::SingleOnly);
        assert!(track_manifest.launcher.is_none());
        assert_eq!(
            track_manifest.surface,
            SurfaceKind::ToolWindow {
                default_size: size(px(560.), px(620.)),
            }
        );
        assert_eq!(track_manifest.min_size, size(px(360.), px(360.)));
        assert_eq!(track_manifest.menu_items.len(), 2);
        assert_eq!(track_manifest.menu_items[0].id, "view");
        assert_eq!(track_manifest.menu_items[1].id, "edit");
        let empty_menu = MenuContext {
            track_ids: Vec::new(),
            worklist_id: None,
            row_has_cover: false,
        };
        assert!((track_manifest.menu_items[0].enabled)(&empty_menu));
        assert!((track_manifest.menu_items[1].enabled)(&empty_menu));
        assert_eq!(track_manifest.commands.len(), 2);
        assert_eq!(track_manifest.commands[0].id, "view");
        assert_eq!(track_manifest.commands[0].label_key, "lyrics.menu.view");
        assert_eq!(
            track_manifest.commands[0].selection,
            SelectionScope::SingleOnly
        );
        assert!(!track_manifest.commands[0].hidden);
        assert_eq!(track_manifest.commands[1].id, "edit");
        assert_eq!(track_manifest.commands[1].label_key, "lyrics.menu.edit");
        assert_eq!(
            track_manifest.commands[1].selection,
            SelectionScope::SingleOnly
        );
        assert!(!track_manifest.commands[1].hidden);

        let events = cx.update(|cx| cx.new(|_| HostEventBus));
        let services = FakeHost::with_tabs(
            Vec::new(),
            BTreeMap::from([(42, "Nocturne".into())]),
            events,
        );
        let host = PluginHost::new(services, None);
        cx.update(|cx| {
            let live_plan = live.plan_default(&host, cx).expect("live plan");
            assert_eq!(live_plan.run_id, "live");
            assert_eq!(live_plan.title, None);
            assert_eq!(
                decode_state::<LiveLyricsTabState>(&live_plan.state),
                LiveLyricsTabState::default()
            );
            assert_eq!(track.plan_default(&host, cx), None);

            // Both "view" and "edit" share the same canonical per-track run_id.
            let view_plan = track
                .plan_command(
                    "view",
                    Invocation {
                        track_ids: vec![42],
                        worklist_id: None,
                        arg: None,
                    },
                    &host,
                    cx,
                )
                .expect("view plan");
            let edit_plan = track
                .plan_command(
                    "edit",
                    Invocation {
                        track_ids: vec![42],
                        worklist_id: None,
                        arg: None,
                    },
                    &host,
                    cx,
                )
                .expect("edit plan");
            assert_eq!(view_plan.run_id, "track:42");
            assert_eq!(edit_plan.run_id, "track:42");
            assert_eq!(view_plan.title.as_deref(), Some("Nocturne"));
            assert_eq!(edit_plan.title.as_deref(), Some("Nocturne"));
            assert_eq!(
                decode_state::<TrackLyricsTabState>(&view_plan.state).mode,
                LyricsMode::View
            );
            assert_eq!(
                decode_state::<TrackLyricsTabState>(&edit_plan.state).mode,
                LyricsMode::Edit
            );

            // Uncached track opens with title = None until TrackLyricsView metadata load backfills it.
            let uncached_plan = track
                .plan_command(
                    "view",
                    Invocation {
                        track_ids: vec![99],
                        worklist_id: None,
                        arg: None,
                    },
                    &host,
                    cx,
                )
                .expect("uncached plan");
            assert_eq!(uncached_plan.run_id, "track:99");
            assert_eq!(uncached_plan.title, None);

            for bad_ids in [vec![], vec![1, 2], vec![0], vec![-3]] {
                assert_eq!(
                    track.plan_command(
                        "view",
                        Invocation {
                            track_ids: bad_ids,
                            worklist_id: None,
                            arg: None,
                        },
                        &host,
                        cx,
                    ),
                    None
                );
            }
            assert_eq!(
                track.plan_command(
                    "unknown",
                    Invocation {
                        track_ids: vec![42],
                        worklist_id: None,
                        arg: None,
                    },
                    &host,
                    cx,
                ),
                None
            );
        });
    }

    #[gpui_kit::test]
    fn track_on_reopen_switches_clean_modes_and_protects_dirty_drafts(cx: &mut TestAppContext) {
        let lyrics_module = module();
        let live = &lyrics_module.entries()[0];
        let track = &lyrics_module.entries()[1];

        let custom_config = LyricsConfig {
            font_size: LyricsFontSize::Lg,
            align: LyricsAlign::Left,
            show_bilingual: false,
            show_timestamps: true,
            auto_scroll: false,
            offset_ms: 200,
        };
        let initial_state = TrackLyricsTabState {
            track_id: 42,
            mode: LyricsMode::View,
            config: custom_config,
        };
        let tab = TabRecord {
            id: "tab-42".to_owned(),
            plugin: LYRICS_TRACK_ENTRY.to_owned(),
            run_id: "track:42".to_owned(),
            title: Some("Nocturne".to_owned()),
            state: encode_state(&initial_state),
        };
        let live_tab = TabRecord {
            id: "tab-live".to_owned(),
            plugin: LYRICS_LIVE_ENTRY.to_owned(),
            run_id: "live".to_owned(),
            title: None,
            state: encode_state(&LiveLyricsTabState::default()),
        };

        let events = cx.update(|cx| cx.new(|_| HostEventBus));
        let services = FakeHost::with_tabs(vec![tab, live_tab], BTreeMap::new(), events);
        let scoped_track = PluginHost::new(services.clone(), Some("tab-42".into()));
        let invocation = Invocation {
            track_ids: vec![42],
            worklist_id: None,
            arg: None,
        };

        cx.update(|cx| {
            let live_record = services.tab("tab-live", cx).expect("live tab");
            assert!(!live.has_unsaved_changes(&live_record, cx));

            let view_plan = track
                .plan_command("view", invocation.clone(), &scoped_track, cx)
                .expect("view plan");
            let edit_plan = track
                .plan_command("edit", invocation.clone(), &scoped_track, cx)
                .expect("edit plan");

            // Clean View -> Edit switches mode in place while preserving config.
            let current = services.tab("tab-42", cx).expect("tab");
            assert_eq!(
                track.on_reopen(
                    &current,
                    Some("edit"),
                    Some(&invocation),
                    &edit_plan,
                    &scoped_track,
                    cx
                ),
                ReopenAction::Focus
            );
            let after_edit = decode_state::<TrackLyricsTabState>(
                &services.tab("tab-42", cx).expect("tab").state,
            );
            assert_eq!(after_edit.mode, LyricsMode::Edit);
            assert_eq!(after_edit.config, custom_config);

            // Clean Edit -> View switches mode in place while preserving config.
            let current = services.tab("tab-42", cx).expect("tab");
            assert_eq!(
                track.on_reopen(
                    &current,
                    Some("view"),
                    Some(&invocation),
                    &view_plan,
                    &scoped_track,
                    cx
                ),
                ReopenAction::Focus
            );
            let after_view = decode_state::<TrackLyricsTabState>(
                &services.tab("tab-42", cx).expect("tab").state,
            );
            assert_eq!(after_view.mode, LyricsMode::View);
            assert_eq!(after_view.config, custom_config);

            // Switch back to Edit, mark dirty, and verify "view" keeps Edit mode intact.
            let current = services.tab("tab-42", cx).expect("tab");
            track.on_reopen(
                &current,
                Some("edit"),
                Some(&invocation),
                &edit_plan,
                &scoped_track,
                cx,
            );
            state::set_tab_dirty(&SharedString::from("tab-42"), true, &scoped_track, cx);
            let dirty_record = services.tab("tab-42", cx).expect("tab");
            assert!(track.has_unsaved_changes(&dirty_record, cx));

            assert_eq!(
                track.on_reopen(
                    &dirty_record,
                    Some("view"),
                    Some(&invocation),
                    &view_plan,
                    &scoped_track,
                    cx
                ),
                ReopenAction::Focus
            );
            let protected = decode_state::<TrackLyricsTabState>(
                &services.tab("tab-42", cx).expect("tab").state,
            );
            assert_eq!(
                protected.mode,
                LyricsMode::Edit,
                "dirty draft must not be overwritten by View command"
            );

            // Same-subject replacement keeps dirty state; different run_id clears it.
            let mut same_subject = dirty_record.clone();
            same_subject.state = encode_state(&TrackLyricsTabState {
                track_id: 42,
                mode: LyricsMode::View,
                config: custom_config,
            });
            assert!(!track.reconcile_replaced_tab(Some(&dirty_record), &mut same_subject, cx));
            assert!(track.has_unsaved_changes(&dirty_record, cx));

            let mut different_subject = dirty_record.clone();
            different_subject.run_id = "track:99".to_owned();
            assert!(!track.reconcile_replaced_tab(Some(&dirty_record), &mut different_subject, cx));
            assert!(!track.has_unsaved_changes(&dirty_record, cx));
        });
    }
}
