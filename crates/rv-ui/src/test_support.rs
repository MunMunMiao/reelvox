//! Headless workbench fixtures shared by unit tests and plugin integration tests.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyView, AnyWindowHandle, App, AppContext, Background, Bounds, Entity, Global, ParentElement,
    Pixels, Point, SharedString, Size, Styled, TestAppContext, Window, WindowBounds, WindowOptions,
    px, size,
};
use rv_app::{AppService, AppServiceConfig};
use rv_core::{AddPathsParams, CreateWorklistParams, SettingsPatch, WorkspaceState};
use rv_db::NewTrack;
use rv_plugin_api::{Invocation, PluginHost};
use rv_ui_kit::theme;

pub use crate::canvas::TabDiscardPolicy;
use crate::plugins::PluginRegistry;
use crate::{AppRootView, WorkbenchState, actions};

/// Ceiling for UI waits that depend on work outside the virtual scheduler.
pub const UI_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub struct Boot {
    pub window: AnyWindowHandle,
    pub view: Entity<AppRootView>,
    pub state: Entity<WorkbenchState>,
}

#[derive(Debug, Clone, Copy)]
pub struct BootOptions {
    pub size: Size<Pixels>,
    pub start_bridges: bool,
}

const DEFAULT_SIZE: Size<Pixels> = Size {
    width: px(1280.),
    height: px(820.),
};

#[cfg(test)]
impl BootOptions {
    pub(crate) const NO_BRIDGES: Self = Self {
        size: DEFAULT_SIZE,
        start_bridges: false,
    };
}

impl Default for BootOptions {
    fn default() -> Self {
        Self {
            size: DEFAULT_SIZE,
            start_bridges: true,
        }
    }
}

pub fn boot(cx: &mut TestAppContext) -> Boot {
    boot_with(cx, BootOptions::default())
}

/// Initialize a first-run workbench with no persisted workspace (`has_persisted_workspace == false`)
/// so the window boots directly into [`crate::state::ShellRoute::Welcome`].
pub fn boot_first_run(cx: &mut TestAppContext) -> Boot {
    let state = boot_first_run_state(cx, true, |_| {});
    cx.update(|cx| {
        crate::app::close_auxiliary_windows(cx);
        actions::install_workbench(&state, cx);
        actions::register_app_actions(cx);
        actions::bind_global_keys(cx);
    });
    let (window, view) =
        rv_ui_kit::test_support::open_test_window(cx, Some(DEFAULT_SIZE), |window, cx| {
            cx.new(|cx| AppRootView::new(state.clone(), window, cx))
        });
    Boot {
        window,
        view,
        state,
    }
}

pub fn boot_with(cx: &mut TestAppContext, options: BootOptions) -> Boot {
    let state = boot_state(cx, options.start_bridges, |_| {});
    cx.update(|cx| {
        crate::app::close_auxiliary_windows(cx);
        actions::install_workbench(&state, cx);
        actions::register_app_actions(cx);
        actions::bind_global_keys(cx);
    });
    let (window, view) =
        rv_ui_kit::test_support::open_test_window(cx, Some(options.size), |window, cx| {
            cx.new(|cx| AppRootView::new(state.clone(), window, cx))
        });
    Boot {
        window,
        view,
        state,
    }
}

/// Initialize an unseeded first-run [`WorkbenchState`] without writing `settings.workspace`.
pub fn boot_first_run_state(
    cx: &mut TestAppContext,
    start_bridges: bool,
    configure: impl FnOnce(&mut AppServiceConfig),
) -> Entity<WorkbenchState> {
    let (dir, runtime) = test_runtime(cx);
    let mut config = AppServiceConfig::in_memory_for_testing(&dir);
    configure(&mut config);
    let app = Arc::new(AppService::open(config).expect("app service"));
    cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        crate::init_devtools(cx);
        let state = cx.new(|cx| WorkbenchState::new_with_library_loading(app, runtime, true, cx));
        state.update(cx, |state, cx| {
            if start_bridges {
                state.start_bridges(cx);
            }
            theme::apply_theme_to_gpui(
                state.color_theme(),
                state.settings().theme,
                state.locale(),
                false,
                state.ui_font_size(),
                cx,
            );
        });
        state
    })
}

/// Initialize a workbench and its in-memory services without opening a window, pre-seeding
/// a persisted default workspace when none was configured so tests start in Workbench mode.
pub fn boot_state(
    cx: &mut TestAppContext,
    start_bridges: bool,
    configure: impl FnOnce(&mut AppServiceConfig),
) -> Entity<WorkbenchState> {
    let (dir, runtime) = test_runtime(cx);
    let mut config = AppServiceConfig::in_memory_for_testing(&dir);
    configure(&mut config);
    let app = Arc::new(AppService::open(config).expect("app service"));
    if app.initial_settings().is_ok_and(|(_, has_ws)| !has_ws) {
        app.set_settings(SettingsPatch {
            workspace: Some(Some(WorkspaceState::default())),
            ..SettingsPatch::default()
        })
        .expect("seed default test workspace");
    }
    cx.update(|cx| {
        rv_components::init(cx);
        cx.set_reduce_motion(true);
        crate::init_devtools(cx);
        let state = cx.new(|cx| WorkbenchState::new_with_library_loading(app, runtime, true, cx));
        state.update(cx, |state, cx| {
            if start_bridges {
                state.start_bridges(cx);
            }
            theme::apply_theme_to_gpui(
                state.color_theme(),
                state.settings().theme,
                state.locale(),
                false,
                state.ui_font_size(),
                cx,
            );
        });
        state
    })
}

pub fn window_options(size: Size<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: Point::default(),
            size,
        })),
        ..WindowOptions::default()
    }
}

/// Create a registered pane directly for an isolated playground scene.
pub fn create_plugin_pane(
    state: &Entity<WorkbenchState>,
    tab_id: String,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let state = state.read(cx);
    let tab = state
        .find_tab_record(&tab_id)
        .expect("tab in workspace or tool window");
    let entry = PluginRegistry::global(cx)
        .entry(&tab.plugin)
        .expect("registered plugin entry")
        .clone();
    let id = SharedString::from(tab_id);
    let host = state.plugin_host(Some(id.clone()));
    entry.create_view(id, host, window, cx)
}

pub fn emit_host_event(
    state: &Entity<WorkbenchState>,
    event: rv_plugin_api::HostEvent,
    cx: &mut App,
) {
    let bus = state.read(cx).plugin_host(None).services().events(cx);
    bus.update(cx, |_, cx| cx.emit(event));
}

pub fn plugin_host(state: &WorkbenchState, tab_id: Option<SharedString>) -> PluginHost {
    state.plugin_host(tab_id)
}

struct TokioWake(Rc<Receiver<()>>);

impl Global for TokioWake {}

pub fn test_runtime(cx: &mut TestAppContext) -> (PathBuf, tokio::runtime::Handle) {
    cx.background_executor.allow_parking();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().to_owned();
    let (wake, parked) = sync_channel(1);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .on_thread_park(move || {
            let _ = wake.try_send(());
        })
        .enable_all()
        .build()
        .expect("tokio");
    let handle = runtime.handle().clone();
    cx.update(|cx| cx.set_global(TokioWake(Rc::new(parked))));
    cx.on_quit(move || {
        drop(runtime);
        drop(dir);
    });
    (path, handle)
}

#[track_caller]
pub fn until(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
    // A parked Tokio worker wakes the wait at once. Work that finishes on any other thread (the
    // blocking pool, an OS thread) sends no wake, so one sleep never outlasts this slice: a missed
    // wake costs 10 ms instead of the whole ceiling.
    const SLICE: Duration = Duration::from_millis(10);
    let parked = cx.read(|cx| cx.global::<TokioWake>().0.clone());
    // Same ceiling as the rest of the UI tests: a wait returns the moment it is ready, so the
    // ceiling only matters when something is stuck.
    let deadline = Instant::now() + UI_WAIT;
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

pub fn sample_track(index: i64, title: &str) -> NewTrack {
    NewTrack {
        path: std::env::temp_dir()
            .join("rv-ui-test")
            .join(format!("{title}.flac"))
            .to_string_lossy()
            .into_owned(),
        track_key: format!("track-{index}"),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 128,
        mtime: 1,
        container: "flac".into(),
        codec: "flac".into(),
        duration_ms: 180_000,
        bitrate: Some(900_000),
        sample_rate: Some(96_000),
        channels: Some(2),
        bit_depth: Some(24),
        title: Some(title.into()),
        artist: Some("Artist".into()),
        album: Some("Album".into()),
        album_artist: Some("Artist".into()),
        genre: Some("Jazz".into()),
        year: Some(2020),
        track_no: Some(index),
        track_total: Some(3),
        disc_no: Some(1),
        disc_total: Some(1),
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: Default::default(),
        writable: true,
        scan_error: None,
    }
}

pub fn seed_tracks(state: &Entity<WorkbenchState>, cx: &mut TestAppContext) -> Vec<i64> {
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let tracks = [
                sample_track(1, "Alpha"),
                sample_track(2, "Bravo"),
                sample_track(3, "Charlie"),
            ];
            let report = state.app().repo().upsert_tracks(&tracks).expect("upsert");
            let ids = tracks
                .iter()
                .filter_map(|track| report.track_ids_by_key.get(&track.track_key).copied())
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().expect("worklist");
            assert!(state.add_tracks_to_worklist_now(worklist, ids.clone(), cx));
            // Unit tests reload and advance the track revision during the worklist event by
            // default. Integration tests supersede the queued reload to have rows immediately.
            #[cfg(not(test))]
            state.reload_tracks_sync(cx);
            ids
        })
    })
}

pub fn seed_one_track(
    state: &mut WorkbenchState,
    cx: &mut gpui_kit::Context<WorkbenchState>,
    track: NewTrack,
) -> i64 {
    let key = track.track_key.clone();
    let report = state
        .app()
        .repo()
        .upsert_tracks(&[track])
        .expect("seed track");
    let id = report.track_ids_by_key[&key];
    assert!(state.add_tracks_to_worklist_now(
        state.active_worklist_id().expect("worklist"),
        vec![id],
        cx
    ));
    // As in seed_tracks, only the integration build needs to supersede the queued reload.
    #[cfg(not(test))]
    state.reload_tracks_sync(cx);
    id
}

pub fn require_media_tool<E: std::fmt::Display>(
    name: &str,
    resolve: impl FnOnce() -> Result<PathBuf, E>,
) -> PathBuf {
    match resolve() {
        Ok(path) if path.is_file() => path,
        result => {
            let which = std::process::Command::new("which")
                .arg(name)
                .output()
                .expect("run which");
            assert!(
                which.status.success(),
                "{name} missing from bundle, environment, and PATH: {}",
                match result {
                    Ok(path) => path.display().to_string(),
                    Err(error) => error.to_string(),
                }
            );
            let path = PathBuf::from(
                String::from_utf8(which.stdout)
                    .expect("UTF-8 tool path")
                    .trim(),
            );
            assert!(path.is_file(), "{name} resolved to {}", path.display());
            path
        }
    }
}

pub fn run_tool_command(
    state: &mut WorkbenchState,
    plugin: &'static str,
    command: &'static str,
    track_ids: Vec<i64>,
    cx: &mut gpui_kit::Context<WorkbenchState>,
) {
    let invocation = Invocation {
        track_ids,
        worklist_id: state.active_worklist_id(),
        arg: None,
    };
    state.run_plugin_command(plugin, command, invocation, None, cx);
}

pub fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render");
}

// Complete the app update before forcing a frame, so InputEvent subscribers see the edit.
pub fn edit_text(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, text: &str) {
    for character in text.chars() {
        cx.update_window(window, |_, window, cx| {
            let mut key =
                gpui_kit::Keystroke::parse_with_os(&character.to_string(), cx.platform_info().os)
                    .expect("keystroke");
            key.key_char = Some(character.to_string());
            window.dispatch_keystroke(key, cx);
        })
        .expect("window accepts input");
        render(cx, window);
    }
}

#[track_caller]
pub fn wait_for_element(cx: &mut TestAppContext, window: AnyWindowHandle, id: String) {
    let id = SharedString::from(id);
    until(cx, |cx| {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id.clone()).is_some()
        })
        .expect("mounted pane window")
    });
}

pub fn has_fill(window: &Window, id: String, color: impl Into<Background>) -> bool {
    let bounds = window
        .find(SharedString::from(id))
        .bounds()
        .scale(window.scale_factor());
    let color = color.into();
    // Custom button fills round-trip through Oklab; compare their sRGB channels within rounding.
    let matches = |quad: &gpui_kit::Quad| {
        quad.bounds == bounds
            && (quad.background == color
                || quad
                    .background
                    .as_solid()
                    .zip(color.as_solid())
                    .is_some_and(|(actual, expected)| {
                        let actual = gpui_kit::Rgba::from(actual);
                        let expected = gpui_kit::Rgba::from(expected);
                        [
                            actual.r - expected.r,
                            actual.g - expected.g,
                            actual.b - expected.b,
                            actual.a - expected.a,
                        ]
                        .into_iter()
                        .all(|difference| difference.abs() < 0.0001)
                    }))
    };
    #[cfg(feature = "gpui-fast")]
    {
        fn in_scene(scene: &gpui_kit::Scene, matches: &impl Fn(&gpui_kit::Quad) -> bool) -> bool {
            scene.quads.iter().any(matches)
                || scene.layers.frames.iter().any(|frame| {
                    frame
                        .content
                        .scene()
                        .is_some_and(|child| in_scene(child, matches))
                })
        }
        in_scene(window.painted_scene(), &matches)
    }
    #[cfg(not(feature = "gpui-fast"))]
    {
        window.painted_quads().iter().any(matches)
    }
}

pub fn create_worklist(cx: &mut TestAppContext, state: &Entity<WorkbenchState>, name: &str) -> i64 {
    cx.update(|cx| {
        let worklist = state
            .read(cx)
            .app()
            .create_worklist(&CreateWorklistParams {
                name: name.to_owned(),
                insert_at: None,
                watched_root_path: None,
                column_preset_id: None,
            })
            .expect("worklist");
        state.update(cx, |state, cx| state.reload_library(cx));
        worklist.id
    })
}

pub fn import(cx: &mut TestAppContext, state: &Entity<WorkbenchState>, paths: Vec<String>) {
    let (app, handle, worklist) = cx.update(|cx| {
        let snapshot = state.read(cx);
        (
            snapshot.app().clone(),
            snapshot.tokio_handle().clone(),
            snapshot.active_worklist_id().expect("worklist"),
        )
    });
    handle
        .block_on(app.add_paths(&AddPathsParams {
            worklist_id: worklist,
            paths,
            full: Some(false),
        }))
        .expect("import");
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.reload_library(cx);
            #[cfg(not(test))]
            state.reload_tracks_sync(cx);
        });
    });
}

pub fn write_wav(path: &std::path::Path) {
    let frames = 1_600;
    let sample_rate = 8_000_u32;
    let mut data = vec![0_u8; frames * 4];
    for frame in 0..frames {
        let sample =
            ((frame as f64 / f64::from(sample_rate)) * 440.0 * std::f64::consts::TAU).sin();
        let value = (sample * 8_000.0) as i16;
        let bytes = value.to_le_bytes();
        let offset = frame * 4;
        data[offset..offset + 2].copy_from_slice(&bytes);
        data[offset + 2..offset + 4].copy_from_slice(&bytes);
    }
    let data_len = data.len() as u32;
    let mut body = Vec::new();
    body.extend_from_slice(b"RIFF");
    body.extend_from_slice(&(36 + data_len).to_le_bytes());
    body.extend_from_slice(b"WAVE");
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&1_u16.to_le_bytes());
    body.extend_from_slice(&2_u16.to_le_bytes());
    body.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * 4;
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&4_u16.to_le_bytes());
    body.extend_from_slice(&16_u16.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(&data);
    std::fs::write(path, body).expect("wav");
}

pub fn track_ids(cx: &mut TestAppContext, state: &Entity<WorkbenchState>) -> Vec<i64> {
    cx.update(|cx| {
        state
            .read(cx)
            .tracks_page()
            .rows
            .iter()
            .map(|row| row.id)
            .collect()
    })
}

struct TestPaneHost {
    state: Entity<WorkbenchState>,
    tab_id: String,
}

impl gpui_kit::Render for TestPaneHost {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let record = self.state.read(cx).find_tab_record(&self.tab_id);
        let body =
            record.and_then(|tab| WorkbenchState::ensure_tab_view(&self.state, &tab, window, cx));
        gpui_kit::div().size_full().children(body)
    }
}

pub fn open_pane<T: 'static + gpui_kit::Render>(
    cx: &mut TestAppContext,
    state: &Entity<WorkbenchState>,
    tab_id: &str,
) -> (gpui_kit::AnyWindowHandle, Entity<T>) {
    let pane_size = size(px(1280.), px(1400.));
    let window = if let Some(window_id) =
        cx.read(|cx| state.read(cx).tool_window_id_for_tab(tab_id))
    {
        crate::app::open_tool_window_sync_for_test(cx, state.clone(), window_id, pane_size)
            .expect("tool window")
    } else {
        cx.update(|cx| state.update(cx, |state, cx| state.activate_canvas_tab(tab_id, cx)));
        let tab_owned = tab_id.to_owned();
        let state_for_window = state.clone();
        let (window, _) =
            rv_ui_kit::test_support::open_test_window(cx, Some(pane_size), move |window, cx| {
                let id = window.window_handle().window_id();
                state_for_window.update(cx, |state, _| {
                    state.pin_test_tab_window(tab_owned.clone(), id)
                });
                let weak = state_for_window.downgrade();
                cx.on_window_closed(move |cx, closed| {
                    if closed == id {
                        let _ = weak.update(cx, |state, _| state.purge_window_views(closed));
                    }
                })
                .detach();
                cx.new(|_| TestPaneHost {
                    state: state_for_window,
                    tab_id: tab_owned,
                })
            });
        window
    };
    cx.simulate_window_resize(window, pane_size);
    render(cx, window);
    let pane = cx
        .update_window(window, |_, window, cx| {
            let record = state.read(cx).find_tab_record(tab_id).expect("tab record");
            WorkbenchState::ensure_tab_view(state, &record, window, cx)
                .expect("pane host mounted the active tab")
                .downcast::<T>()
                .expect("requested plugin view")
        })
        .expect("pane window");
    (window, pane)
}

pub fn painted_under(window: &gpui_kit::Window, id: &str) -> String {
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .filter(|text| {
            text.path()
                .iter()
                .any(|element| format!("{element:?}").contains(id))
        })
        .map(|text| text.text().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn assert_mirrored_order(window: &Window, rtl: bool, ids: &[String]) {
    for pair in ids.windows(2) {
        let a = window.find(pair[0].clone()).bounds();
        let b = window.find(pair[1].clone()).bounds();
        assert!((a.top() - b.top()).abs() <= px(1.), "{pair:?}: {a:?} {b:?}");
        assert!(
            if rtl {
                b.right() <= a.left()
            } else {
                a.right() <= b.left()
            },
            "rtl={rtl} {pair:?}: {a:?} {b:?}"
        );
    }
}

#[derive(Debug)]
pub struct CompletionGate {
    ready: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
    finished: oneshot::Sender<()>,
}

#[derive(Debug)]
pub struct HeldCompletion {
    ready: oneshot::Receiver<()>,
    resume: oneshot::Sender<()>,
    finished: oneshot::Receiver<()>,
}

impl CompletionGate {
    pub fn new() -> (Self, HeldCompletion) {
        let (ready, ready_rx) = oneshot::channel();
        let (resume_tx, resume) = oneshot::channel();
        let (finished, finished_rx) = oneshot::channel();
        (
            Self {
                ready,
                resume,
                finished,
            },
            HeldCompletion {
                ready: ready_rx,
                resume: resume_tx,
                finished: finished_rx,
            },
        )
    }

    pub(crate) async fn wait(gate: Option<Self>) -> Option<oneshot::Sender<()>> {
        let gate = gate?;
        let _ = gate.ready.send(());
        let _ = gate.resume.await;
        Some(gate.finished)
    }
}

impl HeldCompletion {
    pub fn reached(&mut self) -> bool {
        self.ready.try_recv().expect("live query gate").is_some()
    }

    pub fn assert_ready(&mut self, cx: &TestAppContext) {
        cx.run_until_parked();
        assert_eq!(
            self.ready.try_recv().expect("live query gate"),
            Some(()),
            "query didn't reach gate"
        );
    }

    pub fn release(self, cx: &TestAppContext) {
        let Self {
            resume,
            mut finished,
            ..
        } = self;
        resume.send(()).expect("query is waiting at its gate");
        cx.run_until_parked();
        assert_eq!(
            finished.try_recv().expect("live completion gate"),
            Some(()),
            "completion didn't reach GPUI"
        );
    }
}
