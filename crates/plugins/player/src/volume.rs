//! Inline restrained volume control and tight-space `AnchoredPopover` volume popup.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::component::slider::SliderState;
use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use rv_ui_kit::components::{
    AnchoredPopover, MonoButton, MonoButtonSize, MonoButtonVariant, PopoverAlign,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::{PlayerDisplay, PlayerView};

/// Narrowest the inline slider may shrink before the caller should pick the popover.
const VOLUME_SLIDER_MIN_W: Pixels = px(56.);
/// Fixed width of the tight-space popover row.
const POPOVER_VOLUME_WIDTH: Pixels = px(152.);

/// `(short_text, aria_label)` for the drag-only readout; muted and silent both read "Muted".
pub(crate) fn format_volume_badge(display: &PlayerDisplay) -> (SharedString, SharedString) {
    let percent = (display.volume_gain * 100.0).round() as i64;
    if display.muted || percent <= 0 {
        let muted = SharedString::from(rv_i18n::t(display.locale, "player.volume.muted"));
        (muted.clone(), muted)
    } else {
        (
            SharedString::from(format!("{percent}%")),
            SharedString::from(format!(
                "{}: {percent}%",
                rv_i18n::t(display.locale, "player.volume")
            )),
        )
    }
}

/// `[Mute] + [TrackSlider]` with no permanent percentage label; the readout only
/// surfaces while the slider is dragged or keyboard-focused.
pub(crate) fn render_inline_volume(
    display: &PlayerDisplay,
    volume_slider: &Entity<SliderState>,
    mute_tooltip_suppressed: bool,
    slider_width: Option<Pixels>,
    max_width: Option<Pixels>,
    compact_button: bool,
    theme: MonoTheme,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let (short_text, aria_label) = format_volume_badge(display);
    let mut slider = crate::build_volume_slider(display, volume_slider, slider_width, theme, cx)
        .drag_badge("player-volume-drag-readout", short_text, aria_label);
    if slider_width.is_none() {
        slider = slider.flex_1().min_width(VOLUME_SLIDER_MIN_W);
    }

    div()
        .id("player-volume-inline")
        .test_support()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .when_some(max_width, |this, max| this.w_full().max_w(max))
        .child(volume_mute_button(
            display,
            mute_tooltip_suppressed,
            compact_button,
            theme,
            cx,
        ))
        .child(slider)
}

/// Speaker trigger that opens the tight-space popover holding
/// `[Mute] + [TrackSlider]` in one compact row.
pub(crate) fn render_popover_volume(
    display: &PlayerDisplay,
    volume_slider: &Entity<SliderState>,
    popover_open: bool,
    mute_tooltip_suppressed: bool,
    compact_button: bool,
    theme: MonoTheme,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let (short_text, aria_label) = format_volume_badge(display);
    let label = rv_i18n::t(display.locale, "player.volume");
    let view = cx.entity();
    let trigger = MonoButton::icon_only(
        "player-volume-trigger",
        crate::volume_icon(display.muted, display.volume_gain),
        label,
    )
    .variant(MonoButtonVariant::Ghost)
    .size(if compact_button {
        MonoButtonSize::Xs
    } else {
        MonoButtonSize::Sm
    })
    .tooltip(true)
    .focus_ring()
    .active_toggle(display.muted || popover_open)
    // Controlled popover: the trigger press is the single open-state toggle.
    .on_press(move |_, cx| {
        view.update(cx, |this, cx| {
            this.set_volume_popover_open(!popover_open, cx);
        });
    })
    .build_base(&theme)
    .aria_expanded(popover_open);

    let slider = crate::build_volume_slider(display, volume_slider, None, theme, cx)
        .flex_1()
        .drag_badge("player-volume-drag-readout", short_text, aria_label);

    let row = div()
        .id("player-volume-popover-row")
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .w(POPOVER_VOLUME_WIDTH)
        .px(metrics::SPACE_8)
        .py(metrics::SPACE_6)
        .child(volume_mute_button(
            display,
            mute_tooltip_suppressed,
            compact_button,
            theme,
            cx,
        ))
        .child(slider);

    let view = cx.entity();
    AnchoredPopover::new("player-volume-popover", theme)
        .accessibility_label(rv_i18n::t(display.locale, "player.volume"))
        .open(popover_open)
        .trigger(trigger)
        .prefer_above(true)
        .align(PopoverAlign::End)
        .scrollable(false)
        .toggle_on_trigger(false)
        .on_open_change(move |open, _, cx| {
            view.update(cx, |this, cx| this.set_volume_popover_open(open, cx));
        })
        .child(row)
}

fn volume_mute_button(
    display: &PlayerDisplay,
    suppress_tooltip: bool,
    compact_button: bool,
    theme: MonoTheme,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let mute_key = if display.muted {
        "player.unmute"
    } else {
        "player.mute"
    };
    let label = rv_i18n::t(display.locale, mute_key);
    let view = cx.entity();
    let button = MonoButton::icon_only(
        "player-mute",
        crate::volume_icon(display.muted, display.volume_gain),
        label,
    )
    .variant(MonoButtonVariant::Ghost)
    .size(if compact_button {
        MonoButtonSize::Xs
    } else {
        MonoButtonSize::Sm
    })
    .tooltip(!suppress_tooltip)
    .focus_ring()
    .active_toggle(display.muted)
    .on_press(move |_, cx| {
        view.update(cx, |this, cx| this.on_mute_clicked(cx));
    })
    .build_base(&theme);

    div()
        .id("player-volume-mute-wrap")
        .on_hover(cx.listener(|this, _hovered: &bool, _, cx| {
            this.clear_mute_tooltip_suppression(cx);
        }))
        .child(button)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlayerDisplay, metadata};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyElement, AppContext as _, Render, TestAppContext, Window};
    use rv_audio::PlayerStatus;
    use rv_core::{Locale, PlaybackMode};
    use std::sync::Arc;

    /// Centered 360 px column, mirroring the `items_center()` layouts that exposed
    /// the shrink-wrap bug.
    struct InlineVolumeHarness {
        view: Entity<PlayerView>,
    }

    impl Render for InlineVolumeHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = self.view.clone();
            let inline: AnyElement = view.update(cx, |view, cx| {
                let display = crate::build_display(view, true, cx);
                let theme = view.host.services().theme(cx);
                render_inline_volume(
                    &display,
                    &view.volume,
                    false,
                    None,
                    Some(px(220.)),
                    false,
                    theme,
                    cx,
                )
                .into_any_element()
            });
            div()
                .id("inline-volume-test-column")
                .w(px(360.))
                .h(px(120.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(inline)
        }
    }

    fn display(muted: bool, volume_gain: f64) -> PlayerDisplay {
        PlayerDisplay {
            track_id: None,
            status: PlayerStatus::Idle,
            has_track: false,
            has_queue: false,
            playing: false,
            has_error: false,
            error_message: String::new(),
            title: String::new(),
            artist: String::new(),
            album: None,
            year: None,
            subtitle: String::new(),
            stopped_label: String::new(),
            transcode_badge: None,
            audio_specs: metadata::AudioSpecs::default(),
            has_cover: false,
            cover_image: None,
            lightbox_label: String::new(),
            dismiss_label: String::new(),
            mode: PlaybackMode::Sequential,
            volume_gain,
            muted,
            active_worklist_id: None,
            rtl: false,
            locale: Locale::EnUs,
        }
    }

    #[test]
    fn format_volume_badge_formats_active_and_muted_states() {
        let (short, aria) = format_volume_badge(&display(false, 0.75));
        assert_eq!(short.to_string(), "75%");
        assert_eq!(aria.to_string(), "Volume: 75%");

        let muted = rv_i18n::t(Locale::EnUs, "player.volume.muted");
        for display in [display(true, 0.75), display(false, 0.0)] {
            let (short, aria) = format_volume_badge(&display);
            assert_eq!(short.to_string(), muted);
            assert_eq!(aria.to_string(), muted);
        }
    }

    #[test]
    fn format_volume_badge_rounds_gain_to_whole_percent() {
        let (short, aria) = format_volume_badge(&display(false, 0.456));
        assert_eq!(short.to_string(), "46%");
        assert_eq!(aria.to_string(), "Volume: 46%");

        // A gain that rounds to 0% reads as the localized muted label, never `0%`.
        let muted = rv_i18n::t(Locale::EnUs, "player.volume.muted");
        let (short, aria) = format_volume_badge(&display(false, 0.004));
        assert_eq!(short.to_string(), muted);
        assert_eq!(aria.to_string(), muted);
    }

    #[test]
    fn tight_popover_geometry_matches_the_spec() {
        assert_eq!(VOLUME_SLIDER_MIN_W, px(56.));
        assert_eq!(POPOVER_VOLUME_WIDTH, px(152.));
    }

    #[gpui_kit::test]
    async fn inline_volume_expands_to_max_width_inside_a_centered_column(cx: &mut TestAppContext) {
        let (dir, runtime) = crate::tests::init_runtime(cx);
        let app = Arc::new(
            rv_app::AppService::open(rv_app::AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app"),
        );
        let (_host, _player_window, view) = crate::tests::open_player_window(
            Arc::clone(&app),
            runtime,
            gpui_kit::size(px(960.), px(72.)),
            cx,
        );
        let window = cx.open_window(gpui_kit::size(px(360.), px(120.)), |_, _| {
            InlineVolumeHarness { view }
        });
        cx.run_until_parked();
        let width = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find("player-volume-inline").bounds().size.width
            })
            .expect("render inline volume");
        assert_eq!(width, px(220.));
    }
}
