//! Auxiliary popout and native image-viewer window lifecycle.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::AppRootView;
use crate::actions;
use crate::dialogs::ImageViewerWindow;
use crate::dock::PopoutWindowView;
use crate::state::{Modal, WorkbenchState};
use gpui_kit::component::TitleBar;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, DisplayId, Entity, Global, Pixels, Point, Render,
    WeakFocusHandle, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowKind, WindowOptions, point, px, size,
};
use rv_core::{PopoutWindowKind, WindowBounds as StoredBounds};

/// Canonical desktop application ID (matches macOS bundle ID and Linux `.desktop` / hicolor icons).
const APP_ID: &str = "dev.reelvox.desktop";
/// Display bounds assumed when the platform reports no display (headless tests).
const FALLBACK_DISPLAY_SIZE: gpui_kit::Size<Pixels> = size(px(960.), px(720.));
/// macOS traffic-light inset inside the custom titlebar.
const TRAFFIC_LIGHT_POSITION: gpui_kit::Point<Pixels> = point(px(12.), px(12.));
/// First-launch main window size, and the smallest the workbench layout supports.
const MAIN_WINDOW_DEFAULT_SIZE: gpui_kit::Size<Pixels> = size(px(1280.), px(820.));
const MAIN_WINDOW_MIN_SIZE: gpui_kit::Size<Pixels> = size(px(720.), px(540.));
/// Smallest settings / image-viewer / popout window.
const AUXILIARY_WINDOW_MIN_SIZE: gpui_kit::Size<Pixels> = size(px(320.), px(280.));
/// Default sizes of popped-out dock windows.
const POPOUT_BOTTOM_DOCK_SIZE: gpui_kit::Size<Pixels> = size(px(780.), px(420.));
const POPOUT_TAB_SIZE: gpui_kit::Size<Pixels> = size(px(480.), px(640.));

/// Native popout and image-viewer windows opened by the shell.
///
/// `gpui_kit::open_window` roots each window in `gpui_base::Root`, so the
/// tracked handle is an [`AnyWindowHandle`]. The popout view entity is stored
/// beside it.
#[derive(Default)]
pub(super) struct ShellWindows {
    pub(super) main: Option<AnyWindowHandle>,
    popouts: HashMap<String, AnyWindowHandle>,
    popout_views: HashMap<String, Entity<PopoutWindowView>>,
    image_viewer: Option<AnyWindowHandle>,
    closing_popouts: HashSet<String>,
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

/// Shared by native and client-caption close requests; `remove_window` bypasses the native guard.
pub(crate) fn request_main_window_close(state: &Entity<WorkbenchState>, cx: &mut App) -> bool {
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

/// Mark a popout close that is already in `on_window_should_close`.
pub fn note_popout_user_close(window_id: &str, cx: &mut App) {
    shell_windows(cx)
        .closing_popouts
        .insert(window_id.to_owned());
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
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> gpui_kit::Result<(AnyWindowHandle, Entity<V>)> {
    #[cfg(test)]
    if std::mem::take(&mut shell_windows(cx).fail_next_auxiliary_open) {
        return Err(std::io::Error::other("test platform window open failed").into());
    }
    if !transparent_root {
        return gpui_kit::open_window(options, cx, build);
    }
    // `gpui_kit::open_window` paints `cx.theme().tokens.background` via `WindowState::style`,
    // which seals off `WindowBackgroundAppearance::Blurred` on `image-viewer`.
    let mut built = None;
    let window = cx.open_window(options, |window, cx| {
        let view = build(window, cx);
        built = Some(view.clone());
        cx.new(|cx| {
            gpui_kit::base::Root::new(view, window, cx)
                .bg(gpui_kit::transparent_black())
                .rounded_none()
        })
    })?;
    Ok((
        window.into(),
        built.expect("open_auxiliary_window ran its build closure"),
    ))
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
    focus_main_window(cx);
}

pub(crate) fn is_image_viewer_window(window: AnyWindowHandle, cx: &mut App) -> bool {
    shell_windows(cx).image_viewer == Some(window)
}

/// Whether a popout window id still has a live GPUI handle.
pub fn popout_window_tracked(window_id: &str, cx: &mut App) -> bool {
    shell_windows(cx).popouts.contains_key(window_id)
}

/// Whether the native image viewer window is open.
pub fn image_viewer_window_tracked(cx: &mut App) -> bool {
    shell_windows(cx).image_viewer.is_some()
}

#[cfg(test)]
pub(crate) fn viewer_display_for_test(cx: &mut App) -> Option<DisplayId> {
    shell_windows(cx)
        .viewer_geometry
        .and_then(|(display, _)| display)
}

/// Whether the active GPUI window is the native image viewer.
pub fn active_image_viewer(cx: &mut App) -> bool {
    let Some(active) = cx.active_window() else {
        return false;
    };
    shell_windows(cx).image_viewer == Some(active)
}

/// The popout id whose GPUI window is active, when one is.
pub fn active_popout_id(cx: &mut App) -> Option<String> {
    let active = cx.active_window()?;
    let windows = shell_windows(cx);
    windows
        .popouts
        .iter()
        .find(|(_, handle)| **handle == active)
        .map(|(id, _)| id.clone())
}

/// Open missing native windows and close handles whose workspace entries are gone.
pub fn reconcile_shell_windows(state: &Entity<WorkbenchState>, cx: &mut App) {
    let (popout_ids, native) = {
        let workbench = state.read(cx);
        let popout_ids = workbench
            .workspace()
            .popouts
            .keys()
            .cloned()
            .collect::<HashSet<_>>();
        (popout_ids, workbench.native_dialogs_enabled())
    };
    let live_windows = cx.windows();
    let stale = shell_windows(cx)
        .popouts
        .iter()
        .filter(|(id, window)| !popout_ids.contains(*id) || !live_windows.contains(window))
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    for window_id in stale {
        close_tracked_popout(&window_id, cx);
    }
    if native {
        for window_id in popout_ids {
            if !shell_windows(cx).popouts.contains_key(&window_id) {
                let _ = open_popout_window(state.clone(), window_id, cx);
            }
        }
    }
    let workbench = state.read(cx);
    let viewer_revision = workbench.viewer_revision();
    if !workbench.image_viewer().open || !native {
        close_tracked_image_viewer(cx);
    } else if workbench.allows_modal(Modal::ImageViewer)
        && shell_windows(cx).viewer_shown != Some(viewer_revision)
    {
        shell_windows(cx).viewer_shown = Some(viewer_revision);
        let opened = open_image_viewer_window(state, cx);
        state.update(cx, |state, cx| {
            if opened {
                state.attach_image_viewer_window(cx);
            } else {
                state.attach_image_viewer_fallback(cx);
            }
        });
    }
}

fn close_tracked_popout(window_id: &str, cx: &mut App) {
    let windows = shell_windows(cx);
    let closing = windows.closing_popouts.remove(window_id);
    let Some(handle) = windows.popouts.remove(window_id) else {
        windows.popout_views.remove(window_id);
        return;
    };
    windows.popout_views.remove(window_id);
    if closing {
        return;
    }
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
    });
}

fn close_tracked_image_viewer(cx: &mut App) {
    let windows = shell_windows(cx);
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
    let popouts = windows
        .popouts
        .drain()
        .map(|(_, handle)| handle)
        .collect::<Vec<_>>();
    windows.popout_views.clear();
    windows.closing_popouts.clear();
    let viewer = windows.image_viewer.take();
    windows.closing_viewer = false;
    windows.viewer_origin = None;
    windows.viewer_shown = None;
    windows.viewer_geometry = None;
    for handle in popouts {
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

fn open_image_viewer_window(state: &Entity<WorkbenchState>, cx: &mut App) -> bool {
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
            return true;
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
    let opened = open_auxiliary_window(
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
    match opened {
        Ok((handle, _view)) => {
            let windows = shell_windows(cx);
            windows.image_viewer = Some(handle);
            windows.viewer_geometry = Some(geometry);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            true
        }
        Err(error) => {
            shell_windows(cx).viewer_origin = None;
            tracing::debug!(%error, "using in-window image viewer");
            false
        }
    }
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
            app_id: Some(APP_ID.to_owned()),
            ..TitleBar::window_options()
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
    ) -> gpui_kit::AnyWindowHandle {
        let stored = restore
            .then(|| state.read(cx).workspace().main_window_bounds.clone())
            .flatten();
        let display = stored
            .as_ref()
            .and_then(|bounds| state.read(cx).saved_display(None, bounds));
        let save_geometry = display.is_none();
        let (bounds, display_id) = window_open_geometry(
            stored.map(stored_to_bounds),
            display,
            MAIN_WINDOW_DEFAULT_SIZE,
            cx,
        );
        let state_for_window = state.clone();
        let (window, _view) = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                window_min_size: Some(MAIN_WINDOW_MIN_SIZE),
                ..shell_window_options(cfg!(target_os = "macos"))
            },
            cx,
            move |window, cx| cx.new(|cx| AppRootView::new(state_for_window, window, cx)),
        )
        .expect("open main window");
        if save_geometry {
            save_open_geometry(&state, window, None, display_id, cx);
        }
        window
    }

    pub fn restore_popouts(state: &Entity<WorkbenchState>, cx: &mut App) {
        let popouts = state.update(cx, |state, cx| state.prepare_popout_restore(cx));
        for window_id in popouts {
            let _ = open_popout_window(state.clone(), window_id, cx);
        }
    }
}

/// Open one popout window for an id already stored on the workspace.
///
/// An id that already has a window is focused instead of opened again.
pub fn open_popout_window(
    state: Entity<WorkbenchState>,
    window_id: String,
    cx: &mut App,
) -> Option<gpui_kit::AnyWindowHandle> {
    if let Some(handle) = shell_windows(cx).popouts.get(&window_id).copied()
        && handle
            .update(cx, |_view, window, _cx| window.activate_window())
            .is_ok()
    {
        return Some(handle);
    }
    let popout = state.read(cx).workspace().popouts.get(&window_id).cloned();
    let popout = popout?;
    let save_geometry = popout
        .bounds
        .as_ref()
        .and_then(|bounds| state.read(cx).saved_display(Some(&window_id), bounds))
        .is_none();
    let (bounds, display_id) = popout_open_geometry(state.read(cx), &popout, cx);
    let state_for_window = state.clone();
    let id = window_id.clone();
    let opened = open_auxiliary_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            window_min_size: Some(AUXILIARY_WINDOW_MIN_SIZE),
            ..shell_window_options(cfg!(target_os = "macos"))
        },
        false,
        cx,
        move |window, cx| cx.new(|cx| PopoutWindowView::new(state_for_window, id, window, cx)),
    );
    let (handle, view) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            tracing::warn!(%error, %window_id, "recovering dock after native popout failed to open");
            state.update(cx, |state, cx| state.recover_failed_popout(&window_id, cx));
            return None;
        }
    };
    let windows = shell_windows(cx);
    windows.popouts.insert(window_id.clone(), handle);
    windows.popout_views.insert(window_id.clone(), view);
    if save_geometry {
        save_open_geometry(&state, handle, Some(&window_id), display_id, cx);
    }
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

pub(crate) fn popout_open_geometry(
    state: &WorkbenchState,
    popout: &rv_core::PopoutWindowState,
    cx: &App,
) -> (Bounds<Pixels>, Option<DisplayId>) {
    let display = popout
        .bounds
        .as_ref()
        .and_then(|bounds| state.saved_display(Some(&popout.window_id), bounds));
    let requested = popout_bounds_for(popout.kind, popout.bounds.clone());
    window_open_geometry(
        popout.bounds.as_ref().map(|_| requested),
        display,
        requested.size,
        cx,
    )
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
pub(crate) fn popout_bounds_for(
    kind: PopoutWindowKind,
    stored: Option<StoredBounds>,
) -> Bounds<Pixels> {
    stored
        .map(popout_stored_to_bounds)
        .unwrap_or_else(|| Bounds {
            origin: Point::default(),
            size: popout_default_size(kind),
        })
}

fn popout_default_size(kind: PopoutWindowKind) -> gpui_kit::Size<Pixels> {
    match kind {
        PopoutWindowKind::BottomDock => POPOUT_BOTTOM_DOCK_SIZE,
        PopoutWindowKind::Tab => POPOUT_TAB_SIZE,
    }
}

fn popout_stored_to_bounds(bounds: StoredBounds) -> Bounds<Pixels> {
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
            px(bounds.width.max(720) as f32),
            px(bounds.height.max(540) as f32),
        ),
    }
}

fn is_auxiliary_window(window: &AnyWindowHandle, cx: &mut App) -> bool {
    let windows = shell_windows(cx);
    windows.image_viewer.as_ref() == Some(window)
        || windows.popouts.values().any(|handle| handle == window)
}

/// Focus the main window after a dock click or a shell locate.
///
/// Activating the app is not enough when a popout or another process is key.
/// The non-auxiliary GPUI window is brought forward as well.
pub fn focus_main_window(cx: &mut App) {
    if actions::installed_workbench(cx).is_some() {
        cx.activate(true);
        if let Some(window) = main_window(cx) {
            let _ = window.update(cx, |_view, window, _cx| window.activate_window());
        }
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

/// Shared service pointer used by the process entrypoint.
pub type SharedApp = Arc<crate::state::WorkbenchState>;
