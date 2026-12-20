//! Auxiliary tool-window and native image-viewer window lifecycle.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::AppRootView;
use crate::actions;
use crate::dialogs::ImageViewerWindow;
use crate::state::{Modal, WorkbenchState};
use crate::tool_window::ToolWindowView;
use futures::channel::oneshot;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, DisplayId, Entity, Global, Pixels, Point, Render, Task,
    WeakFocusHandle, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowKind, WindowOptions, point, px, size,
};
use rv_core::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, WindowBounds as StoredBounds};

/// Canonical desktop application ID (matches macOS bundle ID and Linux `.desktop` / hicolor icons).
const APP_ID: &str = "dev.reelvox.desktop";
/// Display bounds assumed when the platform reports no display (headless tests).
const FALLBACK_DISPLAY_SIZE: gpui_kit::Size<Pixels> = size(px(960.), px(720.));
/// macOS traffic-light inset inside the custom titlebar.
const TRAFFIC_LIGHT_POSITION: gpui_kit::Point<Pixels> = point(px(12.), px(12.));
/// macOS traffic-light inset inside the compact 28px integrated tool-window bar (`dsp.window`).
const COMPACT_TRAFFIC_LIGHT_POSITION: gpui_kit::Point<Pixels> = point(px(12.), px(8.));
/// First-launch main window size, and minimum allowed (`FixedScroll` floor).
const MAIN_WINDOW_DEFAULT_SIZE: gpui_kit::Size<Pixels> = size(px(1280.), px(820.));
const MAIN_WINDOW_MIN_SIZE: gpui_kit::Size<Pixels> =
    size(px(MIN_WINDOW_WIDTH as f32), px(MIN_WINDOW_HEIGHT as f32));
/// Smallest settings / image-viewer / tool window.
const AUXILIARY_WINDOW_MIN_SIZE: gpui_kit::Size<Pixels> = size(px(320.), px(280.));

/// Native tool windows and image-viewer windows opened by the shell.
#[derive(Default)]
pub(super) struct ShellWindows {
    pub(super) main: Option<AnyWindowHandle>,
    pending_main: Option<Task<()>>,
    tool_windows: HashMap<String, AnyWindowHandle>,
    tool_window_views: HashMap<String, Entity<ToolWindowView>>,
    pending_tool_windows: HashMap<String, Task<()>>,
    pending_tool_waiters: HashMap<String, Vec<oneshot::Sender<Option<AnyWindowHandle>>>>,
    image_viewer: Option<AnyWindowHandle>,
    pending_image_viewer: Option<Task<()>>,
    closing_viewer: bool,
    viewer_origin: Option<(AnyWindowHandle, Option<WeakFocusHandle>)>,
    viewer_shown: Option<u64>,
    viewer_geometry: Option<(Option<DisplayId>, Bounds<Pixels>)>,
    #[cfg(test)]
    fail_next_auxiliary_open: bool,
}

impl Global for ShellWindows {}

pub(super) fn shell_windows(cx: &mut App) -> &mut ShellWindows {
    if !cx.has_global::<ShellWindows>() {
        cx.set_global(ShellWindows::default());
    }
    cx.global_mut::<ShellWindows>()
}

/// Whether closing the main window also quits the application.
///
/// macOS keeps the application, menu bar, audio playback, and auxiliary windows alive
/// until `Cmd+Q`; Windows and Linux treat closing the main window as quitting the app.
pub const fn main_window_close_quits_app(platform: rv_core::SupportedPlatform) -> bool {
    !matches!(platform, rv_core::SupportedPlatform::Darwin)
}

pub(crate) fn request_main_window_close_for_platform(
    state: &Entity<WorkbenchState>,
    platform: rv_core::SupportedPlatform,
    cx: &mut App,
) -> bool {
    if !main_window_close_quits_app(platform) {
        return if state.read(cx).quit_confirmed() {
            true
        } else {
            state.update(cx, |state, cx| state.handle_close_window_keep_alive(cx))
        };
    }
    let allow = if state.read(cx).quit_confirmed() {
        true
    } else {
        state.update(cx, |state, cx| state.handle_close_window(cx))
    };
    if allow {
        close_auxiliary_windows(cx);
        if state.read(cx).auto_quit_on_confirm() {
            cx.quit();
        }
    }
    allow
}

/// Shared by native and client-caption close requests; `remove_window` bypasses the native guard.
pub(crate) fn request_main_window_close(state: &Entity<WorkbenchState>, cx: &mut App) -> bool {
    request_main_window_close_for_platform(state, rv_core::current_platform(), cx)
}

/// Mark an image-viewer close that is already in `on_window_should_close`.
pub fn note_image_viewer_user_close(cx: &mut App) {
    shell_windows(cx).closing_viewer = true;
}

#[cfg(test)]
pub(crate) fn fail_next_auxiliary_open_for_test(cx: &mut App) {
    shell_windows(cx).fail_next_auxiliary_open = true;
}

fn open_auxiliary_window<V: Render>(
    options: WindowOptions,
    transparent_root: bool,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<V>)>> {
    #[cfg(test)]
    if std::mem::take(&mut shell_windows(cx).fail_next_auxiliary_open) {
        return Task::ready(Err(std::io::Error::other(
            "test platform window open failed",
        )
        .into()));
    }
    if !transparent_root {
        return gpui_kit::open_window(options, cx, build);
    }
    // `gpui_kit::open_window` paints `cx.theme().tokens.background` via `WindowState::style`,
    // which seals off `WindowBackgroundAppearance::Blurred` on `image-viewer`.
    let built = Rc::new(RefCell::new(None));
    let window = cx.open_window(options, {
        let built = Rc::clone(&built);
        move |window, cx| {
            let view = build(window, cx);
            *built.borrow_mut() = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx)
                    .bg(gpui_kit::transparent_black())
                    .rounded_none()
            })
        }
    });
    cx.spawn(async move |_| {
        let window = window.await?;
        let view = built
            .borrow_mut()
            .take()
            .expect("open_auxiliary_window ran its build closure");
        Ok((window.into(), view))
    })
}

fn restore_image_viewer_origin(
    origin: Option<(AnyWindowHandle, Option<WeakFocusHandle>)>,
    cx: &mut App,
) {
    if actions::installed_workbench(cx).is_some_and(|state| state.read(cx).image_viewer().open) {
        return;
    }
    if let Some((origin, focus)) = origin
        && origin
            .update(cx, |_, window, cx| {
                window.activate_window();
                if let Some(focus) = focus.and_then(|focus| focus.upgrade()) {
                    focus.focus(window, cx);
                }
            })
            .is_ok()
    {
        return;
    }
    focus_existing_main_window(cx);
}

pub(crate) fn is_image_viewer_window(window: AnyWindowHandle, cx: &mut App) -> bool {
    cx.try_global::<ShellWindows>()
        .is_some_and(|windows| windows.image_viewer == Some(window))
}

/// Whether a tool window id still has a live GPUI handle.
pub fn tool_window_tracked(window_id: &str, cx: &mut App) -> bool {
    cx.try_global::<ShellWindows>()
        .is_some_and(|windows| windows.tool_windows.contains_key(window_id))
}

/// Whether the native image viewer window is open.
pub fn image_viewer_window_tracked(cx: &mut App) -> bool {
    cx.try_global::<ShellWindows>()
        .is_some_and(|windows| windows.image_viewer.is_some())
}

#[cfg(test)]
pub(crate) fn viewer_display_for_test(cx: &mut App) -> Option<DisplayId> {
    cx.try_global::<ShellWindows>()
        .and_then(|windows| windows.viewer_geometry)
        .and_then(|(display, _)| display)
}

/// Whether the active GPUI window is the native image viewer.
pub fn active_image_viewer(cx: &mut App) -> bool {
    let Some(active) = cx.active_window() else {
        return false;
    };
    cx.try_global::<ShellWindows>()
        .is_some_and(|windows| windows.image_viewer == Some(active))
}

/// Whether `handle` is the tracked GPUI window for tool window `window_id`.
pub(crate) fn is_tool_window_handle(window_id: &str, handle: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<ShellWindows>()
        .and_then(|windows| windows.tool_windows.get(window_id).copied())
        == Some(handle)
}

/// The tool window id whose GPUI window is active, when one is.
pub fn active_tool_window_id(cx: &mut App) -> Option<String> {
    let active = cx.active_window()?;
    cx.try_global::<ShellWindows>().and_then(|windows| {
        windows
            .tool_windows
            .iter()
            .find(|(_, handle)| **handle == active)
            .map(|(id, _)| id.clone())
    })
}

pub(crate) fn request_close_active_tool_window(window_id: &str, cx: &mut App) -> bool {
    let (handle, view) = {
        let windows = shell_windows(cx);
        (
            windows.tool_windows.get(window_id).copied(),
            windows.tool_window_views.get(window_id).cloned(),
        )
    };
    if let (Some(handle), Some(view)) = (handle, view) {
        return handle
            .update(cx, |_, window, cx| {
                view.update(cx, |this, cx| this.request_close(window, cx))
            })
            .is_ok();
    }
    false
}

/// Open missing native tool windows and close handles whose records are gone.
pub fn reconcile_shell_windows(state: &Entity<WorkbenchState>, cx: &mut App) {
    let (tool_ids, native) = {
        let workbench = state.read(cx);
        let tool_ids = workbench
            .tool_windows()
            .keys()
            .cloned()
            .collect::<HashSet<_>>();
        (tool_ids, workbench.native_dialogs_enabled())
    };
    let live_windows = cx.windows();
    let stale = cx
        .try_global::<ShellWindows>()
        .map(|windows| {
            windows
                .tool_windows
                .iter()
                .filter(|(id, window)| !tool_ids.contains(*id) || !live_windows.contains(window))
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for window_id in stale {
        close_tracked_tool_window(&window_id, cx);
    }
    if native {
        for window_id in tool_ids {
            let tracked = cx.try_global::<ShellWindows>().is_some_and(|windows| {
                windows.tool_windows.contains_key(&window_id)
                    || windows.pending_tool_windows.contains_key(&window_id)
            });
            if !tracked {
                drop(open_tool_window(state.clone(), window_id, cx));
            }
        }
    }
    let workbench = state.read(cx);
    let viewer_revision = workbench.viewer_revision();
    if !workbench.image_viewer().open || !native {
        close_tracked_image_viewer(cx);
    } else if workbench.allows_modal(Modal::ImageViewer)
        && cx
            .try_global::<ShellWindows>()
            .and_then(|windows| windows.viewer_shown)
            != Some(viewer_revision)
    {
        shell_windows(cx).viewer_shown = Some(viewer_revision);
        open_image_viewer_window(state, viewer_revision, cx);
    }
}

fn close_tracked_tool_window(window_id: &str, cx: &mut App) {
    let windows = shell_windows(cx);
    windows.pending_tool_windows.remove(window_id);
    if let Some(waiters) = windows.pending_tool_waiters.remove(window_id) {
        for tx in waiters {
            let _ = tx.send(None);
        }
    }
    let Some(handle) = windows.tool_windows.remove(window_id) else {
        windows.tool_window_views.remove(window_id);
        return;
    };
    windows.tool_window_views.remove(window_id);
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    });
}

fn close_tracked_image_viewer(cx: &mut App) {
    let has_state = cx.try_global::<ShellWindows>().is_some_and(|windows| {
        windows.pending_image_viewer.is_some()
            || windows.closing_viewer
            || windows.viewer_shown.is_some()
            || windows.viewer_geometry.is_some()
            || windows.viewer_origin.is_some()
            || windows.image_viewer.is_some()
    });
    if !has_state {
        return;
    }
    let windows = shell_windows(cx);
    windows.pending_image_viewer = None;
    let closing = windows.closing_viewer;
    windows.closing_viewer = false;
    windows.viewer_shown = None;
    windows.viewer_geometry = None;
    let origin = windows.viewer_origin.take();
    let Some(handle) = windows.image_viewer.take() else {
        return;
    };
    cx.defer(move |cx| {
        if !closing {
            let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
        }
        restore_image_viewer_origin(origin, cx);
    });
}

/// Close every auxiliary window. Used when the process is quitting.
pub fn close_auxiliary_windows(cx: &mut App) {
    let windows = shell_windows(cx);
    windows.pending_tool_windows.clear();
    for (_, waiters) in windows.pending_tool_waiters.drain() {
        for tx in waiters {
            let _ = tx.send(None);
        }
    }
    windows.pending_image_viewer = None;
    let tool_handles = windows
        .tool_windows
        .drain()
        .map(|(_, handle)| handle)
        .collect::<Vec<_>>();
    windows.tool_window_views.clear();
    let viewer = windows.image_viewer.take();
    windows.closing_viewer = false;
    windows.viewer_origin = None;
    windows.viewer_shown = None;
    windows.viewer_geometry = None;
    for handle in tool_handles {
        let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    }
    if let Some(handle) = viewer {
        let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    }
}

pub(crate) fn image_viewer_window_bounds(
    bounds: Bounds<Pixels>,
    visible_bounds: Bounds<Pixels>,
    wayland_fullscreen: bool,
) -> Bounds<Pixels> {
    if wayland_fullscreen {
        bounds
    } else {
        visible_bounds
    }
}

fn open_image_viewer_window(state: &Entity<WorkbenchState>, viewer_revision: u64, cx: &mut App) {
    let origin = state
        .read(cx)
        .viewer_origin_window()
        .or_else(|| main_window(cx));
    let tracked = shell_windows(cx).image_viewer;
    if cx.active_window() != tracked
        || shell_windows(cx)
            .viewer_origin
            .as_ref()
            .map(|(window, _)| *window)
            != origin
    {
        let origin_focus = origin.and_then(|handle| {
            handle
                .update(cx, |_, window, cx| {
                    window.focused(cx).map(|focus| focus.downgrade())
                })
                .ok()
                .flatten()
        });
        shell_windows(cx).viewer_origin = origin.map(|handle| (handle, origin_focus));
    }
    let display = origin
        .and_then(|window| {
            window
                .update(cx, |_view, window, cx| window.display(cx))
                .ok()
                .flatten()
        })
        .or_else(|| cx.active_display())
        .or_else(|| cx.primary_display());
    let bounds = display
        .as_ref()
        .map(|display| display.bounds())
        .unwrap_or(Bounds::new(Point::default(), FALLBACK_DISPLAY_SIZE));
    let visible_bounds = display
        .as_ref()
        .map(|display| display.visible_bounds())
        .unwrap_or(bounds);
    let wayland_fullscreen = cfg!(target_os = "linux")
        && std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty());
    let bounds = image_viewer_window_bounds(bounds, visible_bounds, wayland_fullscreen);
    let display_id = display.as_ref().map(|display| display.id());
    let geometry = (display_id, bounds);
    if let Some(handle) = tracked {
        let closing = shell_windows(cx).closing_viewer;
        if !closing
            && shell_windows(cx).viewer_geometry == Some(geometry)
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            state.update(cx, |state, cx| state.attach_image_viewer_window(cx));
            return;
        }
        let windows = shell_windows(cx);
        windows.image_viewer = None;
        windows.closing_viewer = false;
        windows.viewer_geometry = None;
        // GPUI selects the display when opening the native window.
        if !closing {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
    let state_for_window = state.clone();
    let open_task = open_auxiliary_window(
        WindowOptions {
            display_id,
            window_bounds: Some(if wayland_fullscreen {
                WindowBounds::Fullscreen(bounds)
            } else {
                WindowBounds::Windowed(bounds)
            }),
            kind: WindowKind::Floating,
            titlebar: None,
            window_decorations: Some(WindowDecorations::Client),
            window_background: if cfg!(any(target_os = "macos", target_os = "windows")) {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Transparent
            },
            is_resizable: wayland_fullscreen,
            is_minimizable: false,
            is_movable: false,
            focus: true,
            show: true,
            app_id: Some(APP_ID.to_owned()),
            ..WindowOptions::default()
        },
        true,
        cx,
        move |window, cx| cx.new(|cx| ImageViewerWindow::new_native(state_for_window, window, cx)),
    );
    let state = state.clone();
    let task = cx.spawn(async move |cx| {
        let opened = open_task.await;
        cx.update(|cx| {
            shell_windows(cx).pending_image_viewer = None;
            let still_wanted = {
                let workbench = state.read(cx);
                workbench.image_viewer().open
                    && workbench.native_dialogs_enabled()
                    && workbench.viewer_revision() == viewer_revision
            };
            if !still_wanted {
                if let Ok((handle, _)) = opened {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                return;
            }
            match opened {
                Ok((handle, _view)) => {
                    let windows = shell_windows(cx);
                    windows.image_viewer = Some(handle);
                    windows.viewer_geometry = Some(geometry);
                    let _ = handle.update(cx, |_, window, _| window.activate_window());
                    state.update(cx, |state, cx| state.attach_image_viewer_window(cx));
                }
                Err(error) => {
                    shell_windows(cx).viewer_origin = None;
                    tracing::debug!(%error, "using in-window image viewer");
                    state.update(cx, |state, cx| state.attach_image_viewer_fallback(cx));
                }
            }
        });
    });
    shell_windows(cx).pending_image_viewer = Some(task);
}

/// Opens the main window and any restored popouts.
#[derive(Debug)]
pub struct GpuiShellRuntime;

pub(crate) fn shell_window_options(mac: bool) -> WindowOptions {
    if mac {
        WindowOptions {
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(TRAFFIC_LIGHT_POSITION),
            }),
            app_owns_titlebar_drag: true,
            app_id: Some(APP_ID.to_owned()),
            ..WindowOptions::default()
        }
    } else {
        // None also hides the native caption on Windows.
        WindowOptions {
            app_id: Some(APP_ID.to_owned()),
            ..WindowOptions::default()
        }
    }
}

impl GpuiShellRuntime {
    pub fn open_main(
        state: Entity<WorkbenchState>,
        restore: bool,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<gpui_kit::AnyWindowHandle>> {
        let stored = restore
            .then(|| state.read(cx).workspace().main_window_bounds.clone())
            .flatten();
        let display = stored
            .as_ref()
            .and_then(|bounds| state.read(cx).saved_display(None, bounds));
        let save_geometry = display.is_none();
        let (bounds, display_id) = window_open_geometry(
            stored.map(stored_to_bounds),
            display.as_ref(),
            MAIN_WINDOW_DEFAULT_SIZE,
            cx,
        );
        let state_for_window = state.clone();
        let open_task = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                window_min_size: Some(MAIN_WINDOW_MIN_SIZE),
                ..shell_window_options(cfg!(target_os = "macos"))
            },
            cx,
            move |window, cx| cx.new(|cx| AppRootView::new(state_for_window, window, cx)),
        );
        let (tx, rx) = oneshot::channel();
        let task = cx.spawn(async move |cx| {
            let opened = open_task.await;
            let result = match opened {
                Ok((window, _view)) => {
                    cx.update(|cx| {
                        let windows = shell_windows(cx);
                        windows.pending_main = None;
                        windows.main = Some(window);
                        if save_geometry && state.read(cx).has_persisted_workspace() {
                            save_open_geometry(&state, window, None, display_id, cx);
                        }
                        let _ = window.update(cx, |_view, window, _cx| window.activate_window());
                    });
                    Ok(window)
                }
                Err(error) => {
                    cx.update(|cx| {
                        shell_windows(cx).pending_main = None;
                    });
                    tracing::error!(%error, "failed to open main window");
                    Err(error)
                }
            };
            let _ = tx.send(result);
        });
        shell_windows(cx).pending_main = Some(task);
        cx.spawn(async move |_| match rx.await {
            Ok(result) => result,
            Err(_) => Err(std::io::Error::other("main window open cancelled").into()),
        })
    }
}

/// Open or activate one standalone OS `ToolWindow` for a registered `SurfaceKind::ToolWindow` tab.
pub fn open_tool_window(
    state: Entity<WorkbenchState>,
    window_id: String,
    cx: &mut App,
) -> Task<Option<gpui_kit::AnyWindowHandle>> {
    if let Some(handle) = shell_windows(cx).tool_windows.get(&window_id).copied()
        && handle
            .update(cx, |_view, window, _cx| window.activate_window())
            .is_ok()
    {
        return Task::ready(Some(handle));
    }
    if shell_windows(cx)
        .pending_tool_windows
        .contains_key(&window_id)
    {
        let (tx, rx) = oneshot::channel();
        shell_windows(cx)
            .pending_tool_waiters
            .entry(window_id)
            .or_default()
            .push(tx);
        return cx.spawn(async move |_| rx.await.ok().flatten());
    }
    let Some(rec) = state.read(cx).tool_window(&window_id).cloned() else {
        return Task::ready(None);
    };
    let (saved_bounds, saved_display, default_size) = state
        .read(cx)
        .tool_window_default_or_saved_bounds(&window_id, cx);
    let save_geometry = saved_display.is_none();
    let (bounds, display_id) = window_open_geometry(
        saved_bounds.map(tool_stored_to_bounds),
        saved_display.as_ref(),
        default_size,
        cx,
    );
    let state_for_window = state.clone();
    let wid = window_id.clone();
    let tab_id = rec.tab.id.clone();
    let entry_id = rec.entry_id.clone();
    let mut base_options = shell_window_options(cfg!(target_os = "macos"));
    if entry_id == rv_plugin_dsp::WINDOW_ID
        && let Some(titlebar) = base_options.titlebar.as_mut()
    {
        titlebar.traffic_light_position = Some(COMPACT_TRAFFIC_LIGHT_POSITION);
    }
    let open_task = open_auxiliary_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            window_min_size: Some(AUXILIARY_WINDOW_MIN_SIZE),
            ..base_options
        },
        false,
        cx,
        move |window, cx| {
            cx.new(|cx| ToolWindowView::new(state_for_window, wid, tab_id, entry_id, window, cx))
        },
    );
    let (tx, rx) = oneshot::channel();
    shell_windows(cx)
        .pending_tool_waiters
        .entry(window_id.clone())
        .or_default()
        .push(tx);
    let task_window_id = window_id.clone();
    let task = cx.spawn(async move |cx| {
        let opened = open_task.await;
        cx.update(|cx| {
            let waiters = {
                let windows = shell_windows(cx);
                windows.pending_tool_windows.remove(&task_window_id);
                windows
                    .pending_tool_waiters
                    .remove(&task_window_id)
                    .unwrap_or_default()
            };
            let result = match opened {
                Ok((handle, view)) => {
                    if state.read(cx).tool_window(&task_window_id).is_none() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                        None
                    } else {
                        let windows = shell_windows(cx);
                        windows.tool_windows.insert(task_window_id, handle);
                        windows.tool_window_views.insert(rec.window_id, view);
                        if save_geometry {
                            save_open_geometry(&state, handle, Some(&rec.entry_id), display_id, cx);
                        }
                        Some(handle)
                    }
                }
                Err(_) => None,
            };
            for waiter in waiters {
                let _ = waiter.send(result);
            }
        });
    });
    shell_windows(cx)
        .pending_tool_windows
        .insert(window_id, task);
    cx.spawn(async move |_| rx.await.ok().flatten())
}

/// Synchronously open or activate one tool window inside headless tests without pumping
/// unrelated background tasks via `run_until_parked`.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn open_tool_window_sync_for_test(
    cx: &mut gpui_kit::TestAppContext,
    state: Entity<WorkbenchState>,
    window_id: String,
    window_size: gpui_kit::Size<Pixels>,
) -> Option<AnyWindowHandle> {
    if let Some(handle) = cx.update(|cx| shell_windows(cx).tool_windows.get(&window_id).copied())
        && cx
            .update_window(handle, |_, window, _| window.activate_window())
            .is_ok()
    {
        return Some(handle);
    }
    let rec = cx.read(|cx| state.read(cx).tool_window(&window_id).cloned())?;
    let (_, saved_display, _) = cx.read(|cx| {
        state
            .read(cx)
            .tool_window_default_or_saved_bounds(&window_id, cx)
    });
    let save_geometry = saved_display.is_none();
    let state_for_window = state.clone();
    let wid = window_id.clone();
    let tab_id = rec.tab.id.clone();
    let entry_id = rec.entry_id.clone();
    let (handle, view) =
        rv_ui_kit::test_support::open_test_window(cx, Some(window_size), move |window, cx| {
            cx.new(|cx| ToolWindowView::new(state_for_window, wid, tab_id, entry_id, window, cx))
        });
    cx.update(|cx| {
        let waiters = {
            let windows = shell_windows(cx);
            windows.pending_tool_windows.remove(&window_id);
            windows.tool_windows.insert(window_id.clone(), handle);
            windows
                .tool_window_views
                .insert(rec.window_id.clone(), view);
            windows
                .pending_tool_waiters
                .remove(&window_id)
                .unwrap_or_default()
        };
        if save_geometry {
            save_open_geometry(&state, handle, Some(&rec.entry_id), None, cx);
        }
        for waiter in waiters {
            let _ = waiter.send(Some(handle));
        }
    });
    Some(handle)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) struct SavedDisplay {
    pub id: u64,
    pub uuid: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(crate) struct WindowDisplayRecord {
    pub bounds: StoredBounds,
    pub display: SavedDisplay,
}

fn saved_display(display: &dyn gpui_kit::PlatformDisplay) -> SavedDisplay {
    SavedDisplay {
        id: display.id().into(),
        uuid: display.uuid().ok().map(|uuid| uuid.to_string()),
    }
}

fn save_open_geometry(
    state: &Entity<WorkbenchState>,
    handle: AnyWindowHandle,
    popout: Option<&str>,
    display_id: Option<DisplayId>,
    cx: &mut App,
) {
    let _ = handle.update(cx, |_, window, cx| {
        let (bounds, display) = capture_window_geometry(window, cx);
        let display = display_id
            .and_then(|id| cx.find_display(id))
            .as_deref()
            .map(saved_display)
            .or(display);
        state.update(cx, |state, cx| {
            state.save_window_geometry(popout, bounds, display, cx)
        });
    });
}

pub(crate) fn capture_window_geometry(
    window: &Window,
    cx: &App,
) -> (StoredBounds, Option<SavedDisplay>) {
    let b = window.window_bounds().get_bounds();
    let bounds = StoredBounds {
        x: b.origin.x.round().as_f32() as i64,
        y: b.origin.y.round().as_f32() as i64,
        width: b.size.width.round().as_f32() as i64,
        height: b.size.height.round().as_f32() as i64,
    };
    let display = window.display(cx).as_deref().map(saved_display);
    (bounds, display)
}

fn window_open_geometry(
    saved: Option<Bounds<Pixels>>,
    display: Option<&SavedDisplay>,
    default_size: gpui_kit::Size<Pixels>,
    cx: &App,
) -> (Bounds<Pixels>, Option<DisplayId>) {
    let active = || cx.active_display().or_else(|| cx.primary_display());
    let matched = display.and_then(|saved| {
        cx.displays()
            .into_iter()
            .find(|display| match saved.uuid.as_deref() {
                Some(saved_uuid) => display
                    .uuid()
                    .is_ok_and(|uuid| uuid.to_string() == saved_uuid),
                None => display.id() == DisplayId::new(saved.id),
            })
    });
    let legacy_display = if display.is_none() && !cfg!(target_os = "macos") {
        saved.and_then(|bounds| {
            cx.displays()
                .into_iter()
                .filter_map(|display| {
                    let visible = display.visible_bounds();
                    if !visible.intersects(&bounds) {
                        return None;
                    }
                    let overlap = visible.intersect(&bounds).size;
                    Some((overlap.width.as_f32() * overlap.height.as_f32(), display))
                })
                .max_by(|left, right| left.0.total_cmp(&right.0))
                .map(|(_, display)| display)
        })
    } else {
        None
    };
    let keep_origin = matched.is_some()
        || legacy_display.is_some()
        || (cfg!(target_os = "macos") && display.is_none());
    let target = matched.or(legacy_display).or_else(active);
    let Some(target) = target else {
        return (
            saved.unwrap_or(Bounds {
                origin: Point::default(),
                size: default_size,
            }),
            None,
        );
    };
    let visible = target.visible_bounds();
    let bounds = match saved {
        Some(bounds) if keep_origin => clamp_to_display(bounds, visible),
        _ => {
            let size = saved
                .map_or(default_size, |bounds| bounds.size)
                .min(&visible.size);
            Bounds {
                origin: point(
                    visible.center().x - size.width / 2.,
                    visible.center().y - size.height / 2.,
                ),
                size,
            }
        }
    };
    (bounds, Some(target.id()))
}

pub(crate) fn clamp_to_display(bounds: Bounds<Pixels>, display: Bounds<Pixels>) -> Bounds<Pixels> {
    let size = bounds.size.min(&display.size);
    Bounds {
        origin: point(
            bounds
                .origin
                .x
                .clamp(display.left(), display.right() - size.width),
            bounds
                .origin
                .y
                .clamp(display.top(), display.bottom() - size.height),
        ),
        size,
    }
}

/// Bounds used when a popout window opens.
///
/// Saved geometry is clamped to 320×260. A missing rect uses 780×420 for the
/// bottom dock and 480×640 for a tab. The live window minimum is 320×280.
pub(crate) fn tool_stored_to_bounds(bounds: StoredBounds) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(bounds.x as f32), px(bounds.y as f32)),
        size: size(
            px(bounds.width.max(320) as f32),
            px(bounds.height.max(260) as f32),
        ),
    }
}

fn stored_to_bounds(bounds: StoredBounds) -> Bounds<Pixels> {
    Bounds {
        origin: point(px(bounds.x as f32), px(bounds.y as f32)),
        size: size(
            px(bounds.width.max(i64::from(MIN_WINDOW_WIDTH)) as f32),
            px(bounds.height.max(i64::from(MIN_WINDOW_HEIGHT)) as f32),
        ),
    }
}

fn is_auxiliary_window(window: &AnyWindowHandle, cx: &mut App) -> bool {
    let windows = shell_windows(cx);
    windows.image_viewer.as_ref() == Some(window)
        || windows.tool_windows.values().any(|handle| handle == window)
}

fn focus_existing_main_window(cx: &mut App) {
    if actions::installed_workbench(cx).is_some() {
        cx.activate(true);
        if let Some(window) = main_window(cx) {
            let _ = window.update(cx, |_view, window, _cx| window.activate_window());
        }
    }
}

/// Focus the main window after a dock click or a shell locate.
///
/// On macOS, when the user closed the main window while keeping the process alive,
/// reopens the main window instead of leaving the app windowless.
pub fn focus_main_window(cx: &mut App) {
    let Some(state) = actions::installed_workbench(cx) else {
        return;
    };
    if state.read(cx).quit_confirmed() {
        return;
    }
    cx.activate(true);
    if let Some(window) = main_window(cx) {
        let _ = window.update(cx, |_view, window, _cx| window.activate_window());
        return;
    }
    if !main_window_close_quits_app(rv_core::current_platform())
        && shell_windows(cx).pending_main.is_none()
    {
        drop(GpuiShellRuntime::open_main(state, true, cx));
    }
}

pub(crate) fn main_window(cx: &mut App) -> Option<AnyWindowHandle> {
    if let Some(window) = shell_windows(cx).main
        && cx.windows().contains(&window)
    {
        return Some(window);
    }
    cx.windows()
        .into_iter()
        .find(|window| !is_auxiliary_window(window, cx))
}
