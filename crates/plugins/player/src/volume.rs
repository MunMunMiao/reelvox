//! Graphite volume control, `0 dBFS` lock UX, and tight-space upward `AnchoredPopover` volume popup.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use rv_components::{
    AnchoredPopover, BadgeVariant, ControlSize, MonoButton, MonoButtonVariant, PopoverAlign,
    SliderState, StatusBadge, SurfaceCard, TrackSlider, TrackSliderTone, build_shell_tooltip,
};
use rv_core::{BitPerfectLockReason, Locale};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::{PlayerDisplay, PlayerView};

#[cfg(test)]
const INLINE_VOLUME_SLIDER_W: Pixels = px(88.);
/// Compact inline slider width used when buttons are compact (`< 580px`) so the recessed
/// volume pill + live readout fit inside the narrow `520px` bar wing without clipping.
const VOLUME_SLIDER_COMPACT_W: Pixels = px(72.);
/// Narrowest the inline slider may shrink before collapsing or when locked.
const VOLUME_SLIDER_MIN_W: Pixels = px(56.);
/// Minimum width reserved for the tabular numeric volume percentage readout (`0%`–`100%`).
pub(crate) const VOLUME_READOUT_MIN_W: Pixels = px(30.);
/// Fixed width of the upward tight-space volume popover.
const POPOVER_VOLUME_WIDTH: Pixels = px(164.);
/// Width of the locked volume popover so `0 dBFS` and the lock badge stay unclipped.
const LOCKED_POPOVER_MIN_WIDTH: Pixels = px(208.);
/// Visible readout shown next to the slider while hardware volume is fixed at 0 dBFS.
const LOCKED_VOLUME_VALUE_TEXT: &str = "0 dBFS";

pub(crate) fn build_volume_slider(
    display: &PlayerDisplay,
    volume_slider: &Entity<SliderState>,
    width: Option<Pixels>,
    theme: MonoTheme,
    _cx: &App,
) -> TrackSlider {
    let label = rv_i18n::t(display.locale, "player.volume");
    let slider = TrackSlider::new("player-volume", volume_slider, label, theme)
        .tone(TrackSliderTone::Volume)
        .locked_zero_dbfs(display.volume_locked)
        .disabled(display.volume_locked);
    if let Some(width) = width {
        slider.width(width)
    } else {
        slider
    }
}

pub(crate) fn volume_icon(muted: bool, volume_gain: f64) -> IconName {
    if muted || volume_gain <= 0.0 {
        IconName::VolumeX
    } else {
        IconName::Volume2
    }
}

pub(crate) fn locked_bottom_extra_height(rem_size: Pixels) -> Pixels {
    (metrics::CONTROL_H_XS + metrics::SPACE_4).to_pixels(rem_size)
}

pub(crate) fn volume_lock_tooltip(
    locale: Locale,
    reason: Option<BitPerfectLockReason>,
) -> &'static str {
    let key = match reason {
        Some(BitPerfectLockReason::NativeDsd) => "player.volumeLockedTooltip.nativeDsd",
        Some(BitPerfectLockReason::DsdDop) => "player.volumeLockedTooltip.dsdDop",
        Some(BitPerfectLockReason::MqaPassthrough) => "player.volumeLockedTooltip.mqaPassthrough",
        Some(BitPerfectLockReason::FixedZeroDbfs) => "player.volumeLockedTooltip.fixedZeroDbfs",
        Some(BitPerfectLockReason::HardwareVolumeUnsupported) => {
            "player.volumeLockedTooltip.hardwareVolumeUnsupported"
        }
        Some(BitPerfectLockReason::UserExclusiveBitPerfect) | None => {
            "player.volumeLockedTooltip.userExclusiveBitPerfect"
        }
    };
    rv_i18n::t(locale, key)
}

fn render_locked_volume_value(theme: MonoTheme, cx: &App) -> impl IntoElement {
    let text = SharedString::from(LOCKED_VOLUME_VALUE_TEXT);
    div()
        .id("player-volume-lock-value")
        .test_support()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_family(mono_font_family(cx))
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .child(text.clone().test_text(text))
}

fn render_live_volume_readout(
    display: &PlayerDisplay,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let percent = (display.volume_gain * 100.0).round() as i64;
    let is_muted = display.muted || percent <= 0;
    let text = if is_muted {
        SharedString::from(rv_i18n::t(display.locale, "player.volume.muted"))
    } else {
        SharedString::from(format!("{percent}%"))
    };
    let color = if is_muted { theme.err } else { theme.fg_2 };
    div()
        .id("player-volume-percent")
        .test_support()
        .flex_shrink_0()
        .when(!is_muted, |this| {
            this.min_w(VOLUME_READOUT_MIN_W).text_end(cx)
        })
        .whitespace_nowrap()
        .font_family(mono_font_family(cx))
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(color)
        .child(text.clone().test_text(text))
}

fn render_volume_lock_badge(display: &PlayerDisplay, theme: MonoTheme) -> impl IntoElement {
    let label = rv_i18n::t(display.locale, "player.volumeLocked");
    let tooltip = SharedString::from(volume_lock_tooltip(
        display.locale,
        display.volume_lock_reason,
    ));
    div()
        .id("player-volume-lock-badge")
        .test_support()
        .flex_shrink_0()
        .aria_label(SharedString::from(label))
        .aria_description(tooltip.clone())
        .tooltip(move |_window, cx| build_shell_tooltip(tooltip.clone(), cx))
        .child(
            StatusBadge::new(
                "player-volume-lock-badge-pill",
                label,
                BadgeVariant::Ok,
                theme,
            )
            .dot(true),
        )
}

/// `(short_text, aria_label)` for hover/drag readout; muted and silent both read "Muted".
pub(crate) fn format_volume_badge(display: &PlayerDisplay) -> (SharedString, SharedString) {
    if display.volume_locked {
        let short = SharedString::from(LOCKED_VOLUME_VALUE_TEXT);
        let aria = SharedString::from(format!(
            "{}: {LOCKED_VOLUME_VALUE_TEXT}",
            rv_i18n::t(display.locale, "player.volume")
        ));
        return (short, aria);
    }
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

/// Recessed pill container (`bg_subtle` rounded pill with subtle hairline border) holding
/// `[Mute] + [Graphite TrackSlider] + [Live Tabular Percentage / Muted / 0 dBFS]`.
#[expect(
    clippy::too_many_arguments,
    reason = "inline volume serves horizontal bars, split headers, and bottom deck rows"
)]
pub(crate) fn render_inline_volume(
    display: &PlayerDisplay,
    volume_slider: &Entity<SliderState>,
    volume_dragging: bool,
    mute_tooltip_suppressed: bool,
    slider_width: Option<Pixels>,
    max_width: Option<Pixels>,
    compact_button: bool,
    theme: MonoTheme,
    cx: &mut Context<PlayerView>,
) -> AnyElement {
    let (short_text, aria_label) = format_volume_badge(display);
    let hover_text = short_text.clone();
    let effective_slider_width = if display.volume_locked {
        slider_width.map(|w| w.min(VOLUME_SLIDER_MIN_W))
    } else if compact_button {
        slider_width.map(|w| w.min(VOLUME_SLIDER_COMPACT_W))
    } else {
        slider_width
    };
    let mut slider = build_volume_slider(display, volume_slider, effective_slider_width, theme, cx)
        .drag_badge("player-volume-drag-readout", short_text, aria_label);
    if effective_slider_width.is_none() {
        slider = slider.flex_1().min_width(VOLUME_SLIDER_MIN_W);
    }
    let slider_slot = div()
        .id("player-volume-hover-wrap")
        .when(effective_slider_width.is_none(), |el| el.flex_1().min_w_0())
        .when(effective_slider_width.is_some(), |el| el.flex_shrink_0())
        .when(!display.volume_locked && !volume_dragging, |el| {
            el.tooltip(move |_window, cx| build_shell_tooltip(hover_text.clone(), cx))
        })
        .child(slider)
        .into_any_element();

    let mute_button = volume_mute_button(display, mute_tooltip_suppressed, true, theme, cx);
    let pill_pad_x = if compact_button {
        metrics::SPACE_4
    } else {
        metrics::SPACE_6
    };

    if display.volume_locked {
        let locked_pill = SurfaceCard::recessed(theme)
            .id("player-volume-pill")
            .rounded(metrics::RADIUS_FULL)
            .min_w_0()
            .when(max_width.is_some(), |this| this.w_full())
            .px(pill_pad_x)
            .py(metrics::SPACE_0)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .child(mute_button)
            .child(slider_slot)
            .child(render_locked_volume_value(theme, cx));

        if let Some(max) = max_width {
            return div()
                .id("player-volume-inline")
                .test_support()
                .w_full()
                .max_w(max)
                .min_w_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics::SPACE_4)
                .child(locked_pill)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(metrics::SPACE_4)
                        .child(render_volume_lock_badge(display, theme)),
                )
                .into_any_element();
        }

        return div()
            .id("player-volume-inline")
            .test_support()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .child(locked_pill)
            .child(render_volume_lock_badge(display, theme))
            .into_any_element();
    }

    SurfaceCard::recessed(theme)
        .id("player-volume-inline")
        .rounded(metrics::RADIUS_FULL)
        .min_w_0()
        .when_some(max_width, |this, max| this.w_full().max_w(max))
        .px(pill_pad_x)
        .py(metrics::SPACE_0)
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .child(mute_button)
        .child(slider_slot)
        .child(render_live_volume_readout(display, theme, cx))
        .into_any_element()
}

/// Speaker trigger (`< 520px` narrow layout) that opens an upward vertical `AnchoredPopover`
/// holding the graphite volume slider, mute toggle, and percentage / `0 dBFS` lock readout.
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
    let readout_text = short_text.clone();
    let label = rv_i18n::t(display.locale, "player.volume");
    let view = cx.entity();
    let trigger = MonoButton::icon_only(
        "player-volume-trigger",
        volume_icon(display.muted, display.volume_gain),
        label,
    )
    .variant(MonoButtonVariant::Ghost)
    .size(if compact_button {
        ControlSize::Compact
    } else {
        ControlSize::Default
    })
    .tooltip(true)
    .focus_ring()
    .active_toggle(display.muted || popover_open)
    .theme(theme)
    .aria_expanded(popover_open)
    .on_press(move |_, cx| {
        view.update(cx, |this, cx| {
            this.set_volume_popover_open(!popover_open, cx);
        });
    });

    let slider = build_volume_slider(display, volume_slider, None, theme, cx)
        .flex_1()
        .drag_badge("player-volume-drag-readout", short_text, aria_label);

    let slider_row = div()
        .id("player-volume-popover-row")
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .child(volume_mute_button(
            display,
            mute_tooltip_suppressed,
            compact_button,
            theme,
            cx,
        ))
        .child(slider);

    let header_row = div()
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_4)
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(SharedString::from(label)),
        )
        .child(
            div()
                .id("player-volume-popover-readout")
                .test_support()
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(readout_text),
        );

    let body = if display.volume_locked {
        div()
            .min_w(LOCKED_POPOVER_MIN_WIDTH)
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_6)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(header_row)
            .child(slider_row)
            .child(
                div()
                    .w_full()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_4)
                    .child(render_locked_volume_value(theme, cx))
                    .child(render_volume_lock_badge(display, theme)),
            )
    } else {
        div()
            .w(POPOVER_VOLUME_WIDTH)
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_6)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(header_row)
            .child(slider_row)
    };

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
        .child(body)
}

fn volume_mute_button(
    display: &PlayerDisplay,
    suppress_tooltip: bool,
    compact_button: bool,
    theme: MonoTheme,
    cx: &mut Context<PlayerView>,
) -> AnyElement {
    let mute_key = if display.muted {
        "player.unmute"
    } else {
        "player.mute"
    };
    let label = rv_i18n::t(display.locale, mute_key);
    let view = cx.entity();
    let button = MonoButton::icon_only(
        "player-mute",
        volume_icon(display.muted, display.volume_gain),
        label,
    )
    .variant(MonoButtonVariant::Ghost)
    .size(if compact_button {
        ControlSize::Compact
    } else {
        ControlSize::Default
    })
    .tooltip(!suppress_tooltip)
    .focus_ring()
    .active_toggle(display.muted)
    .theme(theme)
    .disabled(display.volume_locked)
    .on_press(move |_, cx| {
        view.update(cx, |this, cx| this.on_mute_clicked(cx));
    });

    div()
        .id("player-volume-mute-wrap")
        .flex()
        .items_center()
        .justify_center()
        .on_hover(cx.listener(|this, _hovered: &bool, _, cx| {
            this.clear_mute_tooltip_suppression(cx);
        }))
        .child(button)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PlayerDisplay;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AnyElement, AppContext as _, Render, TestAppContext, Window};
    use rv_audio::PlayerStatus;
    use rv_core::{Locale, PlaybackMode};
    use std::sync::Arc;

    struct InlineVolumeHarness {
        view: Entity<PlayerView>,
    }

    impl Render for InlineVolumeHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = self.view.clone();
            let inline: AnyElement = view.update(cx, |view, cx| {
                let display = crate::build_display(view, 512, cx);
                let theme = view.host.services().theme(cx);
                render_inline_volume(
                    &display,
                    &view.volume,
                    false,
                    false,
                    None,
                    Some(px(220.)),
                    false,
                    theme,
                    cx,
                )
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
            loading_badge: None,
            is_cue: false,
            has_cover: false,
            cover_image: None,
            cover_focus: None,
            lightbox_label: String::new(),
            dismiss_label: String::new(),
            mode: PlaybackMode::Sequential,
            volume_gain,
            muted,
            volume_locked: false,
            volume_lock_reason: None,
            rtl: false,
            locale: Locale::EnUs,
        }
    }

    #[test]
    fn format_volume_badge_formats_active_muted_and_locked_states() {
        let (short, aria) = format_volume_badge(&display(false, 0.75));
        assert_eq!(short.to_string(), "75%");
        assert_eq!(aria.to_string(), "Volume: 75%");

        let muted = rv_i18n::t(Locale::EnUs, "player.volume.muted");
        for d in [display(true, 0.75), display(false, 0.0)] {
            let (short, aria) = format_volume_badge(&d);
            assert_eq!(short.to_string(), muted);
            assert_eq!(aria.to_string(), muted);
        }

        let mut locked = display(true, 0.25);
        locked.volume_locked = true;
        locked.volume_lock_reason = Some(BitPerfectLockReason::NativeDsd);
        let (short, aria) = format_volume_badge(&locked);
        assert_eq!(short.to_string(), "0 dBFS");
        assert_eq!(aria.to_string(), "Volume: 0 dBFS");

        for (reason, key) in [
            (
                BitPerfectLockReason::NativeDsd,
                "player.volumeLockedTooltip.nativeDsd",
            ),
            (
                BitPerfectLockReason::DsdDop,
                "player.volumeLockedTooltip.dsdDop",
            ),
            (
                BitPerfectLockReason::MqaPassthrough,
                "player.volumeLockedTooltip.mqaPassthrough",
            ),
            (
                BitPerfectLockReason::UserExclusiveBitPerfect,
                "player.volumeLockedTooltip.userExclusiveBitPerfect",
            ),
            (
                BitPerfectLockReason::FixedZeroDbfs,
                "player.volumeLockedTooltip.fixedZeroDbfs",
            ),
            (
                BitPerfectLockReason::HardwareVolumeUnsupported,
                "player.volumeLockedTooltip.hardwareVolumeUnsupported",
            ),
        ] {
            assert_eq!(
                volume_lock_tooltip(Locale::EnUs, Some(reason)),
                rv_i18n::t(Locale::EnUs, key)
            );
        }
    }

    #[test]
    fn format_volume_badge_rounds_gain_to_whole_percent() {
        let (short, aria) = format_volume_badge(&display(false, 0.456));
        assert_eq!(short.to_string(), "46%");
        assert_eq!(aria.to_string(), "Volume: 46%");

        let muted = rv_i18n::t(Locale::EnUs, "player.volume.muted");
        let (short, aria) = format_volume_badge(&display(false, 0.004));
        assert_eq!(short.to_string(), muted);
        assert_eq!(aria.to_string(), muted);
    }

    #[test]
    fn volume_geometry_constants_match_v2_spec() {
        assert_eq!(INLINE_VOLUME_SLIDER_W, px(88.));
        assert_eq!(VOLUME_SLIDER_MIN_W, px(56.));
        assert_eq!(POPOVER_VOLUME_WIDTH, px(164.));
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
