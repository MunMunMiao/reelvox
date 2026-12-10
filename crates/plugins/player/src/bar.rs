//! Horizontal bar archetypes: the two-row center bar and the slim single-row strip.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Rems, Styled as _, div,
    px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::{LayoutPlan, PlayerArchetype, VolumeMode};
use crate::metadata;
use crate::volume;
use crate::{
    LayoutContext, PlayerView, render_cover_slot, render_error_alert, render_stopped_label,
    render_transport_controls,
};

/// Tiered two-row left zone widths (`W < 540`, `< 720`, `< 960`, otherwise).
const LEFT_W_NARROW: Pixels = px(136.);
const LEFT_W_MID: Pixels = px(196.);
const LEFT_W_WIDE: Pixels = px(256.);
const LEFT_W_FULL: Pixels = px(300.);
/// Slim single-row left-zone ceilings (`W < 420`, `< 600`, otherwise).
const SLIM_LEFT_W_NARROW: Pixels = px(116.);
const SLIM_LEFT_W_MID: Pixels = px(168.);
const SLIM_LEFT_W_WIDE: Pixels = px(240.);
/// The center transport/progress stack never grows past this width.
const CENTER_MAX_W: Pixels = px(480.);
/// The center transport/progress stack never shrinks below this width.
const CENTER_MIN_W: Pixels = px(220.);
/// Below this width the two-row bar hides the mode/stop side buttons, so the center
/// stack can keep a narrower floor that still fits the 420px two-row minimum pane.
const BAR_SIDE_BUTTONS_MIN_W: Pixels = px(480.);
/// Narrow two-row center floor once the mode/stop side buttons are gone
/// (`20 padding + 136 left + 24 gaps + 196 center + 24 volume = 400 <= 420`).
const CENTER_MIN_NARROW_W: Pixels = px(196.);
/// The two-row left zone may give up this much width before the center keeps its floor.
const LEFT_MIN_W: Pixels = px(160.);
/// Two-row left tier breakpoints.
const LEFT_MID_MIN_W: Pixels = px(540.);
const LEFT_WIDE_MIN_W: Pixels = px(720.);
const LEFT_FULL_MIN_W: Pixels = px(960.);
/// Slim left-tier breakpoints.
const SLIM_MID_MIN_W: Pixels = px(420.);
const SLIM_WIDE_MIN_W: Pixels = px(600.);
/// Horizontal padding breakpoint shared by both bars.
const PAD_MIN_W: Pixels = px(520.);
/// Two-row center may open up to `SPACE_6` once the pane is at least this tall.
const BAR_CENTER_SPACIOUS_MIN_H: Pixels = px(80.);

pub(crate) fn render_bar(
    ctx: LayoutContext<'_>,
    cx: &mut Context<PlayerView>,
) -> gpui_kit::AnyElement {
    match ctx.plan.archetype {
        PlayerArchetype::Bar {
            two_row_center: true,
        } => render_two_row_center(ctx, cx).into_any_element(),
        _ => render_slim_single_row(ctx, cx).into_any_element(),
    }
}

fn render_two_row_center(ctx: LayoutContext<'_>, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let LayoutContext {
        pane_size,
        plan,
        display,
        progress,
        volume_slider,
        mute_tooltip_suppressed,
        volume_popover_open,
        host,
        app,
        theme,
        rem_size,
    } = ctx;
    let width = pane_size.width;
    let pad_x = if width < PAD_MIN_W {
        metrics::SPACE_10
    } else {
        metrics::SPACE_16
    };
    let left_w = if width < LEFT_MID_MIN_W {
        LEFT_W_NARROW
    } else if width < LEFT_WIDE_MIN_W {
        LEFT_W_MID
    } else if width < LEFT_FULL_MIN_W {
        LEFT_W_WIDE
    } else {
        LEFT_W_FULL
    };
    let cover = plan.cover_size;
    let effective_left_w = plan.bar_wing_width.unwrap_or(left_w);
    let info_w =
        (effective_left_w - cover.side_px() - metrics::SPACE_8.to_pixels(rem_size)).max(px(0.));
    // Operational badges live in the info column even when the spec pills moved to the
    // right zone: the long localized transcoding label would otherwise push the trailing
    // volume control past the pane edge in RU/FR/ES.
    let show_ops =
        info_w >= metadata::MIN_OP_ROW_WIDTH && metadata::has_operational_badges(display);
    let title_size = metrics::FONT_SIZE_MD;
    let info_budget = pane_size.height - metrics::SPACE_6.to_pixels(rem_size) * 2.0;
    let (tier, wrap) = metadata::fit_info(
        plan.info_tier,
        usize::from(show_ops),
        info_budget,
        title_size,
        plan.max_wrap_lines,
        rem_size,
    );

    let center_gap = two_row_center_gap(pane_size.height, plan.compact_buttons, rem_size);

    let bar = div()
        .id("player-bar-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .px(pad_x)
        .py(metrics::SPACE_6)
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_12)
        .bg(theme.bg);

    if let (true, Some(center_w), Some(wing_w)) = (
        plan.symmetric_bar,
        plan.bar_center_width,
        plan.bar_wing_width,
    ) {
        let mut left = div()
            .id("player-left")
            .test_support()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_start()
            .gap(metrics::SPACE_8)
            .child(render_cover_slot(display, cover, host, theme));
        left = attach_left_body(
            left,
            display,
            tier,
            title_size,
            wrap,
            plan.show_bitrate,
            show_ops,
            host,
            app,
            theme,
            cx,
        );

        let center = div()
            .id("player-center")
            .test_support()
            .w(center_w)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(center_gap)
            .child(two_row_transport(
                display,
                app,
                plan.compact_buttons,
                plan.show_mode_and_stop,
                theme,
                cx,
            ))
            .child(div().w_full().min_w_0().child(progress.clone()));

        let (show_specs, show_bitrate) =
            symmetric_spec_visibility(&plan, display, wing_w, rem_size);
        let mut right = div()
            .id("player-right")
            .test_support()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_end()
            .gap(metrics::SPACE_8);
        if show_specs {
            right = right.child(metadata::render_spec_badges(
                display,
                show_bitrate,
                false,
                false,
                false,
                theme,
                cx,
            ));
        }
        right = right.child(div().flex_shrink_0().child(volume_control(
            plan.volume_mode,
            display,
            volume_slider,
            volume_popover_open,
            mute_tooltip_suppressed,
            plan.inline_volume_width,
            plan.compact_buttons,
            theme,
            cx,
        )));
        bar.child(left).child(center).child(right)
    } else {
        // Narrow two-row bar (`420..720`): the right zone has no spec badges, so a
        // fixed left column plus a flexible centered slot cannot jump between states.
        let left_min = LEFT_MIN_W.min(left_w);
        let center_min_w = if width < BAR_SIDE_BUTTONS_MIN_W {
            CENTER_MIN_NARROW_W
        } else {
            CENTER_MIN_W
        };
        let mut left = div()
            .id("player-left")
            .test_support()
            .w(left_w)
            .max_w(left_w)
            .min_w(left_min)
            .flex_shrink(1.0)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .child(render_cover_slot(display, cover, host, theme));
        left = attach_left_body(
            left,
            display,
            tier,
            title_size,
            wrap,
            plan.show_bitrate,
            show_ops,
            host,
            app,
            theme,
            cx,
        );
        let center = div()
            .id("player-center")
            .test_support()
            .min_w_0()
            .max_w(CENTER_MAX_W)
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .gap(center_gap)
            .child(two_row_transport(
                display,
                app,
                plan.compact_buttons,
                plan.show_mode_and_stop,
                theme,
                cx,
            ))
            .child(div().w_full().min_w_0().child(progress.clone()));
        let center_slot = div()
            .min_w_0()
            .flex_1()
            .min_w(center_min_w)
            .flex()
            .items_center()
            .justify_center()
            .child(center);
        let right = div()
            .id("player-right")
            .test_support()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .child(volume_control(
                plan.volume_mode,
                display,
                volume_slider,
                volume_popover_open,
                mute_tooltip_suppressed,
                plan.inline_volume_width,
                plan.compact_buttons,
                theme,
                cx,
            ));
        bar.child(left).child(center_slot).child(right)
    }
}

fn render_slim_single_row(
    ctx: LayoutContext<'_>,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let LayoutContext {
        pane_size,
        plan,
        display,
        progress,
        volume_slider,
        mute_tooltip_suppressed,
        volume_popover_open,
        host,
        app,
        theme,
        rem_size,
    } = ctx;
    let width = pane_size.width;
    let pad_x = if width < PAD_MIN_W {
        metrics::SPACE_10
    } else {
        metrics::SPACE_16
    };
    let left_max_w = if width < SLIM_MID_MIN_W {
        SLIM_LEFT_W_NARROW
    } else if width < SLIM_WIDE_MIN_W {
        SLIM_LEFT_W_MID
    } else {
        SLIM_LEFT_W_WIDE
    };
    let cover = plan.cover_size;
    let info_w = left_max_w - cover.side_px() - metrics::SPACE_8.to_pixels(rem_size);
    let show_ops =
        info_w >= metadata::MIN_OP_ROW_WIDTH && metadata::has_operational_badges(display);
    let title_size = metrics::FONT_SIZE_SM;
    let info_budget = pane_size.height - metrics::SPACE_4.to_pixels(rem_size) * 2.0;
    let (tier, wrap) = metadata::fit_info(
        plan.info_tier,
        usize::from(show_ops),
        info_budget,
        title_size,
        plan.max_wrap_lines,
        rem_size,
    );

    let mut left = div()
        .id("player-left")
        .test_support()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8);
    // Wide slim bars pin the left column so `[transport + progress]` does not slide
    // when the title grows from the idle label to a long track name. Narrower slim
    // bars still shrink from content width.
    left = if width >= SLIM_WIDE_MIN_W {
        left.w(left_max_w)
            .min_w(SLIM_LEFT_W_NARROW)
            .max_w(left_max_w)
            .flex_shrink(1.0)
    } else {
        left.min_w_0().max_w(left_max_w).flex_shrink(1.0)
    };
    left = left.child(render_cover_slot(display, cover, host, theme));
    if display.has_error {
        left = left.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_error_alert(display, app, theme)),
        );
    } else if display.has_track {
        left = left.child(metadata::render_track_info(
            display,
            tier,
            title_size,
            false,
            wrap,
            false,
            plan.show_bitrate,
            show_ops,
            host,
            theme,
            cx,
        ));
    } else {
        left = left.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_stopped_label(display, false, theme, cx)),
        );
    }

    let center = div()
        .id("player-center")
        .test_support()
        .min_w_0()
        .flex_1()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .child(render_transport_controls(
            display,
            app,
            plan.compact_buttons,
            plan.show_mode_and_stop,
            theme,
            cx,
        ))
        .child(div().min_w_0().flex_1().child(progress.clone()));

    let right = div()
        .id("player-right")
        .test_support()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .child(volume_control(
            plan.volume_mode,
            display,
            volume_slider,
            volume_popover_open,
            mute_tooltip_suppressed,
            plan.inline_volume_width,
            plan.compact_buttons,
            theme,
            cx,
        ));

    div()
        .id("player-bar-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .px(pad_x)
        .py(metrics::SPACE_4)
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_10)
        .bg(theme.bg)
        .child(left)
        .child(center)
        .child(right)
}

/// Gap between transport and progress. `SPACE_6` only when the pane is tall enough that
/// the play button, the progress line and that gap still fit inside the `SPACE_6` padding.
fn two_row_center_gap(pane_height: Pixels, compact_buttons: bool, rem_size: Pixels) -> Rems {
    let inner_h = pane_height - metrics::SPACE_6.to_pixels(rem_size) * 2.0;
    let play_h = if compact_buttons {
        metrics::CONTROL_H_MD
    } else {
        metrics::CONTROL_H_LG
    };
    let needed_with_space_4 =
        (play_h + metrics::LINE_HEIGHT_XS + metrics::SPACE_4).to_pixels(rem_size);
    let needed_with_space_6 =
        (play_h + metrics::LINE_HEIGHT_XS + metrics::SPACE_6).to_pixels(rem_size);
    if pane_height >= BAR_CENTER_SPACIOUS_MIN_H && inner_h >= needed_with_space_6 {
        metrics::SPACE_6
    } else if inner_h >= needed_with_space_4 {
        metrics::SPACE_4
    } else {
        metrics::SPACE_2
    }
}

fn two_row_transport(
    display: &crate::PlayerDisplay,
    app: &std::sync::Arc<rv_app::AppService>,
    compact_buttons: bool,
    show_mode_and_stop: bool,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(render_transport_controls(
            display,
            app,
            compact_buttons,
            show_mode_and_stop,
            theme,
            cx,
        ))
}

/// Drops bitrate, then every spec pill, when this track's badges exceed the wing
/// left beside the volume control. The wing width stays `flex_1` either way, so the
/// center does not move when a badge is removed.
fn symmetric_spec_visibility(
    plan: &LayoutPlan,
    display: &crate::PlayerDisplay,
    wing_w: Pixels,
    rem_size: Pixels,
) -> (bool, bool) {
    // `MonoButtonSize::Sm` (non-compact mute) is `CONTROL_H_MD`; `MonoButtonSize::Xs` is
    // `CONTROL_H_SM`. This mirrors `layout::symmetric_bar_budget` and gates against the
    // actual track's rendered badge labels.
    let mute_btn_w = if plan.compact_buttons {
        metrics::CONTROL_H_SM
    } else {
        metrics::CONTROL_H_MD
    }
    .to_pixels(rem_size);
    let volume_w = match plan.volume_mode {
        VolumeMode::Popover => mute_btn_w,
        VolumeMode::Inline => {
            mute_btn_w
                + metrics::SPACE_4.to_pixels(rem_size)
                + plan.inline_volume_width.unwrap_or(px(0.))
        }
    };
    let available = (wing_w - volume_w - metrics::SPACE_8.to_pixels(rem_size)).max(px(0.));
    let mut show_specs = plan.right_zone_specs && display.has_track && !display.has_error;
    let mut show_bitrate = plan.show_bitrate;
    if show_specs
        && show_bitrate
        && metadata::estimate_spec_badges_width(display, true, rem_size) > available
    {
        show_bitrate = false;
    }
    if show_specs
        && metadata::estimate_spec_badges_width(display, show_bitrate, rem_size) > available
    {
        show_specs = false;
    }
    if !metadata::has_spec_badges(display, show_bitrate) {
        show_specs = false;
    }
    (show_specs, show_bitrate)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the left column body is shared by the symmetric and narrow two-row bars"
)]
fn attach_left_body<E>(
    left: E,
    display: &crate::PlayerDisplay,
    tier: crate::layout::InfoTier,
    title_size: Rems,
    wrap: usize,
    show_bitrate: bool,
    show_ops: bool,
    host: &rv_plugin_api::PluginHost,
    app: &std::sync::Arc<rv_app::AppService>,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<PlayerView>,
) -> E
where
    E: ParentElement,
{
    if display.has_error {
        left.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_error_alert(display, app, theme)),
        )
    } else if display.has_track {
        left.child(metadata::render_track_info(
            display,
            tier,
            title_size,
            false,
            wrap,
            false,
            show_bitrate,
            show_ops,
            host,
            theme,
            cx,
        ))
    } else {
        left.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_stopped_label(display, false, theme, cx)),
        )
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one shared volume dispatch for both bar stages"
)]
fn volume_control(
    mode: VolumeMode,
    display: &crate::PlayerDisplay,
    volume_slider: &gpui_kit::Entity<gpui_kit::component::slider::SliderState>,
    popover_open: bool,
    mute_tooltip_suppressed: bool,
    inline_width: Option<Pixels>,
    compact: bool,
    theme: rv_ui_kit::theme::MonoTheme,
    cx: &mut Context<PlayerView>,
) -> gpui_kit::AnyElement {
    match mode {
        VolumeMode::Inline => volume::render_inline_volume(
            display,
            volume_slider,
            mute_tooltip_suppressed,
            inline_width,
            None,
            compact,
            theme,
            cx,
        )
        .into_any_element(),
        VolumeMode::Popover => volume::render_popover_volume(
            display,
            volume_slider,
            popover_open,
            mute_tooltip_suppressed,
            compact,
            theme,
            cx,
        )
        .into_any_element(),
    }
}
