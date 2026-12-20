//! iOS square-widget archetype (`124 <= H < 320`, square-ish panes).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, Styled as _,
    div, prelude::FluentBuilder as _, px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::VolumePlacement;
use crate::volume;
use crate::{
    BOTTOM_VOLUME_MAX_W, LayoutContext, POPOVER_TRIGGER_W, PlayerView, compute_deck_budget,
    fit_deck_info, render_centered_bottom_volume, render_centered_transport, render_cover_slot,
    render_info_body,
};

/// Centered square deck ceiling.
const SQUARE_DECK_MAX_W: Pixels = px(420.);
/// Header gap between the cover, info and popover trigger.
const HEADER_GAP: Rems = metrics::SPACE_8;

pub(crate) fn render_square_widget(
    ctx: LayoutContext<'_>,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let pad = metrics::SPACE_8;
    let pad_px = pad.to_pixels(ctx.rem_size);
    let budget = compute_deck_budget(
        ctx.pane_size.height,
        pad,
        &ctx.plan,
        ctx.display.volume_locked,
        ctx.rem_size,
    );
    let popover_in_header = ctx.plan.volume_placement == VolumePlacement::Popover;
    let deck_w = ctx.pane_size.width.min(SQUARE_DECK_MAX_W);
    let trigger_w = if popover_in_header {
        POPOVER_TRIGGER_W
    } else {
        px(0.)
    };
    let header_gap_px = HEADER_GAP.to_pixels(ctx.rem_size);
    let header_gaps = if popover_in_header {
        header_gap_px * 2.0
    } else {
        header_gap_px
    };
    let info_w = deck_w - pad_px * 2.0 - ctx.plan.cover_size.side_px() - header_gaps - trigger_w;
    let title_size = metrics::FONT_SIZE_MD;
    let info = fit_deck_info(
        ctx.display,
        &ctx.plan,
        info_w,
        budget.header_budget,
        title_size,
        true,
        ctx.rem_size,
    );

    let header = div()
        .id("player-square-header")
        .test_support()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(HEADER_GAP)
        .child(render_cover_slot(
            ctx.display,
            ctx.plan.cover_size,
            ctx.host,
            ctx.theme,
        ))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_info_body(&ctx, info, title_size, false, cx)),
        )
        .when(popover_in_header, |this| {
            this.child(
                div()
                    .id("player-square-volume")
                    .flex_shrink_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .child(volume::render_popover_volume(
                        ctx.display,
                        ctx.volume_slider,
                        ctx.volume_popover_open,
                        ctx.mute_tooltip_suppressed,
                        ctx.plan.compact_buttons,
                        ctx.theme,
                        cx,
                    )),
            )
        });

    div()
        .id("player-square-widget-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .flex()
        .justify_center()
        .bg(ctx.theme.bg)
        .child(
            div()
                .id("player-square-deck")
                .test_support()
                .w_full()
                .max_w(SQUARE_DECK_MAX_W)
                .p(pad)
                .flex()
                .flex_col()
                .justify_between()
                .gap(budget.gaps)
                .child(header)
                .child(div().w_full().min_w_0().child(ctx.progress.clone()))
                .child(render_centered_transport(&ctx, cx))
                .when(budget.bottom_volume, |this| {
                    this.child(render_centered_bottom_volume(
                        &ctx,
                        BOTTOM_VOLUME_MAX_W,
                        true,
                        cx,
                    ))
                }),
        )
}
