use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::test::{TestEventExt, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, Entity, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, RenderImage, SharedString,
    TestAppContext, Window, point, px, size,
};
use rv_app::{AppService, AppServiceConfig};
use rv_core::{
    ColorThemeId, ColumnId, CreateWorklistParams, LibraryQuery, Locale, SortDir, SortField,
    SortSpec, TabRecord, ThemePreference, TrackRow, WorklistSummary, WorklistTracksParams,
    format_tracks_tsv_with,
};
use rv_db::NewTrack;
use rv_plugin_api::{
    CoverLoad, HostEvent, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind,
    MenuContext, MenuGroup, PlayerSnapshot, PluginHost, ResolvedTrackMenuAction,
    ResolvedTrackMenuItem, SelectionScope, SubmenuItem, SurfaceKind, TabVisibility,
};
use rv_ui_kit::components::ToastTone;
use rv_ui_kit::theme::MonoTheme;
use serde_json::Value;
use tempfile::TempDir;
use tokio::runtime::{Handle, Runtime};
use tokio::task::AbortHandle;

use crate::test_support::{ID, LibraryPluginView, RUN_ID, format_tracks_tsv_localized};

#[derive(Default)]
struct RecordedHostCalls {
    selection_updates: Vec<(Option<i64>, Arc<[i64]>, Option<i64>)>,
    locate_results: Vec<(i64, bool)>,
    plugin_commands: Vec<(&'static str, &'static str, Invocation)>,
    toasts: Vec<(String, ToastTone)>,
    tab_states: Vec<(String, Value)>,
    imported_paths: Vec<(Vec<String>, Option<i64>)>,
    text_editing: bool,
}

struct FakeHost {
    app: Arc<AppService>,
    tokio: Handle,
    bus: Entity<HostEventBus>,
    tabs: RefCell<BTreeMap<String, TabRecord>>,
    locale: RefCell<Locale>,
    theme: RefCell<MonoTheme>,
    search_query: RefCell<Option<SharedString>>,
    active_worklist: RefCell<Option<i64>>,
    selected: RefCell<Arc<[i64]>>,
    active_track: RefCell<Option<i64>>,
    last_edit_batch_id: RefCell<Option<i64>>,
    menu_items: RefCell<Vec<ResolvedTrackMenuItem>>,
    recorded: RefCell<RecordedHostCalls>,
}

impl FakeHost {
    fn new(app: Arc<AppService>, tokio: Handle, cx: &mut App) -> Rc<Self> {
        let bus = cx.new(|_| HostEventBus);
        Rc::new(Self {
            app,
            tokio,
            bus,
            tabs: RefCell::new(BTreeMap::new()),
            locale: RefCell::new(Locale::EnUs),
            theme: RefCell::new(MonoTheme::resolve(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                true,
            )),
            search_query: RefCell::new(None),
            active_worklist: RefCell::new(None),
            selected: RefCell::new(Arc::from([])),
            active_track: RefCell::new(None),
            last_edit_batch_id: RefCell::new(None),
            menu_items: RefCell::new(Vec::new()),
            recorded: RefCell::new(RecordedHostCalls::default()),
        })
    }

    fn emit(&self, event: HostEvent, cx: &mut App) {
        self.bus.update(cx, |_, cx| cx.emit(event));
    }
}

impl HostServices for FakeHost {
    fn app(&self, _: &App) -> Arc<AppService> {
        self.app.clone()
    }

    fn tokio(&self, _: &App) -> Handle {
        self.tokio.clone()
    }

    fn locale(&self, _: &App) -> Locale {
        *self.locale.borrow()
    }

    fn theme(&self, _: &App) -> MonoTheme {
        *self.theme.borrow()
    }

    fn is_rtl(&self, _: &App) -> bool {
        *self.locale.borrow() == Locale::Ar
    }

    fn note_text_editing(&self, active: bool, _: &mut App) {
        self.recorded.borrow_mut().text_editing = active;
    }

    fn pane_size(&self, _: &str, window: &Window, _: &App) -> gpui_kit::Size<gpui_kit::Pixels> {
        window.viewport_size()
    }

    fn cover_thumbnail(&self, _: i64, _: Option<&str>, _: &mut App) -> Option<Arc<RenderImage>> {
        None
    }

    fn cover_full(&self, _: i64, _: Option<&str>, _: &mut App) -> CoverLoad {
        CoverLoad::Missing
    }

    fn open_cover_lightbox(
        &self,
        _: i64,
        _: String,
        _: Option<String>,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn events(&self, _: &App) -> Entity<HostEventBus> {
        self.bus.clone()
    }

    fn notify_plugin_settings_changed(&self, _: &'static str, _: &mut App) {}

    fn tab(&self, tab_id: &str, _: &App) -> Option<TabRecord> {
        self.tabs.borrow().get(tab_id).cloned()
    }

    fn set_tab_state(&self, tab_id: &str, state: Value, _: &mut App) {
        if let Some(tab) = self.tabs.borrow_mut().get_mut(tab_id) {
            tab.state = state.clone();
        }
        self.recorded
            .borrow_mut()
            .tab_states
            .push((tab_id.to_owned(), state));
    }

    fn set_tab_state_quiet(&self, tab_id: &str, state: Value, cx: &mut App) {
        self.set_tab_state(tab_id, state, cx);
    }

    fn set_tab_state_and_title(&self, tab_id: &str, state: Value, _: Option<String>, cx: &mut App) {
        self.set_tab_state(tab_id, state, cx);
    }

    fn set_tab_title(&self, _: &str, _: Option<String>, _: &mut App) {}

    fn drafts_changed(&self, _: &mut App) {}

    fn has_running_tab(&self, _: &str, _: &str, _: &App) -> bool {
        false
    }

    fn rebind_tab_run_id(&self, _: &str, _: String, _: &mut App) -> bool {
        false
    }

    fn launch_default(&self, _: &'static str, _: &mut App) {}

    fn close_tab(&self, _: &str, _: &mut App) {}

    fn tab_visibility(&self, _: &str, _: &App) -> TabVisibility {
        TabVisibility::Visible
    }

    fn acquire_keep_alive(
        &self,
        _: &str,
        _: KeepAliveKind,
        _: Duration,
        _: &mut App,
    ) -> KeepAliveId {
        KeepAliveId(1)
    }

    fn renew_keep_alive(&self, _: KeepAliveId, _: Duration, _: &mut App) -> bool {
        true
    }

    fn release_keep_alive(&self, _: KeepAliveId, _: &mut App) {}

    fn register_tab_task(
        &self,
        _: &str,
        _: AbortHandle,
        _: Option<Box<dyn FnOnce() + Send>>,
        _: Option<KeepAliveId>,
        _: &mut App,
    ) -> u64 {
        1
    }

    fn unregister_tab_task(&self, _: u64, _: &mut App) {}

    fn worklists(&self, _: &App) -> Vec<WorklistSummary> {
        self.app.list_worklists().unwrap_or_default()
    }

    fn active_worklist_id(&self, _: &App) -> Option<i64> {
        *self.active_worklist.borrow()
    }

    fn selected_track_ids(&self, _: &App) -> Arc<[i64]> {
        self.selected.borrow().clone()
    }

    fn active_track_id(&self, _: &App) -> Option<i64> {
        *self.active_track.borrow()
    }

    fn cached_track_title(&self, _: i64, _: &App) -> Option<String> {
        None
    }

    fn locate_track(&self, _: i64, _: Option<i64>, _: &mut App) {}

    fn import_paths_to_worklist(&self, paths: Vec<String>, worklist_id: Option<i64>, _: &mut App) {
        self.recorded
            .borrow_mut()
            .imported_paths
            .push((paths, worklist_id));
    }

    fn reload_library(&self, _: &mut App) {}

    fn last_edit_batch_id(&self, _: &App) -> Option<i64> {
        *self.last_edit_batch_id.borrow()
    }

    fn set_last_edit_batch_id(&self, id: Option<i64>, _: &mut App) {
        *self.last_edit_batch_id.borrow_mut() = id;
    }

    fn reload_after_write(&self, _: &mut App) {}

    fn modal_open(&self, _: &App) -> bool {
        false
    }

    fn open_settings_page(&self, _: &'static str, _: &'static str, _: &mut App) {}

    fn bump_ai_catalog(&self, _: &mut App) {}

    fn native_dialogs_enabled(&self, _: &App) -> bool {
        false
    }

    fn player(&self, _: &App) -> PlayerSnapshot {
        PlayerSnapshot::default()
    }

    fn seek_or_play_track(&self, _: i64, _: f64, _: &mut App) {}

    fn run_plugin_command(
        &self,
        plugin: &'static str,
        command: &'static str,
        invocation: Invocation,
        _: &mut App,
    ) {
        self.recorded
            .borrow_mut()
            .plugin_commands
            .push((plugin, command, invocation));
    }

    fn push_toast(&self, message: String, tone: ToastTone, _: &mut App) {
        self.recorded.borrow_mut().toasts.push((message, tone));
    }

    fn track_menu_items(&self, _: &MenuContext, _: &App) -> Vec<ResolvedTrackMenuItem> {
        self.menu_items.borrow().clone()
    }

    fn set_selection(
        &self,
        worklist_id: Option<i64>,
        selected_ids: Arc<[i64]>,
        active_id: Option<i64>,
        _: &mut App,
    ) {
        *self.active_worklist.borrow_mut() = worklist_id;
        *self.selected.borrow_mut() = selected_ids.clone();
        *self.active_track.borrow_mut() = active_id;
        self.recorded
            .borrow_mut()
            .selection_updates
            .push((worklist_id, selected_ids, active_id));
    }

    fn search_query(&self, _: &App) -> Option<SharedString> {
        self.search_query.borrow().clone()
    }

    fn set_search_query(&self, query: Option<SharedString>, _: &mut App) {
        *self.search_query.borrow_mut() = query;
    }

    fn report_locate_result(&self, track_id: i64, found: bool, _: &mut App) {
        self.recorded
            .borrow_mut()
            .locate_results
            .push((track_id, found));
    }
}

struct TestHarness {
    _dir: TempDir,
    app: Arc<AppService>,
    host: Rc<FakeHost>,
    window: AnyWindowHandle,
    view: Entity<LibraryPluginView>,
}

fn boot(cx: &mut TestAppContext) -> TestHarness {
    boot_with_size(cx, 1100.0, 680.0)
}

fn boot_with_size(cx: &mut TestAppContext, width: f32, height: f32) -> TestHarness {
    cx.background_executor.allow_parking();
    let dir = TempDir::new().unwrap();
    let rt = Runtime::new().unwrap();
    let cfg = AppServiceConfig::in_memory_for_testing(dir.path());
    let app = Arc::new(AppService::open(cfg).unwrap());
    let handle = rt.handle().clone();
    cx.on_quit(move || drop(rt));
    let fake_host = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        FakeHost::new(app.clone(), handle, cx)
    });
    let services: Rc<dyn HostServices> = fake_host.clone();
    let plugin_host = PluginHost::new(services, Some("library-tab-1".into()));
    let (window, view) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(width), px(height))),
        |window, cx| {
            cx.new(|cx| LibraryPluginView::new("library-tab-1".into(), plugin_host, window, cx))
        },
    );
    TestHarness {
        _dir: dir,
        app,
        host: fake_host,
        window,
        view,
    }
}

fn seed_track(app: &AppService, name: &str, artist: &str, album: &str, duration_ms: i64) -> i64 {
    let path = format!("/music/{name}.flac");
    let track = NewTrack {
        track_key: format!("file:{path}"),
        path,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 4_096,
        mtime: 1,
        container: "flac".to_owned(),
        codec: "flac".to_owned(),
        duration_ms,
        bitrate: Some(900),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some(name.to_owned()),
        artist: Some(artist.to_owned()),
        album: Some(album.to_owned()),
        album_artist: None,
        genre: None,
        year: Some(2024),
        track_no: Some(1),
        track_total: None,
        disc_no: Some(1),
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    };
    let track_key = track.track_key.clone();
    let report = app.repo().upsert_tracks(&[track]).expect("seed track");
    report.track_ids_by_key[&track_key]
}

#[track_caller]
fn wait_until(cx: &mut TestAppContext, mut pred: impl FnMut(&mut App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if cx.update(&mut pred) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn render(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .unwrap();
}

#[test]
fn manifest_registers_singleton_canvas_block() {
    let module = crate::module();
    assert_eq!(module.id(), ID);
    assert_eq!(module.name_key(), "library.title");
    let entries = module.entries();
    assert_eq!(entries.len(), 1);
    let manifest = entries[0].manifest();
    assert_eq!(manifest.id, "library");
    assert_eq!(manifest.module_id, "library");
    assert_eq!(manifest.selection, SelectionScope::Any);
    assert_eq!(
        manifest.surface,
        SurfaceKind::CanvasBlock {
            default_span: (32, 28),
        }
    );
    assert_eq!(manifest.min_size, size(px(360.), px(220.)));
    let launcher = manifest.launcher.expect("library launcher expected");
    assert_eq!(launcher.run_id, RUN_ID);
    assert_eq!(launcher.command_label_key, "library.open");
    assert_eq!(
        launcher.keywords,
        &["library", "worklists", "tracks", "playlist"]
    );
}

#[gpui_kit::test]
fn worklist_tab_switching_reloads_scoped_tracks(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "Dawn Echo", "Artist A", "Album One", 185_000);
    let t2 = seed_track(&h.app, "Night Pulse", "Artist B", "Album Two", 242_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    let w2 = h
        .app
        .create_worklist(&CreateWorklistParams {
            name: "Favorites".to_owned(),
            insert_at: None,
        })
        .unwrap()
        .id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w2,
            track_ids: vec![t2],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        let s = state.read(cx);
        !s.tracks_loading() && s.track_row_ids() == [t1]
    });
    render(cx, h.window);

    let tab_id = ElementId::Name(format!("worklist-tab-{w2}").into());
    let row_t2 = ElementId::Name(format!("track-row-{t2}").into());
    let row_t1 = ElementId::Name(format!("track-row-{t1}").into());
    cx.update_window(h.window, |_, window, cx| {
        window.click(tab_id.clone(), cx);
        window.render_frame(cx);
    })
    .unwrap();

    wait_until(cx, |cx| {
        let s = state.read(cx);
        !s.tracks_loading() && s.active_worklist_id() == Some(w2) && s.track_row_ids() == [t2]
    });

    cx.update_window(h.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(row_t2.clone()).is_some());
        assert!(window.try_find(row_t1.clone()).is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn track_selection_sync_search_and_locate(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "Alpha", "Artist A", "Blue", 200_000);
    let t2 = seed_track(&h.app, "Beta", "Artist B Coltrane", "Giant", 210_000);
    let t3 = seed_track(&h.app, "Gamma", "Artist C", "Waltz", 220_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1, t2, t3],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        let s = state.read(cx);
        !s.tracks_loading() && s.track_row_ids().len() == 3
    });
    render(cx, h.window);

    let row_t1 = ElementId::Name(format!("track-row-{t1}").into());
    let row_t3 = ElementId::Name(format!("track-row-{t3}").into());
    cx.update_window(h.window, |_, window, cx| {
        window.click(row_t1.clone(), cx);
        let row3_pos = window.find(row_t3.clone()).bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: row3_pos,
                button: MouseButton::Left,
                click_count: 1,
                modifiers: Modifiers::shift(),
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();

    let selected = h.host.selected.borrow().clone();
    assert_eq!(selected.as_ref(), &[t1, t2, t3]);
    assert_eq!(*h.host.active_track.borrow(), Some(t3));

    *h.host.search_query.borrow_mut() = Some("Coltrane".into());
    cx.update(|cx| h.host.emit(HostEvent::SearchQueryChanged, cx));
    wait_until(cx, |cx| {
        let s = state.read(cx);
        !s.tracks_loading() && s.track_row_ids() == [t2]
    });

    cx.update(|cx| {
        h.host.emit(
            HostEvent::LocateRequested {
                track_id: t3,
                worklist_id: Some(w1),
            },
            cx,
        );
    });
    wait_until(cx, |cx| {
        let s = state.read(cx);
        !s.tracks_loading()
            && s.selected_track_ids() == [t3]
            && h.host
                .recorded
                .borrow()
                .locate_results
                .contains(&(t3, true))
    });
}

#[gpui_kit::test]
fn column_resize_60_steps_keeps_parent_renders_at_zero(cx: &mut TestAppContext) {
    let h = boot_with_size(cx, 1100.0, 640.0);
    let t1 = seed_track(&h.app, "Resized Track", "Artist", "Album", 190_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    let table = cx.read(|cx| h.view.read(cx).table_view().clone());
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).tracks().is_empty()
    });

    for auto_size in [true, false] {
        cx.update(|cx| state.update(cx, |s, cx| s.set_auto_size_columns(auto_size, cx)));
        render(cx, h.window);

        let (handle, width_before, parent_before, recomputes_before) = cx
            .update_window(h.window, |_, window, cx| {
                window.render_frame(cx);
                let handle = window.find("col-resize-title").bounds().center();
                let width = window.find("col-header-title").bounds().size.width;
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        position: handle,
                        button: MouseButton::Left,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
                (
                    handle,
                    width,
                    h.view.read(cx).render_count_for_test(),
                    table.read(cx).resolved_width_recomputes_for_test(),
                )
            })
            .unwrap();

        for step in 1..=60 {
            cx.update_window(h.window, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(handle.x + px(step as f32), handle.y),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear(cx);
            })
            .unwrap();
        }

        cx.update_window(h.window, |_, window, cx| {
            assert!(window.find("col-header-title").bounds().size.width > width_before);
            if gpui_kit::GPUI_FAST {
                assert_eq!(
                    h.view.read(cx).render_count_for_test(),
                    parent_before,
                    "parent LibraryPluginView must have 0 renders across 60 resize drag steps (auto_size={auto_size})"
                );
            }
            assert_eq!(
                table.read(cx).resolved_width_recomputes_for_test(),
                recomputes_before,
                "column resize drag must not trigger full table width recompute"
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: point(handle.x + px(60.), handle.y),
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn row_context_menu_aggregates_plugin_items_and_dispatches_commands(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "Context Track", "Artist", "Album", 180_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();

    *h.host.menu_items.borrow_mut() = vec![
        ResolvedTrackMenuItem {
            plugin_id: "properties",
            item_id: "edit",
            group: MenuGroup::Edit,
            icon: IconName::Pencil,
            label: "Properties".into(),
            enabled: true,
            action: ResolvedTrackMenuAction::Command("open"),
        },
        ResolvedTrackMenuItem {
            plugin_id: "transcode",
            item_id: "convert",
            group: MenuGroup::Process,
            icon: IconName::Zap,
            label: "Convert Audio".into(),
            enabled: true,
            action: ResolvedTrackMenuAction::Submenu(vec![SubmenuItem {
                id: "opus-160".into(),
                label: "Opus 160 kbps".into(),
                command: "enqueue-preset",
                arg: Some("opus-160".into()),
            }]),
        },
    ];

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).tracks().is_empty()
    });
    render(cx, h.window);

    let row_t1 = ElementId::Name(format!("track-row-{t1}").into());
    cx.update_window(h.window, |_, window, cx| {
        let pos = window.find(row_t1.clone()).bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: pos,
                button: MouseButton::Right,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(window.try_find("library-row-context-menu").is_some());
        window.click("ctx-plugin-properties-edit", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let cmds = h.host.recorded.borrow().plugin_commands.clone();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].0, "properties");
    assert_eq!(cmds[0].1, "open");
    assert_eq!(cmds[0].2.track_ids, vec![t1]);
    assert_eq!(cmds[0].2.worklist_id, Some(w1));

    cx.update_window(h.window, |_, window, cx| {
        let pos = window.find(row_t1.clone()).bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: pos,
                button: MouseButton::Right,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        let convert_pos = window
            .within("library-row-menu-surface")
            .find_by_label("Convert Audio")
            .bounds()
            .center();
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: convert_pos,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        window.click("ctx-plugin-sub-transcode-opus-160", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let cmds = h.host.recorded.borrow().plugin_commands.clone();
    assert_eq!(cmds.len(), 2);
    assert_eq!(cmds[1].0, "transcode");
    assert_eq!(cmds[1].1, "enqueue-preset");
    assert_eq!(cmds[1].2.arg, Some("opus-160".into()));

    // Hovering a submenu opens it, and hovering any non-submenu sibling row immediately closes it.
    cx.update_window(h.window, |_, window, cx| {
        let pos = window.find(row_t1.clone()).bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: pos,
                button: MouseButton::Right,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);

        let submenu_trigger = window
            .within("library-row-menu-surface")
            .find_by_label("Convert Audio")
            .bounds()
            .center();
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: submenu_trigger,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.find("ctx-plugin-sub-transcode-opus-160").visible(),
            "hovering submenu trigger should open submenu"
        );

        let play_row = window.find("ctx-row-play").bounds().center();
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: play_row,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window
                .try_find("ctx-plugin-sub-transcode-opus-160")
                .is_none(),
            "hovering a sibling row must close the open submenu immediately"
        );
    })
    .unwrap();
}

#[test]
fn localized_tsv_copy_matches_rv_core_with_locale_cells() {
    let dir = TempDir::new().unwrap();
    let cfg = AppServiceConfig::in_memory_for_testing(dir.path());
    let app = AppService::open(cfg).unwrap();
    let id = seed_track(&app, "Track One", "Artist One", "Album One", 125_000);
    let page = app
        .query_tracks(&LibraryQuery {
            sort: Some(SortSpec {
                field: SortField::Title,
                dir: SortDir::Asc,
            }),
            ..Default::default()
        })
        .unwrap();
    let row: TrackRow = page.rows.into_iter().find(|r| r.id == id).unwrap();

    let cols = vec![ColumnId::Title, ColumnId::Artist, ColumnId::Duration];
    for locale in [Locale::EnUs, Locale::ZhHans] {
        let tsv = format_tracks_tsv_localized(locale, std::slice::from_ref(&row), &cols);
        let expected_core =
            format_tracks_tsv_with(std::slice::from_ref(&row), &cols, |_, c| match c {
                ColumnId::Title => "Track One".to_owned(),
                ColumnId::Artist => "Artist One".to_owned(),
                ColumnId::Duration => "2:05".to_owned(),
                _ => String::new(),
            });
        assert_eq!(tsv, expected_core);
    }
}

#[test]
fn all_i18n_key_literals_exist_in_en_us_catalog() {
    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
                && path.file_name().and_then(|n| n.to_str()) != Some("tests.rs")
            {
                out.push(path);
            }
        }
    }

    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty());

    let mut missing = Vec::new();
    for path in files {
        let content = std::fs::read_to_string(&path).unwrap();
        let bytes = content.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'"' {
                    if bytes[end] == b'\\' {
                        end += 2;
                    } else {
                        end += 1;
                    }
                }
                if end < bytes.len() {
                    let lit = &content[start..end];
                    if (lit.starts_with("library.") || lit.starts_with("shell."))
                        && !lit.ends_with('.')
                        && !lit.contains(':')
                        && !matches!(lit, "library.name" | "library.open")
                        && rv_i18n::lookup_raw(Locale::EnUs, lit).is_none()
                    {
                        missing.push(format!("{}: {lit}", path.display()));
                    }
                }
                i = end + 1;
            } else {
                i += 1;
            }
        }
    }
    assert!(
        missing.is_empty(),
        "missing EnUs catalog keys in library plugin:\n{}",
        missing.join("\n")
    );
}

#[gpui_kit::test]
fn intra_table_row_drag_and_drop_reorders_worklist(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "Drag One", "Artist", "Album", 180_000);
    let t2 = seed_track(&h.app, "Drag Two", "Artist", "Album", 185_000);
    let t3 = seed_track(&h.app, "Drag Three", "Artist", "Album", 190_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1, t2, t3],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t1, t2, t3]
    });
    render(cx, h.window);

    cx.update_window(h.window, |_, window, cx| {
        let origin = window
            .find(ElementId::Name(format!("track-row-{t1}").into()))
            .bounds()
            .center();
        let target_bounds = window
            .find(ElementId::Name(format!("track-row-{t3}").into()))
            .bounds();
        let drop_pos = point(origin.x, target_bounds.bottom() - px(2.));
        window.pointer_down(origin, MouseButton::Left, cx);
        window.pointer_move(
            point(origin.x + px(12.), origin.y),
            Some(MouseButton::Left),
            cx,
        );
        window.pointer_move(drop_pos, Some(MouseButton::Left), cx);
        window.render_frame(cx);
        window.pointer_up(drop_pos, MouseButton::Left, cx);
        window.render_frame(cx);
    })
    .unwrap();

    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t2, t3, t1]
    });
    assert!(cx.read(|cx| state.read(cx).can_undo_playlist()));

    cx.update(|cx| {
        state.update(cx, |s, cx| s.undo_playlist(cx));
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t1, t2, t3]
    });
}

#[gpui_kit::test]
fn undo_and_redo_playlist_preserve_hidden_tracks_and_error_recovery(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "A1", "Alpha", "Album", 180_000);
    let t2 = seed_track(&h.app, "Hidden B", "HiddenArtist", "Album", 180_000);
    let t3 = seed_track(&h.app, "A3", "Alpha", "Album", 180_000);
    let t4 = seed_track(&h.app, "A4", "Alpha", "Album", 180_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1, t2, t3, t4],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    *h.host.search_query.borrow_mut() = Some("Alpha".into());
    cx.update(|cx| {
        h.host.emit(HostEvent::SearchQueryChanged, cx);
        state.update(cx, |s, cx| s.refresh_worklists(cx));
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t1, t3, t4]
    });

    // Reorder while filtered so t2 stays hidden in slot 1.
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.reorder_tracks_in_active_worklist(vec![t4, t1, t3], cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t4, t1, t3]
    });

    // Clear filter and verify hidden track t2 kept its slot cleanly.
    *h.host.search_query.borrow_mut() = None;
    cx.update(|cx| h.host.emit(HostEvent::SearchQueryChanged, cx));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t4, t2, t1, t3]
    });

    // Undo and Redo must restore full worklist order without dropping t2.
    cx.update(|cx| state.update(cx, |s, cx| s.undo_playlist(cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t1, t2, t3, t4]
    });
    assert!(cx.read(|cx| state.read(cx).can_redo_playlist()));

    cx.update(|cx| state.update(cx, |s, cx| s.redo_playlist(cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t4, t2, t1, t3]
    });

    // Error recovery: create second worklist, reorder it, delete it behind state's back, then undo.
    let w2 = h
        .app
        .create_worklist(&CreateWorklistParams {
            name: "Ephemeral".to_owned(),
            insert_at: None,
        })
        .unwrap()
        .id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w2,
            track_ids: vec![t1, t2],
        })
        .unwrap();
    cx.update(|cx| state.update(cx, |s, cx| s.refresh_worklists(cx)));
    wait_until(cx, |cx| state.read(cx).is_valid_worklist_id(w2));
    cx.update(|cx| state.update(cx, |s, cx| s.select_worklist(w2, cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t1, t2]
    });
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.reorder_tracks_in_active_worklist(vec![t2, t1], cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && state.read(cx).track_row_ids() == [t2, t1]
    });
    let prev_toasts = h.host.recorded.borrow().toasts.len();
    h.app.repo().delete_worklist(w2).unwrap();
    cx.update(|cx| state.update(cx, |s, cx| s.undo_playlist(cx)));
    wait_until(cx, |_| h.host.recorded.borrow().toasts.len() > prev_toasts);
    assert!(
        cx.read(|cx| state.read(cx).can_undo_playlist()),
        "failed undo must push the snapshot back onto undo history"
    );
}

fn write_minimal_pcm_wav(path: &std::path::Path) {
    let mut bytes = Vec::with_capacity(44 + 800);
    let sample_rate: u32 = 8000;
    let data_len: u32 = 800;
    let riff_len: u32 = 36 + data_len;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_len.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(44 + data_len as usize, 0);
    std::fs::write(path, bytes).unwrap();
}

#[gpui_kit::test]
fn inline_year_validation_rejects_partial_date_and_writes_empty_summary(cx: &mut TestAppContext) {
    let h = boot(cx);
    let wav_path = h._dir.path().join("year_edit.wav");
    write_minimal_pcm_wav(&wav_path);
    let wav_str = wav_path.to_string_lossy().into_owned();
    let w1 = h.app.list_worklists().unwrap()[0].id;
    let report = {
        let app = h.app.clone();
        let paths = vec![wav_str.clone()];
        let rt = h.host.tokio.clone();
        rt.block_on(async move {
            app.add_paths(&rv_core::AddPathsParams {
                paths,
                worklist_id: w1,
                full: Some(true),
            })
            .await
        })
        .unwrap()
    };
    assert_eq!(report.added, 1);

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| state.update(cx, |s, cx| s.reload(cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).track_row_ids().is_empty()
    });
    let track_id = cx.read(|cx| state.read(cx).track_row_ids()[0]);

    // Partial date "2024-01" must be rejected by YEAR Structured validation.
    let toasts_before = h.host.recorded.borrow().toasts.len();
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.update_inline_tag(
                track_id,
                crate::state::InlineTagField::Year,
                "2024-01".to_owned(),
                cx,
            );
        });
    });
    let toasts = h.host.recorded.borrow().toasts.clone();
    assert!(toasts.len() > toasts_before);
    assert_eq!(toasts.last().unwrap().1, ToastTone::Err);
    assert!(h.host.recorded.borrow().toasts.len() > toasts_before);

    // Valid year "2022" writes under "DATE" with empty EditSource::UiSingle summary.
    cx.update(|cx| {
        state.update(cx, |s, cx| {
            s.update_inline_tag(
                track_id,
                crate::state::InlineTagField::Year,
                "2022".to_owned(),
                cx,
            );
        });
    });
    wait_until(cx, |cx| {
        h.host.last_edit_batch_id.borrow().is_some()
            && state
                .read(cx)
                .track_by_id(track_id)
                .is_some_and(|r| r.year == Some(2022))
    });
    let batch_id = h.host.last_edit_batch_id.borrow().unwrap();
    let batch = h
        .app
        .batch_diff(&rv_core::UndoBatchParams { batch_id })
        .unwrap();
    assert_eq!(batch.source, rv_core::EditSource::UiSingle);
    assert_eq!(batch.summary, "");
}

#[gpui_kit::test]
fn rtl_arabic_table_renders_right_to_left_without_duplicate_cover(cx: &mut TestAppContext) {
    let h = boot_with_size(cx, 1100.0, 640.0);
    *h.host.locale.borrow_mut() = Locale::Ar;
    let t1 = seed_track(&h.app, "Arabia Track", "Fairuz", "Album", 210_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| {
        gpui_kit::base::LayoutDirection::set_global(gpui_kit::base::LayoutDirection::Rtl, cx);
        state.update(cx, |s, cx| {
            s.refresh_worklists(cx);
            s.reload(cx);
        });
    });
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).tracks().is_empty()
    });
    render(cx, h.window);

    cx.update_window(h.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("col-header-leading-cover").is_none());
        let picker = window.find("column-picker-trigger").bounds();
        let cover = window.find("col-header-cover").bounds();
        let title = window.find("col-header-title").bounds();
        let artist = window.find("col-header-artist").bounds();
        let cell_title = window
            .find(ElementId::Name(format!("cell-title-{t1}").into()))
            .bounds();
        assert!(picker.left() >= cover.right() - px(1.0));
        assert!(cover.left() >= title.right() - px(1.0));
        assert!(title.left() >= artist.right() - px(1.0));
        assert!((cell_title.left() - title.left()).abs() < px(2.0));
    })
    .unwrap();
}

#[gpui_kit::test]
fn worklist_tabs_crud_delete_guard_and_actions_menu_keyboard_nav(cx: &mut TestAppContext) {
    let h = boot(cx);
    let t1 = seed_track(&h.app, "WL Track", "Artist", "Album", 180_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    cx.update(|cx| state.update(cx, |s, cx| s.reload(cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).tracks().is_empty()
    });
    render(cx, h.window);

    // Single worklist: tabs have no dropdown, count badge, or trailing `+` button;
    // right-click opens the actions menu where delete is disabled & warns lastListDisabled.
    cx.update_window(h.window, |_, window, cx| {
        assert!(
            window
                .try_find(ElementId::Name(format!("worklist-tab-actions-{w1}").into()))
                .is_none(),
            "worklist tabs must not render an inline dropdown trigger"
        );
        assert!(
            window.try_find("worklist-create").is_none(),
            "worklist tabs bar must not render a trailing + button"
        );
        let tab_bounds = window
            .find(ElementId::Name(format!("worklist-tab-{w1}").into()))
            .bounds();
        let tab_texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|run| tab_bounds.contains(&run.bounds().center()))
            .map(|run| run.text().to_owned())
            .collect();
        assert!(
            !tab_texts.iter().any(|t| t == "1"),
            "worklist tab must not render its track count, painted: {tab_texts:?}"
        );
        window.right_click(ElementId::Name(format!("worklist-tab-{w1}").into()), cx);
        window.render_frame(cx);
        assert_eq!(window.find("menu-worklist-delete").disabled(), Some(true));
        window.press("down", cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .within("worklist-actions-surface")
                .find("popup-menu")
                .focused(),
            Some(true)
        );
        // Click Insert Right to create a second worklist cleanly off-thread.
        window.click("menu-worklist-insert-right", cx);
        window.render_frame(cx);
    })
    .unwrap();

    wait_until(cx, |cx| state.read(cx).worklists().len() == 2);
    let w2 = cx.read(|cx| state.read(cx).active_worklist_id().unwrap());
    assert_ne!(w1, w2);

    // Clear confirmation dialog works on non-default worklist w1 too.
    cx.update(|cx| state.update(cx, |s, cx| s.request_clear_worklist(w1, cx)));
    render(cx, h.window);
    cx.update_window(h.window, |_, window, cx| {
        assert!(window.try_find("worklist-clear-confirm-dialog").is_some());
        window.click("worklist-clear-confirm", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, |_| {
        h.app
            .list_worklists()
            .unwrap()
            .iter()
            .find(|w| w.id == w1)
            .is_some_and(|w| w.track_count == 0)
    });

    // Right-clicking the blank area of the tab strip still offers "New list" cleanly.
    render(cx, h.window);
    cx.update_window(h.window, |_, window, cx| {
        let bar = window.find("worklist-tabs-bar").bounds();
        let tab2 = window
            .find(ElementId::Name(format!("worklist-tab-{w2}").into()))
            .bounds();
        let blank_pos = point((tab2.right() + bar.right()) * 0.5, bar.center().y);
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Right,
                position: blank_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Right,
                position: blank_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        window.render_frame(cx);
        window
            .within("worklist-actions-surface")
            .click("menu-worklist-new", cx);
        window.render_frame(cx);
    })
    .unwrap();
    wait_until(cx, |cx| state.read(cx).worklists().len() == 3);
}

#[gpui_kit::test]
fn plugin_settings_changed_invalidates_widths_and_protects_last_column(cx: &mut TestAppContext) {
    let h = boot_with_size(cx, 1100.0, 640.0);
    let t1 = seed_track(&h.app, "Width Track", "Artist", "Album", 180_000);
    let w1 = h.app.list_worklists().unwrap()[0].id;
    h.app
        .add_tracks(&WorklistTracksParams {
            worklist_id: w1,
            track_ids: vec![t1],
        })
        .unwrap();

    let state = cx.read(|cx| h.view.read(cx).state().clone());
    let table = cx.read(|cx| h.view.read(cx).table_view().clone());
    cx.update(|cx| state.update(cx, |s, cx| s.reload(cx)));
    wait_until(cx, |cx| {
        !state.read(cx).tracks_loading() && !state.read(cx).tracks().is_empty()
    });
    render(cx, h.window);

    // External settings update changes Artist column width + restricts columns to [Artist] only.
    let mut next_lib = cx.read(|cx| state.read(cx).settings().library.clone());
    next_lib.auto_size_columns = false;
    next_lib.columns = vec![ColumnId::Artist];
    next_lib.column_widths.insert("artist".to_owned(), 333);
    h.app
        .set_settings(rv_core::SettingsPatch {
            library: Some(Some(next_lib)),
            ..Default::default()
        })
        .unwrap();
    cx.update(|cx| {
        h.host
            .emit(HostEvent::PluginSettingsChanged { plugin: "library" }, cx);
    });
    wait_until(cx, |cx| {
        state.read(cx).library_columns() == [ColumnId::Artist]
            && !state.read(cx).auto_size_columns()
    });
    render(cx, h.window);

    let widths = cx.read(|cx| table.read(cx).header_widths_for_test().to_vec());
    assert_eq!(widths, vec![(ColumnId::Artist, 333.0)]);

    // Header menu must dynamically protect Artist as the last visible column (not Title!).
    cx.update_window(h.window, |_, window, cx| {
        let pos = window.find("column-picker-trigger").bounds().center();
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: pos,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(window.find("col-menu-toggle-artist").disabled(), Some(true));
        assert_ne!(window.find("col-menu-toggle-title").disabled(), Some(true));
    })
    .unwrap();
}
