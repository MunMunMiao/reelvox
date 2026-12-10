//! Shared chrome for autonomous real-time analyzer plugins.
//!
//! Peak meter, spectrum, oscilloscope, and spectrogram tabs each render a compact readout header
//! paired with a [`BlockSettingsPopover`](rv_ui_kit::components::BlockSettingsPopover). Keeping
//! the header and live palette swatch helpers here guarantees one geometry, accessibility
//! contract, and RTL behaviour across every analyzer pane.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, ElementId, InteractiveElement as _, ParentElement as _, SharedString,
    Styled as _, Window, div, px,
};
use rv_core::{MeterPaletteChoice, SpectrogramPaletteChoice};
use rv_ui_kit::components::BlockSettingsSwatch;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, spectrogram_palette_stops};

/// Compact analyzer header: truncating monospace readout plus an optional badge/toolbar and the
/// `⚙` [`BlockSettingsPopover`](rv_ui_kit::components::BlockSettingsPopover) trigger. The readout
/// stays single-line so it clips cleanly instead of reflowing narrow panes.
pub fn analyzer_header(
    id: impl Into<ElementId>,
    readout: impl Into<SharedString>,
    readout_id: impl Into<ElementId>,
    trailing: Option<AnyElement>,
    config_control: AnyElement,
    theme: &MonoTheme,
    cx: &App,
) -> Div {
    let readout = readout.into();
    div().w_full().bg(theme.bg).child(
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
                    .child(config_control),
            ),
    )
}

/// Live 3-stop palette swatch derived from the active theme's real-time meter palette.
pub fn meter_palette_swatch(choice: MeterPaletteChoice, theme: &MonoTheme) -> BlockSettingsSwatch {
    let palette = theme.meter_palette(choice);
    BlockSettingsSwatch::from_stops([palette.level_low, palette.level_mid, palette.level_warn])
}

/// Live 5-stop heatmap swatch sampled from [`rv_core::spectrogram_palette_rgb`].
pub fn spectrogram_palette_swatch(
    choice: SpectrogramPaletteChoice,
    light_theme: bool,
) -> BlockSettingsSwatch {
    BlockSettingsSwatch::from_stops(spectrogram_palette_stops(choice, light_theme))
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

    pub fn for_player(status: rv_app::PlayerStatus) -> Self {
        let mut pump = Self::new();
        if matches!(
            status,
            rv_app::PlayerStatus::Playing | rv_app::PlayerStatus::Loading
        ) {
            pump.arm();
        }
        pump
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
