//! Vertical deck-card archetype (`H >= 220`, not a landscape split).

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, Styled as _,
    div, px,
};
use rv_ui_kit::theme::metrics;

use crate::{
    LayoutContext, PlayerView, fit_deck_info, render_centered_bottom_volume,
    render_centered_transport, render_cover_slot, render_info_body,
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
    let tight = ctx.plan.compact_buttons;
    let pad = if tight {
        metrics::SPACE_8
    } else if ctx.pane_size.height < PAD_WIDE_MIN_H {
        metrics::SPACE_12
    } else {
        metrics::SPACE_16
    };
    let pad_px = pad.to_pixels(ctx.rem_size);
    let transport_h = if tight {
        metrics::CONTROL_H_MD
    } else {
        metrics::CONTROL_H_LG
    }
    .to_pixels(ctx.rem_size);
    let volume_h = if tight {
        metrics::CONTROL_H_SM
    } else {
        metrics::CONTROL_H_MD
    }
    .to_pixels(ctx.rem_size);
    let progress_h = (metrics::CONTROL_H_SM + metrics::SPACE_2 + metrics::LINE_HEIGHT_XS)
        .to_pixels(ctx.rem_size);
    let deck_gap = metrics::SPACE_6;
    let deck_h = progress_h
        + transport_h
        + volume_h
        + if ctx.display.volume_locked {
            crate::volume::locked_bottom_extra_height(ctx.rem_size)
        } else {
            px(0.)
        }
        + deck_gap.to_pixels(ctx.rem_size) * 2.0;
    let root_gap = metrics::SPACE_6;
    let hero_h = ctx.pane_size.height - pad_px * 2.0 - deck_h - root_gap.to_pixels(ctx.rem_size);
    let info_budget =
        (hero_h - ctx.plan.cover_size.side_px() - metrics::SPACE_6.to_pixels(ctx.rem_size))
            .max(px(0.));
    let info_w = (ctx.pane_size.width - pad_px * 2.0).min(DECK_MAX_W);
    let title_size = title_size(ctx.plan.cover_size.side_px(), tight);
    let info = fit_deck_info(
        ctx.display,
        &ctx.plan,
        info_w,
        info_budget,
        title_size,
        false,
        ctx.rem_size,
    );

    let hero_info = div()
        .w_full()
        .min_w_0()
        .max_w(DECK_MAX_W)
        .child(render_info_body(&ctx, info, title_size, true, cx));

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
        .bg(ctx.theme.bg)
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
                .child(render_cover_slot(
                    ctx.display,
                    ctx.plan.cover_size,
                    ctx.host,
                    ctx.theme,
                ))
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
                .child(div().w_full().min_w_0().child(ctx.progress.clone()))
                .child(render_centered_transport(&ctx, cx))
                .child(render_centered_bottom_volume(&ctx, VOLUME_MAX_W, tight, cx)),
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
