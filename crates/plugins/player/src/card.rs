//! Vertical deck-card archetype (`H >= 220`, not a landscape split).

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, Styled as _,
    div, px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::InfoTier;
use crate::metadata;
use crate::volume;
use crate::{
    LayoutContext, PlayerView, render_cover_slot, render_error_alert, render_stopped_label,
    render_transport_controls,
};

/// Deck ceiling: the info and control columns never grow past this.
const DECK_MAX_W: Pixels = px(420.);
/// Dedicated bottom volume row ceiling.
const VOLUME_MAX_W: Pixels = px(220.);
/// Wide padding minimum height.
const PAD_WIDE_MIN_H: Pixels = px(360.);
/// Cover side that unlocks the large title step.
const LARGE_TITLE_COVER: Pixels = px(180.);

pub(crate) fn render_card(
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
        volume_popover_open: _,
        host,
        app,
        theme,
        rem_size,
    } = ctx;
    let tight = plan.compact_buttons;
    let pad = if tight {
        metrics::SPACE_8
    } else if pane_size.height < PAD_WIDE_MIN_H {
        metrics::SPACE_12
    } else {
        metrics::SPACE_16
    };
    let pad_px = pad.to_pixels(rem_size);
    let transport_h = if tight {
        metrics::CONTROL_H_MD
    } else {
        metrics::CONTROL_H_LG
    }
    .to_pixels(rem_size);
    let volume_h = if tight {
        metrics::CONTROL_H_SM
    } else {
        metrics::CONTROL_H_MD
    }
    .to_pixels(rem_size);
    let progress_h =
        (metrics::CONTROL_H_SM + metrics::SPACE_2 + metrics::LINE_HEIGHT_XS).to_pixels(rem_size);
    let deck_gap = metrics::SPACE_6;
    let deck_gap_px = deck_gap.to_pixels(rem_size);
    let deck_h = progress_h + transport_h + volume_h + deck_gap_px * 2.0;
    let root_gap = metrics::SPACE_6;
    let root_gap_px = root_gap.to_pixels(rem_size);
    let hero_h = pane_size.height - pad_px * 2.0 - deck_h - root_gap_px;
    let info_budget =
        (hero_h - plan.cover_size.side_px() - metrics::SPACE_6.to_pixels(rem_size)).max(px(0.));
    let info_w = (pane_size.width - pad_px * 2.0).min(DECK_MAX_W);
    let specs_here = plan.info_tier == InfoTier::FullWithSpecs;
    let ops_fit = info_w >= metadata::MIN_OP_ROW_WIDTH && metadata::has_operational_badges(display);
    let badge_rows = if specs_here {
        metadata::estimate_spec_badge_rows(display, plan.show_bitrate, info_w, rem_size)
    } else {
        usize::from(ops_fit)
    };
    let title_size = title_size(plan.cover_size.side_px(), tight);
    let (tier, wrap) = metadata::fit_info(
        plan.info_tier,
        badge_rows,
        info_budget,
        title_size,
        plan.max_wrap_lines,
        rem_size,
    );
    let show_specs_here = tier == InfoTier::FullWithSpecs;
    let show_op_inline = ops_fit && !show_specs_here;

    let mut hero_info = div().w_full().min_w_0().max_w(DECK_MAX_W);
    if display.has_error {
        hero_info = hero_info.child(render_error_alert(display, app, theme));
    } else if display.has_track {
        hero_info = hero_info.child(metadata::render_track_info(
            display,
            tier,
            title_size,
            true,
            wrap,
            show_specs_here,
            plan.show_bitrate,
            show_op_inline,
            host,
            theme,
            cx,
        ));
    } else {
        hero_info = hero_info.child(render_stopped_label(display, true, theme, cx));
    }

    div()
        .id("player-card-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .p(pad)
        .flex()
        .flex_col()
        .items_center()
        .gap(root_gap)
        .bg(theme.bg)
        .child(
            div()
                .id("player-hero")
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics::SPACE_6)
                .child(render_cover_slot(display, plan.cover_size, host, theme))
                .child(hero_info),
        )
        .child(
            div()
                .w_full()
                .max_w(DECK_MAX_W)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(deck_gap)
                .child(div().w_full().min_w_0().child(progress.clone()))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(render_transport_controls(
                            display,
                            app,
                            plan.compact_buttons,
                            plan.show_mode_and_stop,
                            theme,
                            cx,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(volume::render_inline_volume(
                            display,
                            volume_slider,
                            mute_tooltip_suppressed,
                            None,
                            Some(VOLUME_MAX_W),
                            plan.compact_buttons,
                            theme,
                            cx,
                        )),
                ),
        )
}

fn title_size(cover: Pixels, tight: bool) -> Rems {
    if cover >= LARGE_TITLE_COVER {
        metrics::FONT_SIZE_LG
    } else if tight {
        metrics::FONT_SIZE_SM
    } else {
        metrics::FONT_SIZE_MD
    }
}
