//! Workbench entity: library metadata, canvas/welcome routes, tool windows, and async bridges.
//!
//! `WorkbenchState` is defined here; its behaviour is split by concern into the
//! submodules below, each adding its own `impl WorkbenchState` block.

mod canvas_workspace;
mod close_confirm;
mod cover_images;
mod events;
mod image_viewer;
mod import;
mod library_cache;
mod library_query;
mod menu_commands;
mod modal_stack;
mod models;
mod preferences;
mod selection_slice;
mod settings_writes;
mod tab_lifecycle;
mod toasts;
mod tool_windows;
mod track_queries;
mod track_reload;
mod worklists;

pub(crate) use canvas_workspace::sanitize_workspace;
pub(crate) use close_confirm::dirty_tab_close_dialog;
pub use cover_images::CoverTick;
pub(crate) use cover_images::viewer_source_allowed;
use cover_images::{
    CachedCover, CachedThumb, CoverCacheStore, CoverKey, decode_cover_full_and_thumb,
    decode_inline_image, inline_image_payload, media_cover_request, read_verified_cover_bytes,
};
pub(crate) use modal_stack::Modal;
#[cfg(test)]
pub(crate) use modal_stack::SEARCH_DEBOUNCE;
use models::ImportRetry;
pub use models::{
    CommandCenterMode, ImageViewerModel, ImportDialogMode, ImportDialogModel, QuitGuardUi,
    SettingsTab, ShellRoute, Toast, ToolWindowRecord, TrackSelectMode, WorklistDraftRequest,
};
pub(crate) use rv_core::{I64Map, I64Set, i64_map_with_capacity, i64_set_with_capacity};
pub use selection_slice::TrackSelectionSlice;
#[cfg(test)]
pub(crate) use settings_writes::WORKSPACE_PERSIST_DEBOUNCE;
use toasts::RetryToastTimer;
use track_queries::{
    default_worklist_id, empty_overview, empty_summary, get_track_row, load_track_query,
    query_playing_track, query_tracks_for_table,
};
use track_reload::{LocateTrack, PreparedPage, ReloadPlan, TrackReload};

use crate::canvas::CanvasLayoutSlice;
use crate::canvas::layout_slice::SharedViewport;
use crate::canvas::tab_runtime::TabRuntime;
use crate::menu;
use crate::plugins::{HostSnapshotSlice, PluginRegistry, WorkbenchHost, builtin_modules};
use futures::StreamExt;
use gpui_kit::base::ToastManager;
use gpui_kit::{
    AnyWindowHandle, AppContext, Context, Entity, Pixels, Point, RenderImage, SharedString, Task,
    WeakEntity,
};
use rv_app::{AppService, PlaybackUiSnapshot, TranscodeJobRecord};
use rv_core::{
    AddPathsParams, AppSettings, AttentionReason, BackendEvent, ColorThemeId, ColumnId,
    LayoutPresetId, LibraryFilters, LibraryPage, LibraryQuery, LibraryRootRow, LibraryView,
    OpenImageViewerInput, Overview, PlaybackMode, ScanReport, SelectionSummary, SettingsPatch,
    SettingsResetParams, SortDir, SortField, SortSpec, SyncWorkspaceParams, ThemePreference,
    TrackIdsParams, TrackRow, ViewCounts, WorklistIdParams, WorklistSummary, WorklistTracksParams,
    WorkspaceState, current_platform,
};
use rv_db::{FTS_MIN_CHARS, MAX_QUERY_LIMIT, MAX_TABLE_QUERY_LIMIT, TrackQueryOptions};
use rv_i18n::{self, ApplicationMenuState};
use rv_plugin_api::HostEventBus;
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme::{self, MonoTheme};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

#[cfg(test)]
type ImportGate = (
    std::sync::mpsc::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Desktop workbench state. Every mutating method notifies GPUI.
pub struct WorkbenchState {
    app: Arc<AppService>,
    tokio: tokio::runtime::Handle,
    settings: AppSettings,
    system_dark: bool,
    mono: MonoTheme,
    workspace: WorkspaceState,
    window_displays: HashMap<String, crate::app::WindowDisplayRecord>,
    tool_windows: BTreeMap<String, ToolWindowRecord>,
    shell_route: ShellRoute,
    has_persisted_workspace: bool,
    workspace_published: bool,
    welcome_step: u8,
    welcome_preset: LayoutPresetId,
    block_palette_open: bool,
    presets_popover_open: bool,
    canvas_item_seq: u64,
    worklists: Vec<WorklistSummary>,
    query: LibraryQuery,
    tracks_page: LibraryPage,
    tracks_revision: u64,
    track_row_ids: Arc<[i64]>,
    track_row_index: Arc<I64Map<usize>>,
    tracks_worklist_id: Option<i64>,
    tracks_query: Option<LibraryQuery>,
    tracks_error: Option<String>,
    tracks_loading: bool,
    track_query_revision: u64,
    locate_request_revision: u64,
    locate_request: Option<LocateTrack>,
    library_reload_pending: bool,
    #[cfg(test)]
    async_track_reloads: bool,
    #[cfg(any(test, feature = "test-support"))]
    next_track_reload_gate: Option<crate::test_support::CompletionGate>,
    view_counts: ViewCounts,
    overview: Overview,
    library_roots: Vec<LibraryRootRow>,
    selected_track_ids: Arc<[i64]>,
    selection_revision: u64,
    selected_track_id_set: Arc<I64Set>,
    active_track_id: Option<i64>,
    selection_anchor: Option<i64>,
    selection_summary: SelectionSummary,
    /// `(selection_revision, library_revision)` the summary was computed for.
    summary_key: (u64, u64),
    selection_summary_task: Option<Task<()>>,
    /// `(worklist, library_revision)` the view counts and overview were fetched for.
    counts_key: Option<(Option<i64>, u64)>,
    search_debounce: Option<Task<()>>,
    library_writes_in_flight: usize,
    /// A worklist-wide change arrived without track ids: compare the playback queue's
    /// worklist summary when the next reload brings the worklist list.
    queue_worklist_check: bool,
    #[cfg(test)]
    track_reloads_started: usize,
    /// `(counts and overview fetched, selection summarized)` by the last reload.
    #[cfg(test)]
    last_reload_plan: (bool, bool),
    /// `(Theme applies, menu rebuilds)` since boot.
    #[cfg(test)]
    appearance_applies: (usize, usize),
    selection_slice: Entity<TrackSelectionSlice>,
    pending_locate_track_id: Option<i64>,
    pending_locate_revision: u64,
    playback_snapshot: PlaybackUiSnapshot,
    last_emitted_player: Option<rv_plugin_api::PlayerSnapshot>,
    playing_track: Option<TrackRow>,
    transcode_jobs: Vec<TranscodeJobRecord>,
    search_query: Option<SharedString>,
    pending_tab_close: Option<close_confirm::PendingTabClose>,
    active_ai_runs: i64,
    quit_guard_request_id: Option<String>,
    quit_confirmed: bool,
    auto_quit_on_confirm: bool,
    settings_open: bool,
    settings_tab: SettingsTab,
    import_dialog: ImportDialogModel,
    import_revision: u64,
    #[cfg(test)]
    import_gate: Option<ImportGate>,
    image_viewer: ImageViewerModel,
    viewer_origin_window: Option<AnyWindowHandle>,
    viewer_revision: u64,
    viewer_image: Option<Arc<RenderImage>>,
    viewer_decode_requested: bool,
    viewer_decoding: bool,
    command_center_open: bool,
    command_center_mode: CommandCenterMode,
    command_center_query: String,
    command_center_suspended_search: Option<String>,
    toasts: ToastManager<u64, Toast>,
    retry_toast_timers: HashMap<u64, RetryToastTimer>,
    next_toast_id: u64,
    /// Whether the lifecycle pump task is running.
    toast_pump_active: bool,
    backend_event_revision: u64,
    #[cfg(any(test, feature = "test-support"))]
    last_backend_event: Option<BackendEvent>,
    library_revision: u64,
    library_content_revision: u64,
    covers: CoverCacheStore,
    cover_tick: Entity<CoverTick>,
    canvas_layout: Entity<CanvasLayoutSlice>,
    pub(crate) tab_runtime: TabRuntime,
    shared_viewport: SharedViewport,
    worklist_actions_for: Option<i64>,
    worklist_actions_at: Option<Point<Pixels>>,
    worklist_actions_empty: bool,
    close_latch: bool,
    plugin_services: Rc<WorkbenchHost>,
    worklist_draft: Option<WorklistDraftRequest>,
    draft_revision: u64,
    last_edit_batch_id: Option<i64>,
    viewport: (f64, f64),
    native_dialogs: bool,
    text_editing: u32,
    clear_confirm_worklist_id: Option<i64>,
    /// `(deleted, fallback)` while the active worklist is being deleted: the worklist to show
    /// once it is gone, even if its change is drained before the delete completes.
    delete_fallback: Option<(i64, i64)>,
    /// Color theme, mode, locale, system-dark, and UI font size last pushed into GPUI.
    applied_appearance: Option<(
        ColorThemeId,
        ThemePreference,
        rv_core::Locale,
        bool,
        rv_core::UiFontSize,
    )>,
    /// Inputs of the native menu bar last built.
    applied_menu: Option<preferences::MenuInputs>,
    /// The settings writer: queued writes, the applied revision, and the workspace persist.
    settings_sync: settings_writes::SettingsSync,
    sync_events: broadcast::Receiver<BackendEvent>,
    draining_events: bool,
    bridges_started: bool,
}

impl std::fmt::Debug for WorkbenchState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WorkbenchState")
            .finish_non_exhaustive()
    }
}

const MAIN_SENDER: &str = "main";

impl WorkbenchState {
    /// Create the shell state and start loading the library.
    pub fn new(
        app: Arc<AppService>,
        tokio: tokio::runtime::Handle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_library_loading(app, tokio, cfg!(test), cx)
    }

    /// Create the shell state with explicit control over synchronous vs async initial library load.
    pub fn new_with_library_loading(
        app: Arc<AppService>,
        tokio: tokio::runtime::Handle,
        synchronous: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<PluginRegistry>() {
            PluginRegistry::install(cx, builtin_modules());
        }
        let (snapshot, has_persisted_workspace) = app.initial_settings().unwrap_or_else(|_| {
            (
                rv_core::SettingsSnapshot {
                    settings: AppSettings::default(),
                    revision: 0,
                },
                false,
            )
        });
        let settings_sync = settings_writes::SettingsSync::new(&snapshot);
        let settings = snapshot.settings;
        let workspace_published = has_persisted_workspace && settings.startup.restore_workspace;
        let system_dark = false;
        let mono = MonoTheme::resolve(settings.color_theme, settings.theme, system_dark);
        let registry = PluginRegistry::global(cx);
        let (shell_route, workspace) = if !has_persisted_workspace {
            (
                ShellRoute::Welcome,
                sanitize_workspace(WorkspaceState::from_preset(LayoutPresetId::Blank), registry),
            )
        } else {
            let ws = sanitize_workspace(
                if settings.startup.restore_workspace {
                    settings.workspace.clone()
                } else {
                    WorkspaceState::default()
                },
                registry,
            );
            (
                ShellRoute::Workbench {
                    editing_layout: false,
                },
                ws,
            )
        };
        let sync_events = app.subscribe_events();
        let window_displays = std::fs::read(app.data_dir().join("window-displays.json"))
            .ok()
            .and_then(|bytes| {
                serde_json::from_slice::<HashMap<String, serde_json::Value>>(&bytes).ok()
            })
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(key, value)| {
                serde_json::from_value(value)
                    .ok()
                    .map(|record| (key, record))
            })
            .collect();
        let playback_snapshot = app.playback().snapshot();
        let transcode_jobs = app.transcode_jobs_snapshot();
        let shared_viewport: SharedViewport = Arc::new(std::sync::Mutex::new(
            crate::canvas::layout_slice::FALLBACK_VIEWPORT_SIZE,
        ));
        let initial_rtl = rv_i18n::is_rtl_locale(settings.locale);
        let initial_editing = matches!(
            shell_route,
            ShellRoute::Workbench {
                editing_layout: true
            }
        );
        let entries_map = registry.entry_map();
        let canvas_layout = cx.new(|cx| {
            CanvasLayoutSlice::from_workspace(
                Arc::clone(&shared_viewport),
                initial_rtl,
                initial_editing,
                &workspace,
                Some(&entries_map),
                cx,
            )
        });
        let selection_slice = cx.new(|_| TrackSelectionSlice::new(empty_summary()));
        let host_snapshot = cx.new(|_| HostSnapshotSlice {
            tabs: workspace.tabs.clone(),
            running_tabs: workspace
                .tabs
                .values()
                .map(|tab| (tab.plugin.clone(), tab.run_id.clone()))
                .collect(),
            player: tool_windows::player_snapshot_from_ui(&playback_snapshot),
            native_dialogs: false,
            last_edit_batch_id: None,
        });
        let plugin_services = Rc::new(WorkbenchHost {
            state: cx.weak_entity(),
            app: Arc::clone(&app),
            tokio: tokio.clone(),
            events: cx.new(|_| HostEventBus),
            appearance: cx.new(|_| (settings.locale, mono)),
            selection: selection_slice.clone(),
            canvas_layout: canvas_layout.clone(),
            worklists: cx.new(|_| (workspace.active_worklist_id, Vec::new())),
            snapshot: host_snapshot,
            track_titles: cx.new(|_| HashMap::new()),
            search_query: cx.new(|_| None),
            modal_open: cx.new(|_| false),
            pending_ops: Default::default(),
        });
        let mut state = Self {
            app,
            tokio,
            settings,
            system_dark,
            mono,
            workspace,
            window_displays,
            tool_windows: BTreeMap::new(),
            shell_route,
            has_persisted_workspace,
            workspace_published,
            welcome_step: 1,
            welcome_preset: LayoutPresetId::ClassicWorkbench,
            block_palette_open: false,
            presets_popover_open: false,
            canvas_item_seq: 0,
            worklists: Vec::new(),
            query: LibraryQuery {
                sort: Some(SortSpec {
                    field: SortField::WorklistPosition,
                    dir: SortDir::Asc,
                }),
                limit: Some(MAX_QUERY_LIMIT),
                ..LibraryQuery::default()
            },
            tracks_page: LibraryPage {
                rows: Vec::new(),
                total: 0,
            },
            tracks_revision: 0,
            track_row_ids: Arc::from([]),
            track_row_index: Arc::new(i64_map_with_capacity(0)),
            tracks_worklist_id: None,
            tracks_query: None,
            tracks_error: None,
            tracks_loading: false,
            track_query_revision: 0,
            locate_request_revision: 0,
            locate_request: None,
            library_reload_pending: true,
            #[cfg(test)]
            async_track_reloads: !synchronous,
            #[cfg(any(test, feature = "test-support"))]
            next_track_reload_gate: None,
            view_counts: ViewCounts {
                all: 0,
                needs_attention: 0,
                recently_added: 0,
                missing: 0,
            },
            overview: empty_overview(),
            library_roots: Vec::new(),
            selected_track_ids: Arc::from([]),
            selection_revision: 0,
            selected_track_id_set: Arc::new(i64_set_with_capacity(0)),
            active_track_id: None,
            selection_anchor: None,
            selection_summary: empty_summary(),
            summary_key: (0, 0),
            selection_summary_task: None,
            counts_key: None,
            search_debounce: None,
            library_writes_in_flight: 0,
            queue_worklist_check: false,
            #[cfg(test)]
            track_reloads_started: 0,
            #[cfg(test)]
            last_reload_plan: (false, false),
            #[cfg(test)]
            appearance_applies: (0, 0),
            selection_slice,
            pending_locate_track_id: None,
            pending_locate_revision: 0,
            playback_snapshot,
            last_emitted_player: None,
            playing_track: None,
            transcode_jobs,
            search_query: None,
            pending_tab_close: None,
            active_ai_runs: 0,
            quit_guard_request_id: None,
            quit_confirmed: false,
            auto_quit_on_confirm: false,
            settings_open: false,
            settings_tab: SettingsTab::General,
            import_dialog: ImportDialogModel::default(),
            import_revision: 0,
            #[cfg(test)]
            import_gate: None,
            image_viewer: ImageViewerModel::default(),
            viewer_origin_window: None,
            viewer_revision: 0,
            viewer_image: None,
            viewer_decode_requested: false,
            viewer_decoding: false,
            command_center_open: false,
            command_center_mode: CommandCenterMode::Search,
            command_center_query: String::new(),
            command_center_suspended_search: None,
            toasts: ToastManager::new(rv_ui_kit::components::toast_motion()),
            retry_toast_timers: HashMap::new(),
            next_toast_id: 1,
            toast_pump_active: false,
            backend_event_revision: 0,
            #[cfg(any(test, feature = "test-support"))]
            last_backend_event: None,
            library_revision: 0,
            library_content_revision: 0,
            covers: CoverCacheStore::default(),
            cover_tick: cx.new(|_| CoverTick(0)),
            canvas_layout,
            tab_runtime: TabRuntime::default(),
            shared_viewport,
            worklist_actions_for: None,
            worklist_actions_at: None,
            worklist_actions_empty: false,
            close_latch: false,
            plugin_services,
            worklist_draft: None,
            draft_revision: 0,
            last_edit_batch_id: None,
            viewport: (1280.0, 820.0),
            native_dialogs: false,
            text_editing: 0,
            clear_confirm_worklist_id: None,
            delete_fallback: None,
            applied_appearance: None,
            applied_menu: None,
            settings_sync,
            sync_events,
            draining_events: false,
            bridges_started: false,
        };
        state.library_revision = 1;
        state.reconcile_tab_visibility(Instant::now(), cx);
        cx.observe_self(Self::sync_retry_toast_timers).detach();
        cx.observe_self(|state, cx| {
            let open = state.modal_open();
            if *state.plugin_services.modal_open.read(cx) != open {
                state
                    .plugin_services
                    .modal_open
                    .update(cx, |slot, _| *slot = open);
            }
        })
        .detach();
        state.sync_quit_guard(cx);
        if cx.has_global::<gpui_kit::component::Theme>() {
            state.reapply_appearance(cx);
        }
        if synchronous {
            state.reload_tracks_silent(cx);
        } else {
            state.reload_tracks_async(cx);
        }
        state
    }
}

/// Marker so the entity type stays named in rustdoc.
pub type WorkbenchEntity = Entity<WorkbenchState>;
