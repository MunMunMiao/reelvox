//! Horizontal bar archetypes: the two-row center bar and the slim single-row strip.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Rems, Styled as _, div,
    px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::{PlayerArchetype, VolumeMode};
use crate::metadata;
use crate::volume;
use crate::{
    LayoutContext, PlayerView, render_centered_transport, render_cover_slot, render_error_alert,
    render_stopped_label, render_transport_controls,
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
/// The center transport/progress stack floor when 5 transport buttons are visible.
const CENTER_MIN_W: Pixels = px(212.);
/// Below this width the two-row bar hides the mode/stop side buttons.
const BAR_SIDE_BUTTONS_MIN_W: Pixels = px(480.);
/// Narrow two-row center floor once the mode/stop side buttons are gone.
const CENTER_MIN_NARROW_W: Pixels = px(188.);
/// Minimum left-zone width before the center keeps its floor.
const LEFT_MIN_W: Pixels = px(112.);
/// Two-row left tier breakpoints.
const LEFT_MID_MIN_W: Pixels = px(560.);
const LEFT_WIDE_MIN_W: Pixels = px(720.);
const LEFT_FULL_MIN_W: Pixels = px(960.);
/// Slim left-tier breakpoints.
const SLIM_MID_MIN_W: Pixels = px(420.);
const SLIM_WIDE_MIN_W: Pixels = px(620.);
/// Horizontal padding breakpoint shared by both bars.
const PAD_MIN_W: Pixels = px(580.);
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
    let width = ctx.pane_size.width;
    let pad_x = if width < PAD_MIN_W {
        metrics::SPACE_10
    } else {
        metrics::SPACE_16
    };
    let outer_gap = if width < PAD_MIN_W {
        metrics::SPACE_10
    } else {
        metrics::SPACE_12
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
    let cover = ctx.plan.cover_size;
    let effective_left_w = ctx.plan.bar_wing_width.unwrap_or(left_w);
    let info_w =
        (effective_left_w - cover.side_px() - metrics::SPACE_8.to_pixels(ctx.rem_size)).max(px(0.));
    let show_ops =
        info_w >= metadata::MIN_OP_ROW_WIDTH && metadata::has_operational_badges(ctx.display);
    let title_size = metrics::FONT_SIZE_MD;
    let info_budget = ctx.pane_size.height - metrics::SPACE_6.to_pixels(ctx.rem_size) * 2.0;
    let (tier, wrap) = metadata::fit_info(
        ctx.plan.info_tier,
        usize::from(show_ops),
        info_budget,
        title_size,
        ctx.plan.max_wrap_lines,
        ctx.rem_size,
    );
    let center_gap =
        two_row_center_gap(ctx.pane_size.height, ctx.plan.compact_buttons, ctx.rem_size);
    let bar = div()
        .id("player-bar-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .px(pad_x)
        .py(metrics::SPACE_6)
        .flex_row_dir(cx)
        .items_center()
        .gap(outer_gap)
        .bg(ctx.theme.bg);

    if let (true, Some(center_w)) = (ctx.plan.symmetric_bar, ctx.plan.bar_center_width) {
        let left = attach_left_body(
            div()
                .id("player-left")
                .test_support()
                .flex_1()
                .min_w_0()
                .flex_row_dir(cx)
                .items_center()
                .justify_flex_start()
                .gap(metrics::SPACE_8)
                .child(render_cover_slot(ctx.display, cover, ctx.host, ctx.theme)),
            &ctx,
            tier,
            title_size,
            wrap,
            show_ops,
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
            .child(render_centered_transport(&ctx, cx))
            .child(div().w_full().min_w_0().child(ctx.progress.clone()));
        let right = div()
            .id("player-right")
            .test_support()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_end()
            .gap(metrics::SPACE_8)
            .child(div().flex_shrink_0().child(volume_control(&ctx, cx)));
        bar.child(left).child(center).child(right)
    } else {
        let left_min = LEFT_MIN_W.min(left_w);
        let center_min_w = if width < BAR_SIDE_BUTTONS_MIN_W {
            CENTER_MIN_NARROW_W
        } else {
            CENTER_MIN_W
        };
        let left = attach_left_body(
            div()
                .id("player-left")
                .test_support()
                .w(left_w)
                .max_w(left_w)
                .min_w(left_min)
                .flex_shrink(1.0)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(render_cover_slot(ctx.display, cover, ctx.host, ctx.theme)),
            &ctx,
            tier,
            title_size,
            wrap,
            show_ops,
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
            .child(render_centered_transport(&ctx, cx))
            .child(div().w_full().min_w_0().child(ctx.progress.clone()));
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
            .gap(metrics::SPACE_4)
            .child(volume_control(&ctx, cx));
        bar.child(left).child(center_slot).child(right)
    }
}

fn render_slim_single_row(
    ctx: LayoutContext<'_>,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let width = ctx.pane_size.width;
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
    let cover = ctx.plan.cover_size;
    let info_w = left_max_w - cover.side_px() - metrics::SPACE_8.to_pixels(ctx.rem_size);
    let show_ops =
        info_w >= metadata::MIN_OP_ROW_WIDTH && metadata::has_operational_badges(ctx.display);
    let title_size = metrics::FONT_SIZE_SM;
    let info_budget = ctx.pane_size.height - metrics::SPACE_4.to_pixels(ctx.rem_size) * 2.0;
    let (tier, wrap) = metadata::fit_info(
        ctx.plan.info_tier,
        usize::from(show_ops),
        info_budget,
        title_size,
        ctx.plan.max_wrap_lines,
        ctx.rem_size,
    );

    let mut left = div()
        .id("player-left")
        .test_support()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8);
    left = if width >= SLIM_WIDE_MIN_W {
        left.w(left_max_w)
            .min_w(SLIM_LEFT_W_NARROW)
            .max_w(left_max_w)
            .flex_shrink(1.0)
    } else {
        left.min_w_0().max_w(left_max_w).flex_shrink(1.0)
    };
    let left = attach_left_body(
        left.child(render_cover_slot(ctx.display, cover, ctx.host, ctx.theme)),
        &ctx,
        tier,
        title_size,
        wrap,
        show_ops,
        cx,
    );

    let center = div()
        .id("player-center")
        .test_support()
        .min_w_0()
        .flex_1()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .child(render_transport_controls(
            ctx.display,
            ctx.app,
            ctx.plan.compact_buttons,
            ctx.plan.show_mode_and_stop,
            ctx.theme,
            cx,
        ))
        .child(div().min_w_0().flex_1().child(ctx.progress.clone()));

    let right = div()
        .id("player-right")
        .test_support()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .child(volume_control(&ctx, cx));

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
        .bg(ctx.theme.bg)
        .child(left)
        .child(center)
        .child(right)
}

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

fn attach_left_body<E: ParentElement>(
    left: E,
    ctx: &LayoutContext<'_>,
    tier: crate::layout::InfoTier,
    title_size: Rems,
    wrap: usize,
    show_ops: bool,
    cx: &mut Context<PlayerView>,
) -> E {
    if ctx.display.has_error {
        left.child(div().min_w_0().flex_1().child(render_error_alert(
            ctx.display,
            ctx.app,
            ctx.theme,
        )))
    } else if ctx.display.has_track {
        left.child(metadata::render_track_info(
            ctx.display,
            tier,
            title_size,
            false,
            wrap,
            show_ops,
            ctx.theme,
            cx,
        ))
    } else {
        left.child(div().min_w_0().flex_1().child(render_stopped_label(
            ctx.display,
            false,
            ctx.theme,
            cx,
        )))
    }
}

fn volume_control(ctx: &LayoutContext<'_>, cx: &mut Context<PlayerView>) -> gpui_kit::AnyElement {
    match ctx.plan.volume_mode {
        VolumeMode::Inline => volume::render_inline_volume(
            ctx.display,
            ctx.volume_slider,
            ctx.volume_dragging,
            ctx.mute_tooltip_suppressed,
            ctx.plan.inline_volume_width,
            None,
            ctx.plan.compact_buttons,
            ctx.theme,
            cx,
        ),
        VolumeMode::Popover => volume::render_popover_volume(
            ctx.display,
            ctx.volume_slider,
            ctx.volume_popover_open,
            ctx.mute_tooltip_suppressed,
            ctx.plan.compact_buttons,
            ctx.theme,
            cx,
        )
        .into_any_element(),
    }
}
