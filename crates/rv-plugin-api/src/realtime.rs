//! Shared chrome for autonomous real-time analyzer plugins.
//!
//! Peak meter, spectrum, and oscilloscope tabs each render a compact readout header with a
//! `⚙` configuration popover. Keeping that chrome here means the three plugins share one
//! geometry, one accessibility contract, and one RTL behaviour instead of three copies.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, point, px, size,
};
use rv_ui_kit::components::{
    AnchoredPopover, MonoButton, MonoButtonSize, MonoButtonVariant, PopoverAlign,
};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

/// Tallest configuration popover before its row list scrolls.
const CONFIG_POPOVER_MAX_H: Pixels = px(480.);
/// Configuration popover width.
const CONFIG_POPOVER_W: Pixels = px(260.);

/// Compact analyzer header: truncating monospace readout plus an optional badge and the
/// `⚙` toggle. The readout is a single line so it clips instead of reflowing narrow panes.
#[expect(
    clippy::too_many_arguments,
    reason = "analyzer chrome contract keeps every stable id explicit at the call site"
)]
pub fn analyzer_header(
    id: impl Into<ElementId>,
    readout: impl Into<SharedString>,
    readout_id: impl Into<ElementId>,
    trailing: Option<AnyElement>,
    config_btn_id: impl Into<ElementId>,
    config_label: impl Into<SharedString>,
    config_open: bool,
    on_toggle_config: impl Fn(&mut Window, &mut App) + 'static,
    theme: &MonoTheme,
    cx: &App,
) -> Div {
    let readout = readout.into();
    div().w_full().bg(theme.bg_panel).child(
        div()
            .id(id)
            .test_support()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_4)
            .h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_8)
            .border_b(px(1.))
            .border_color(theme.border)
            .child(
                div()
                    .id(readout_id)
                    .test_support()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .text_start(cx)
                    .test_text(readout.clone())
                    .child(readout),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .when_some(trailing, |this, badge| this.child(badge))
                    .child(
                        MonoButton::icon_only(config_btn_id, IconName::Settings, config_label)
                            .size(MonoButtonSize::Xs)
                            .active_toggle(config_open)
                            .build_base(theme)
                            .aria_expanded(config_open)
                            .on_click(move |_, window, cx| on_toggle_config(window, cx)),
                    ),
            ),
    )
}

/// The analyzer's own configuration popover: title, `Reset to defaults`, and scrollable rows.
#[expect(
    clippy::too_many_arguments,
    reason = "analyzer chrome contract keeps every stable id explicit at the call site"
)]
pub fn analyzer_config_popover(
    popover_id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    reset_id: impl Into<ElementId>,
    reset_label: impl Into<SharedString>,
    on_reset: impl Fn(&mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    rows: Vec<AnyElement>,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let theme = *theme;
    let rtl = LayoutDirection::global(cx).is_rtl();
    let header = div()
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .min_w_0()
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .text_start(cx)
                .child(title.into()),
        )
        .child(
            MonoButton::new(reset_id, reset_label)
                .variant(MonoButtonVariant::Ghost)
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .on_click(move |_, window, cx| on_reset(window, cx)),
        );
    AnchoredPopover::new(popover_id, theme)
        .open(true)
        .align(PopoverAlign::End)
        .w(CONFIG_POPOVER_W)
        .max_height(CONFIG_POPOVER_MAX_H)
        .scrollable(true)
        .resolve_anchor(move |bounds| {
            let x = if rtl { bounds.left() } else { bounds.right() };
            Bounds::new(
                point(x, bounds.top() + metrics::CONTROL_H_MD),
                size(px(0.), px(0.)),
            )
        })
        .on_close(move |window, cx| on_close(window, cx))
        .child(header)
        .child(div().h(px(1.)).flex_shrink_0().bg(theme.border))
        .child(div().flex().flex_col().gap(metrics::SPACE_6).children(rows))
        .into_any_element()
}

/// One label/control row inside an analyzer configuration popover.
pub fn config_row(
    label: impl Into<SharedString>,
    control: impl IntoElement,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    div()
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .min_w_0()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .text_start(cx)
                .child(label.into()),
        )
        .child(control.into_any_element())
        .into_any_element()
}

/// Ask for the next vsync frame only while the analyzer still has motion to draw.
pub fn schedule_realtime_frame(keep_animating: bool, window: &mut Window) {
    if keep_animating {
        window.request_animation_frame();
    }
}

/// Frames requested after a player event, covering the gap until the audio tap's first block lands.
pub const STARTUP_PUMP_FRAMES: u8 = 8;

/// Bounded startup frame-pump counter shared by real-time analyzer panes.
///
/// When playback starts or switches tracks, `HostEvent::PlayerChanged` can arrive before the
/// audio thread pushes the first block into the tap. Arming the pump keeps requesting animation
/// frames for up to [`STARTUP_PUMP_FRAMES`] vsyncs, disarming immediately once real motion begins.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StartupPump(u8);

impl StartupPump {
    pub const fn new() -> Self {
        Self(0)
    }

    pub fn arm(&mut self) {
        self.0 = STARTUP_PUMP_FRAMES;
    }

    /// Combines analyzer motion with any remaining startup pump frames.
    ///
    /// Returns `true` when the pane should schedule another animation frame.
    pub fn step(&mut self, active_motion: bool) -> bool {
        if active_motion {
            self.0 = 0;
            true
        } else if self.0 > 0 {
            self.0 -= 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_pump_counts_down_when_idle_and_disarms_on_motion() {
        let mut pump = StartupPump::new();
        assert!(!pump.step(false), "unarmed idle pump does not animate");

        pump.arm();
        for frame in 0..STARTUP_PUMP_FRAMES {
            assert!(
                pump.step(false),
                "armed pump must keep animating on silent frame {frame}"
            );
        }
        assert!(
            !pump.step(false),
            "pump must settle after STARTUP_PUMP_FRAMES silent frames"
        );

        pump.arm();
        assert!(pump.step(false));
        assert!(pump.step(true), "motion keeps animating");
        assert!(
            !pump.step(false),
            "real motion clears remaining startup pump frames immediately"
        );
    }
}
