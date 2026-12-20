//! Landscape split-deck archetype (`124 <= H < 320`, wide panes).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, div,
    prelude::FluentBuilder as _, px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::VolumePlacement;
use crate::volume;
use crate::{
    BOTTOM_VOLUME_MAX_W, LayoutContext, POPOVER_TRIGGER_W, PlayerView, compute_deck_budget,
    fit_deck_info, render_centered_bottom_volume, render_centered_transport, render_cover_slot,
    render_info_body,
};

/// Deck padding stages.
const PAD_TIGHT_MAX_H: Pixels = px(168.);
const PAD_MID_MAX_H: Pixels = px(212.);
/// Centered outer stage ceiling: cover + deck never stretch edge-to-edge.
const SPLIT_STAGE_MAX_W: Pixels = px(760.);
/// Centered right deck ceiling: keeps the progress bar off ultrawide edges.
const SPLIT_DECK_MAX_W: Pixels = px(520.);

pub(crate) fn render_split_card(
    ctx: LayoutContext<'_>,
    cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let height = ctx.pane_size.height;
    let pad = if height < PAD_TIGHT_MAX_H {
        metrics::SPACE_8
    } else if height < PAD_MID_MAX_H {
        metrics::SPACE_10
    } else {
        metrics::SPACE_12
    };
    let pad_px = pad.to_pixels(ctx.rem_size);
    let budget = compute_deck_budget(
        height,
        pad,
        &ctx.plan,
        ctx.display.volume_locked,
        ctx.rem_size,
    );
    let stage_w = ctx.pane_size.width.min(SPLIT_STAGE_MAX_W);
    let right_w = (stage_w - ctx.plan.cover_size.side_px() - pad_px * 3.0).min(SPLIT_DECK_MAX_W);
    let trigger_w = match ctx.plan.volume_placement {
        VolumePlacement::BottomInline => px(0.),
        VolumePlacement::Popover => POPOVER_TRIGGER_W,
        VolumePlacement::HeaderInline => {
            let mute_btn_w = if ctx.plan.compact_buttons {
                metrics::CONTROL_H_SM
            } else {
                metrics::CONTROL_H_MD
            }
            .to_pixels(ctx.rem_size);
            let pill_pad_x = if ctx.plan.compact_buttons {
                metrics::SPACE_4
            } else {
                metrics::SPACE_6
            }
            .to_pixels(ctx.rem_size);
            mute_btn_w
                + pill_pad_x * 2.0
                + metrics::SPACE_4.to_pixels(ctx.rem_size) * 2.0
                + ctx.plan.inline_volume_width.unwrap_or(px(0.))
                + volume::VOLUME_READOUT_MIN_W
        }
    };
    let trailing_gap = if matches!(
        ctx.plan.volume_placement,
        VolumePlacement::HeaderInline | VolumePlacement::Popover
    ) {
        metrics::SPACE_6.to_pixels(ctx.rem_size)
    } else {
        px(0.)
    };
    let info_w = (right_w - trigger_w - trailing_gap).max(px(0.));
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

    let mut header = div()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_info_body(&ctx, info, title_size, false, cx)),
        );
    header = match ctx.plan.volume_placement {
        VolumePlacement::HeaderInline => header.child(
            div()
                .id("player-split-volume")
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .child(volume::render_inline_volume(
                    ctx.display,
                    ctx.volume_slider,
                    ctx.volume_dragging,
                    ctx.mute_tooltip_suppressed,
                    ctx.plan.inline_volume_width,
                    None,
                    ctx.plan.compact_buttons,
                    ctx.theme,
                    cx,
                )),
        ),
        VolumePlacement::Popover => header.child(
            div()
                .id("player-split-volume")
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
        ),
        VolumePlacement::BottomInline => header,
    };

    let deck = div()
        .min_w_0()
        .flex_1()
        .max_w(SPLIT_DECK_MAX_W)
        .flex()
        .flex_col()
        .justify_center()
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
        });

    div()
        .id("player-split-card-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(ctx.theme.bg)
        .child(
            div()
                .id("player-split-stage")
                .test_support()
                .w_full()
                .max_w(SPLIT_STAGE_MAX_W)
                .p(pad)
                .flex_row_dir(cx)
                .items_center()
                .gap(pad)
                .child(div().flex_shrink_0().child(render_cover_slot(
                    ctx.display,
                    ctx.plan.cover_size,
                    ctx.host,
                    ctx.theme,
                )))
                .child(deck),
        )
}
