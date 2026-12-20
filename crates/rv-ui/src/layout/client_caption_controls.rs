//! Caption fallback for Linux windows whose compositor supplies no frame.

use crate::actions::installed_workbench;
use crate::state::WorkbenchState;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Decorations, Entity, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Pixels, Point, Styled, Tiling, Window, WindowControls, div, px,
};
use rv_components::{Icon, InteractiveSurface};
use rv_core::{SupportedPlatform, WindowDecorationsMode};

/// Width of the client-drawn minimize / maximize / close caption buttons.
const CAPTION_BUTTON_W: gpui_kit::Pixels = px(35.);

pub(crate) fn fallback_caption_controls(
    windows: bool,
    linux: bool,
    decorations: Decorations,
    controls: WindowControls,
) -> Option<WindowControls> {
    (!windows && linux && matches!(decorations, Decorations::Client { .. })).then_some(controls)
}

fn caption_environment_for(
    state: Option<&Entity<WorkbenchState>>,
    window: &Window,
    cx: &App,
) -> (bool, bool, Decorations, WindowControls, bool) {
    #[cfg(test)]
    if let Some(environment) = crate::tests::caption_environment(window, cx) {
        return environment;
    }
    if let Some(state) = state.cloned().or_else(|| installed_workbench(cx)) {
        let caps = state.read(cx).app().app_capabilities();
        let is_win = caps.platform == SupportedPlatform::Win32;
        let is_linux = caps.platform == SupportedPlatform::Linux;
        let decorations = match caps.window_decorations {
            WindowDecorationsMode::Client => Decorations::Client {
                tiling: Tiling::default(),
            },
            WindowDecorationsMode::Server => {
                if is_linux && cfg!(target_os = "linux") {
                    window.window_decorations()
                } else {
                    Decorations::Server
                }
            }
        };
        return (
            is_win,
            is_linux,
            decorations,
            window.window_controls(),
            window.is_maximized(),
        );
    }
    (
        cfg!(target_os = "windows"),
        cfg!(target_os = "linux"),
        window.window_decorations(),
        window.window_controls(),
        window.is_maximized(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CaptionWindowAction {
    Minimize,
    Zoom,
    Move,
    Menu(Point<Pixels>),
}

fn run_window_action(action: CaptionWindowAction, window: &Window, cx: &mut App) {
    // GPUI's TestWindow panics for these platform operations; record them at this boundary.
    #[cfg(test)]
    crate::tests::record_caption_window_action(action, window, cx);
    #[cfg(not(test))]
    {
        let _ = cx;
        match action {
            CaptionWindowAction::Minimize => window.minimize_window(),
            CaptionWindowAction::Zoom => window.zoom_window(),
            CaptionWindowAction::Move => window.start_window_move(),
            CaptionWindowAction::Menu(position) => window.show_window_menu(position),
        }
    }
}

pub(crate) fn drag_area_window_action(
    windows: bool,
    linux: bool,
    decorations: Decorations,
    controls: WindowControls,
    event: &MouseDownEvent,
) -> Option<CaptionWindowAction> {
    // Windows handles HTCAPTION natively; GPUI zoom queues SW_MAXIMIZE instead of toggling.
    if windows {
        return None;
    }
    match event.button {
        MouseButton::Left if event.click_count >= 2 => {
            controls.maximize.then_some(CaptionWindowAction::Zoom)
        }
        MouseButton::Left => Some(CaptionWindowAction::Move),
        MouseButton::Right
            if fallback_caption_controls(windows, linux, decorations, controls)
                .is_some_and(|controls| controls.window_menu) =>
        {
            Some(CaptionWindowAction::Menu(event.position))
        }
        _ => None,
    }
}

pub(crate) fn titlebar_mouse_down(event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
    if window.default_prevented() {
        return;
    }
    let (windows, linux, decorations, controls, _) = caption_environment_for(None, window, cx);
    if let Some(action) = drag_area_window_action(windows, linux, decorations, controls, event) {
        run_window_action(action, window, cx);
    }
}

pub(crate) fn client_caption_controls(
    state: &Entity<WorkbenchState>,
    window: &Window,
    cx: &App,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<impl IntoElement> {
    let (windows, linux, decorations, controls, maximized) =
        caption_environment_for(Some(state), window, cx);
    let controls = fallback_caption_controls(windows, linux, decorations, controls)?;
    let state = state.read(cx);
    let theme = state.mono_theme();
    let copy = rv_i18n::menu_copy(state.locale());
    let button = |id, icon, label, close| {
        let hover_bg = if close {
            theme.err_fill
        } else {
            theme.surface_menu_hover
        };
        let hover_fg = if close { theme.err_fill_fg } else { theme.fg };
        let active_bg = if close {
            theme.err_fill_active
        } else {
            theme.surface_button_active
        };
        InteractiveSurface::new(id, theme)
            .focus_ring(false)
            .accessibility_label(label)
            .w(CAPTION_BUTTON_W)
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .rounded(px(0.))
            .text_color(theme.fg_2)
            .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
            .active(move |style| style.bg(active_bg))
            // Wayland ignores caption hitboxes: handle clicks and keep presses out of the drag area.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(Icon::new(icon).small())
    };
    Some(
        div()
            .id("client-caption-controls")
            .flex_row_dir(cx)
            .items_center()
            .flex_shrink_0()
            .h_full()
            .when(controls.minimize, |this| {
                this.child(
                    button(
                        "caption-minimize",
                        IconName::WindowMinimize,
                        copy.minimize,
                        false,
                    )
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        run_window_action(CaptionWindowAction::Minimize, window, cx);
                    }),
                )
            })
            .when(controls.maximize, |this| {
                this.child(
                    button(
                        "caption-zoom",
                        if maximized {
                            IconName::WindowRestore
                        } else {
                            IconName::WindowMaximize
                        },
                        copy.zoom,
                        false,
                    )
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        run_window_action(CaptionWindowAction::Zoom, window, cx);
                    }),
                )
            })
            .child(
                button(
                    "caption-close",
                    IconName::WindowClose,
                    copy.close_window,
                    true,
                )
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_close(event, window, cx);
                }),
            )
            .test_support(),
    )
}
