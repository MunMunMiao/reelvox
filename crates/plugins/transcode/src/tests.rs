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
    App, AppContext, ElementId, Entity, Global, Pixels, RenderImage, Role, SharedString, Size,
    TestAppContext, Window, px, size,
};
use rv_app::{
    AppService, AppServiceConfig, EnqueueTranscodeInput, HeadlessDesktopShellHooks,
    TranscodeJobPhase,
};
use rv_components::ToastTone;
use rv_core::{
    AppCapabilities, BackendEvent, ColorThemeId, Locale, ThemePreference, TranscodeConflictPolicy,
    TranscodeEncoderChoice, TranscodeOutcome, TranscodeOutcomeStatus, TranscodePresetConfig,
    TranscodePresetId, TranscodeTargetFormat, TranscodeTracksResult, WorklistMode, WorklistSummary,
};
use rv_plugin_api::{
    CoverLoad, HostEvent, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind,
    LauncherContribution, MenuContext, MenuItemAction, NativeMenuSlot, PlayerSnapshot,
    PluginCategory, PluginHost, ReopenAction, ResolvedTrackMenuItem, SelectionScope, SurfaceKind,
    TabVisibility, decode_state, encode_state,
};
use rv_ui_kit::theme::MonoTheme;
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::settings_page::available_encoders_for_format;
use crate::{
    DISPATCH_ENTRY, QUEUE_ENTRY, SETTINGS_PAGE_PRESETS, TRANSCODE_PLUGIN, TranscodeDispatchState,
    TranscodeDispatchView, TranscodePresetsSettingsView, TranscodeQueueView, module,
};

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
    tabs: RefCell<BTreeMap<String, rv_core::TabRecord>>,
    toasts: RefCell<Vec<(String, ToastTone)>>,
    closed_tabs: RefCell<Vec<String>>,
    imported_paths: RefCell<Vec<(Vec<String>, Option<i64>)>>,
    worklists: RefCell<Vec<WorklistSummary>>,
    active_worklist: RefCell<Option<i64>>,
    settings_opened: RefCell<Vec<(&'static str, &'static str)>>,
    events: Entity<HostEventBus>,
}

impl FakeHost {
    fn with_tabs(tabs: Vec<rv_core::TabRecord>, cx: &mut TestAppContext) -> Rc<Self> {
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
            settings_opened: RefCell::default(),
            events,
        })
    }

    fn with_app(
        app: Arc<AppService>,
        runtime: Handle,
        tabs: Vec<rv_core::TabRecord>,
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
            settings_opened: RefCell::default(),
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
        MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true)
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

    fn notify_plugin_settings_changed(&self, plugin: &'static str, cx: &mut App) {
        self.events.update(cx, |_, cx| {
            cx.emit(HostEvent::PluginSettingsChanged { plugin });
        });
    }

    fn open_settings_page(&self, plugin: &'static str, page: &'static str, _cx: &mut App) {
        self.settings_opened.borrow_mut().push((plugin, page));
    }

    fn tab(&self, tab_id: &str, _cx: &App) -> Option<rv_core::TabRecord> {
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
fn module_registers_queue_block_dispatch_window_and_presets_settings_page() {
    let plugin_module = module();
    assert_eq!(plugin_module.id(), TRANSCODE_PLUGIN);
    assert_eq!(plugin_module.name_key(), "transcode.name");
    let pages = plugin_module.settings_pages();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, SETTINGS_PAGE_PRESETS);
    assert_eq!(pages[0].label_key, "settings.nav.transcodePresets");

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
    assert_eq!(dispatch.commands[0].id, "add");
    assert_eq!(dispatch.commands[0].native_menu, Some(NativeMenuSlot::Edit));
    assert_eq!(dispatch.menu_items.len(), 1);
    assert_eq!(dispatch.menu_items[0].id, "transcode-as");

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

#[test]
fn platform_encoder_filtering_respects_darwin_win32_and_linux_capabilities() {
    let darwin = AppCapabilities::mock_darwin();
    let win32 = AppCapabilities::mock_win32();
    let linux_min = AppCapabilities::mock_linux_wayland_minimal();

    let darwin_aac = available_encoders_for_format(TranscodeTargetFormat::Aac, &darwin);
    assert!(darwin_aac.contains(&(
        TranscodeEncoderChoice::PlatformNative,
        "transcode.presets.encoder.appleAudioToolbox"
    )));
    assert!(
        !darwin_aac
            .iter()
            .any(|(_, k)| *k == "transcode.presets.encoder.mediaFoundation")
    );

    let win32_aac = available_encoders_for_format(TranscodeTargetFormat::Aac, &win32);
    assert!(win32_aac.contains(&(
        TranscodeEncoderChoice::PlatformNative,
        "transcode.presets.encoder.mediaFoundation"
    )));
    assert!(
        !win32_aac
            .iter()
            .any(|(_, k)| *k == "transcode.presets.encoder.appleAudioToolbox")
    );

    let linux_aac = available_encoders_for_format(TranscodeTargetFormat::Aac, &linux_min);
    assert_eq!(
        linux_aac,
        vec![(
            TranscodeEncoderChoice::Ffmpeg,
            "transcode.presets.encoder.ffmpeg"
        )],
        "on Linux AAC must show read-only FFmpeg only"
    );
}

#[gpui_kit::test]
fn dispatch_plan_command_rejects_empty_and_on_reopen_replaces_targets(cx: &mut TestAppContext) {
    let initial = TranscodeDispatchState {
        preset_id: TranscodePresetId::Wav,
        dest_dir: "/tmp/out".to_owned(),
        target_track_ids: vec![10],
        worklist_id: Some(1),
        ..Default::default()
    };
    let services = FakeHost::with_tabs(
        vec![rv_core::TabRecord {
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
        let decoded: TranscodeDispatchState = decode_state(&planned.state);
        assert_eq!(decoded.target_track_ids, vec![5, 3]);
        assert_eq!(decoded.worklist_id, Some(7));
        assert_eq!(decoded.preset_id, TranscodePresetId::Flac);

        let existing = services.tab("dispatch-tab", cx).expect("existing");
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
    });
}

#[gpui_kit::test]
async fn compact_queue_view_and_context_submenu_pruning_and_4level_settings(
    cx: &mut TestAppContext,
) {
    let (dir, runtime) = init_runtime(cx);
    let hooks = Arc::new(HeadlessDesktopShellHooks::default());
    let mut config = AppServiceConfig::in_memory_for_testing(&dir);
    config.shell_hooks = Some(hooks.clone());
    config.capabilities_override = Some(AppCapabilities::mock_linux_wayland_minimal());
    let app = Arc::new(AppService::open(config).unwrap());

    // On minimal Linux without FFmpeg, AAC/Opus/MP3 presets MUST be pruned from context submenu,
    // leaving pure-Rust lossless presets + "other-preset" + "manage-presets".
    let queue_tab = rv_core::TabRecord {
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

    cx.update(|cx| {
        let plugin_module = module();
        let dispatch_manifest = plugin_module.entries()[1].manifest();
        let MenuItemAction::Submenu(build_sub) = &dispatch_manifest.menu_items[0].action else {
            panic!("expected Submenu");
        };
        let sub_items = build_sub(
            &MenuContext {
                track_ids: vec![1],
                worklist_id: Some(1),
                row_has_cover: false,
            },
            &plugin_host,
            cx,
        );
        let sub_ids: Vec<&str> = sub_items.iter().map(|s| s.id.as_ref()).collect();
        let unavailable: Vec<_> = sub_items
            .iter()
            .filter(|s| {
                s.id.contains("aac") || s.id.contains("mp3") || s.id.contains("opus")
            })
            .collect();
        assert!(
            !unavailable.is_empty(),
            "unavailable FFmpeg presets must remain visible (disabled) in Transcode › submenu: {sub_ids:?}"
        );
        for item in unavailable {
            assert!(
                item.command.is_empty(),
                "FFmpeg-unavailable preset {} must have empty command (disabled)",
                item.id
            );
            assert!(
                item.label.contains("FFmpeg"),
                "FFmpeg-unavailable preset {} must include Requires FFmpeg suffix: {}",
                item.id,
                item.label
            );
        }
        assert!(sub_ids.contains(&"other-preset"));
        assert!(sub_ids.contains(&"manage-presets"));
    });

    let (window, view) =
        rv_ui_kit::test_support::open_test_window(cx, Some(size(px(540.), px(440.))), |_, cx| {
            cx.new(|cx| TranscodeQueueView::new("q1".into(), plugin_host.clone(), cx))
        });
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("transcode-queue-empty-q1").is_some());
        assert!(window.try_find("transcode-queue-overflow-q1").is_some());
        assert!(window.find_all_by_role(Role::RadioGroup).is_empty());
        assert!(window.find_all_by_role(Role::TextInput).is_empty());
        window.click("transcode-queue-overflow-q1", cx);
        window.render_frame(cx);
        window.click("transcode-queue-presets-q1", cx);
    })
    .unwrap();
    assert_eq!(
        *host.settings_opened.borrow(),
        vec![(TRANSCODE_PLUGIN, SETTINGS_PAGE_PRESETS)]
    );

    // Enqueue a failing job and verify compact row & clear finished.
    let mut backend_rx = app.subscribe_events();
    let job_id = app
        .transcode_enqueue(EnqueueTranscodeInput::from_builtin(
            TranscodePresetId::Flac,
            None,
            None,
            vec![888_888],
            Default::default(),
        ))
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

    cx.update_window(window, |_, window, cx| {
        assert!(
            window
                .try_find(SharedString::from(format!(
                    "transcode-queue-job-q1-{job_id}"
                )))
                .is_some()
        );
        window.click("transcode-queue-overflow-q1", cx);
        window.render_frame(cx);
        window.click("transcode-queue-clear-q1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(app.transcode_jobs_snapshot().is_empty());

    // Test Queued + Running + Completed compact rows with Cancel & Reveal.
    *host.worklists.borrow_mut() = vec![WorklistSummary {
        id: 5,
        name: "Exports".into(),
        position: 0,
        is_default: false,
        kind: WorklistMode::Custom,
        watched_root_path: None,
        track_count: 0,
        created_at: String::new(),
        updated_at: String::new(),
    }];
    let running = rv_app::TranscodeJobRecord {
        job_id: 41,
        preset_id: TranscodePresetId::Flac,
        preset_config: None,
        conflict_policy: TranscodeConflictPolicy::AppendNumber,
        dest_dir: None,
        worklist_id: None,
        track_ids: vec![1, 2],
        mastering: Default::default(),
        phase: TranscodeJobPhase::Running {
            processed: 1,
            total: 2,
            current_path: Some("/music/song.wav".into()),
        },
    };
    let completed = rv_app::TranscodeJobRecord {
        job_id: 42,
        preset_id: TranscodePresetId::Flac,
        preset_config: None,
        conflict_policy: TranscodeConflictPolicy::AppendNumber,
        dest_dir: None,
        worklist_id: Some(5),
        track_ids: vec![1],
        mastering: Default::default(),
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
            v.set_test_jobs(Some(vec![running, completed]), cx);
        });
    });
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("transcode-queue-job-q1-41").is_some());
        assert!(window.try_find("transcode-queue-progress-q1-41").is_some());
        assert!(window.try_find("transcode-queue-pct-q1-41").is_some());
        assert!(window.try_find("transcode-queue-speed-q1-41").is_some());
        assert!(window.try_find("transcode-queue-cancel-q1-41").is_some());
        assert!(window.try_find("transcode-reveal-q1-42-0").is_some());
        window.click("transcode-queue-cancel-q1-41", cx);
        window.click("transcode-reveal-q1-42-0", cx);
    })
    .unwrap();
    assert_eq!(
        hooks.log().revealed_paths,
        vec![PathBuf::from("/music/out.flac")]
    );

    // Test 4-level TranscodePresetsSettingsView master -> detail 3 UnderlineTabs.
    let mut inner_settings: Option<Entity<TranscodePresetsSettingsView>> = None;
    let (settings_win, _page) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(860.), px(640.))),
        |window, cx| {
            let inner = cx.new(|cx| {
                TranscodePresetsSettingsView::new(PluginHost::new(host.clone(), None), window, cx)
            });
            inner_settings = Some(inner.clone());
            let focus = cx.focus_handle();
            cx.new(|cx| rv_plugin_api::settings::SettingsPage::new(inner, focus, cx))
        },
    );
    cx.run_until_parked();
    let first_id = cx.read(|cx| {
        inner_settings.as_ref().unwrap().read(cx).presets()[0]
            .id
            .clone()
    });
    cx.update_window(settings_win, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("transcode-presets-primary-add").is_some());
        assert!(window.try_find("transcode-presets-filter-input").is_some());
        assert!(
            window
                .try_find(ElementId::Name(
                    format!("transcode-preset-ctx-badge-{first_id}").into()
                ))
                .is_some()
        );
        window.click(
            ElementId::Name(format!("transcode-preset-row-{first_id}").into()),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("transcode-presets-back").is_some());
        assert!(window.try_find("transcode-preset-tab-encoding").is_some());
        assert!(window.try_find("transcode-preset-tab-naming").is_some());
        assert!(window.try_find("transcode-preset-tab-dsp").is_none());
        assert!(
            window
                .try_find("transcode-preset-samplerate-select")
                .is_some()
        );
        assert!(window.try_find("transcode-preset-dsp-select").is_some());

        window.click("transcode-preset-tab-naming", cx);
        window.render_frame(cx);
        assert!(window.try_find("transcode-preset-template-input").is_some());
        assert!(window.try_find("transcode-preset-live-preview").is_some());
        assert!(window.try_find("transcode-preset-vars-trigger").is_some());
        assert!(
            window
                .try_find("transcode-preset-copy-tags-switch")
                .is_some()
        );
        assert!(
            window
                .try_find("transcode-preset-embed-cover-switch")
                .is_some()
        );
        window.click("transcode-preset-vars-trigger", cx);
        window.render_frame(cx);
        assert!(window.try_find("transcode-preset-chip-artist").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn dispatch_view_enqueues_and_closes_tab_on_start(cx: &mut TestAppContext) {
    let (dir, runtime) = init_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let initial_state = TranscodeDispatchState {
        preset_id: TranscodePresetId::Wav,
        preset_config_id: None,
        conflict_policy: TranscodeConflictPolicy::SkipExisting,
        dest_dir: "/tmp/exports".to_owned(),
        target_track_ids: vec![101, 102],
        worklist_id: None,
        ..Default::default()
    };
    let dispatch_tab = rv_core::TabRecord {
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
    let (window, _view) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(520.), px(440.))),
        |window, cx| cx.new(|cx| TranscodeDispatchView::new("d1".into(), plugin_host, window, cx)),
    );
    cx.run_until_parked();

    cx.update_window(window, |_, window, cx| {
        assert!(window.find_all_by_role(Role::TextInput).is_empty());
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
    assert_eq!(
        jobs[0].preset_config.as_ref().map(|p| p.format),
        Some(TranscodeTargetFormat::Flac)
    );
    assert_eq!(jobs[0].dest_dir, Some(PathBuf::from("/tmp/exports")));
    assert_eq!(jobs[0].track_ids, vec![101, 102]);
    assert_eq!(*host.closed_tabs.borrow(), vec!["d1".to_owned()]);
}

#[gpui_kit::test]
fn corrupt_transcode_state_warns_once_per_tab_across_redraws(cx: &mut TestAppContext) {
    let services = FakeHost::with_tabs(
        vec![
            rv_core::TabRecord {
                id: "bad-1".to_owned(),
                plugin: DISPATCH_ENTRY.to_owned(),
                run_id: "dispatch".to_owned(),
                title: None,
                state: json!({"destDir": false}),
            },
            rv_core::TabRecord {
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
    let _ = TranscodePresetConfig::builtin_defaults();
}
