//! Landscape split-deck archetype (`124 <= H < 320`, wide panes).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, div, px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::VolumePlacement;
use crate::metadata;
use crate::volume;
use crate::{
    LayoutContext, PlayerView, render_cover_slot, render_error_alert, render_stopped_label,
    render_transport_controls,
};

/// Deck padding stages.
const PAD_TIGHT_MAX_H: Pixels = px(168.);
const PAD_MID_MAX_H: Pixels = px(212.);
/// Centered outer stage ceiling: cover + deck never stretch edge-to-edge.
const SPLIT_STAGE_MAX_W: Pixels = px(760.);
/// Centered right deck ceiling: keeps the progress bar off ultrawide edges.
const SPLIT_DECK_MAX_W: Pixels = px(520.);
/// Dedicated bottom volume row ceiling.
const BOTTOM_VOLUME_MAX_W: Pixels = px(200.);
/// Space reserved for the header-end popover trigger (`CONTROL_H_MD + SPACE_8`).
const POPOVER_TRIGGER_W: Pixels = px(36.);
/// The stacked progress times row paints two physical pixels taller than
/// `LINE_HEIGHT_XS` (the chip's box), so reserve them or a tight deck overflows.
const STACKED_TIMES_EXTRA_H: Pixels = px(2.);

pub(crate) fn render_split_card(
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
    let height = pane_size.height;
    let pad = if height < PAD_TIGHT_MAX_H {
        metrics::SPACE_8
    } else if height < PAD_MID_MAX_H {
        metrics::SPACE_10
    } else {
        metrics::SPACE_12
    };
    let pad_px = pad.to_pixels(rem_size);
    let progress_h = if plan.progress_stacked {
        (metrics::CONTROL_H_SM + metrics::SPACE_2 + metrics::LINE_HEIGHT_XS).to_pixels(rem_size)
            + STACKED_TIMES_EXTRA_H
    } else {
        metrics::CONTROL_H_SM.to_pixels(rem_size)
    };
    let transport_h = if plan.compact_buttons {
        metrics::CONTROL_H_MD.to_pixels(rem_size)
    } else {
        metrics::CONTROL_H_LG.to_pixels(rem_size)
    };
    let bottom_volume = plan.volume_placement == VolumePlacement::BottomInline;
    let volume_h = if bottom_volume {
        metrics::CONTROL_H_SM.to_pixels(rem_size)
    } else {
        px(0.)
    };
    let gaps = if plan.progress_stacked {
        metrics::SPACE_6
    } else {
        metrics::SPACE_4
    };
    let gaps_px = gaps.to_pixels(rem_size);
    let rows = if bottom_volume { 4.0 } else { 3.0 };
    let header_budget =
        height - pad_px * 2.0 - progress_h - transport_h - volume_h - gaps_px * (rows - 1.0);
    // The stage is centered and capped, so the deck math runs against `stage_w` — exactly
    // the solver's `SPLIT_STAGE_MAX_W`/`SPLIT_DECK_MAX_W` pair.
    let stage_w = pane_size.width.min(SPLIT_STAGE_MAX_W);
    let right_w = (stage_w - plan.cover_size.side_px() - pad_px * 3.0).min(SPLIT_DECK_MAX_W);
    let trigger_w = match plan.volume_placement {
        VolumePlacement::BottomInline => px(0.),
        VolumePlacement::Popover => POPOVER_TRIGGER_W,
        VolumePlacement::HeaderInline => {
            let mute_btn_w = if plan.compact_buttons {
                metrics::CONTROL_H_SM
            } else {
                metrics::CONTROL_H_MD
            }
            .to_pixels(rem_size);
            mute_btn_w
                + metrics::SPACE_4.to_pixels(rem_size)
                + plan.inline_volume_width.unwrap_or(px(0.))
        }
    };
    // Subtract the exact rem-aware header volume width (plus the `SPACE_6` row gap) so
    // track metadata never collides with or gets clipped by the inline slider.
    let trailing_gap = if matches!(
        plan.volume_placement,
        VolumePlacement::HeaderInline | VolumePlacement::Popover
    ) {
        metrics::SPACE_6.to_pixels(rem_size)
    } else {
        px(0.)
    };
    let info_w = (right_w - trigger_w - trailing_gap).max(px(0.));
    let title_size = metrics::FONT_SIZE_MD;
    // A CUE/transcoding pill row only renders when the header can hold the title plus
    // that one row; otherwise a tight ExtraLarge deck would paint past its own budget.
    let min_ops_header = metadata::title_line_height(title_size, rem_size)
        + metrics::SPACE_2.to_pixels(rem_size)
        + metrics::CONTROL_H_XS.to_pixels(rem_size);
    let ops_fit = info_w >= metadata::MIN_OP_ROW_WIDTH
        && metadata::has_operational_badges(display)
        && header_budget >= min_ops_header;
    let specs_planned = plan.info_tier == crate::layout::InfoTier::FullWithSpecs;
    let badge_rows = if specs_planned {
        metadata::estimate_spec_badge_rows(display, plan.show_bitrate, info_w, rem_size)
    } else {
        usize::from(ops_fit)
    };
    let (tier, wrap) = metadata::fit_info(
        plan.info_tier,
        badge_rows,
        header_budget,
        title_size,
        plan.max_wrap_lines,
        rem_size,
    );
    let show_specs_here = tier == crate::layout::InfoTier::FullWithSpecs;
    let show_op_inline = ops_fit && !show_specs_here;

    let mut header = div()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6);
    if display.has_error {
        header = header.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_error_alert(display, app, theme)),
        );
    } else if display.has_track {
        header = header.child(div().min_w_0().flex_1().child(metadata::render_track_info(
            display,
            tier,
            title_size,
            false,
            wrap,
            show_specs_here,
            plan.show_bitrate,
            show_op_inline,
            host,
            theme,
            cx,
        )));
    } else {
        header = header.child(
            div()
                .min_w_0()
                .flex_1()
                .child(render_stopped_label(display, false, theme, cx)),
        );
    }
    header = match plan.volume_placement {
        VolumePlacement::HeaderInline => {
            header.child(div().id("player-split-volume").flex_shrink_0().child(
                volume::render_inline_volume(
                    display,
                    volume_slider,
                    mute_tooltip_suppressed,
                    plan.inline_volume_width,
                    None,
                    plan.compact_buttons,
                    theme,
                    cx,
                ),
            ))
        }
        VolumePlacement::Popover => {
            header.child(div().id("player-split-volume").flex_shrink_0().child(
                volume::render_popover_volume(
                    display,
                    volume_slider,
                    volume_popover_open,
                    mute_tooltip_suppressed,
                    plan.compact_buttons,
                    theme,
                    cx,
                ),
            ))
        }
        VolumePlacement::BottomInline => header,
    };

    let mut deck = div()
        .min_w_0()
        .flex_1()
        .max_w(SPLIT_DECK_MAX_W)
        .flex()
        .flex_col()
        .justify_center()
        .gap(gaps)
        .child(header)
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
        );
    if bottom_volume {
        deck = deck.child(div().w_full().flex().justify_center().child(
            volume::render_inline_volume(
                display,
                volume_slider,
                mute_tooltip_suppressed,
                None,
                Some(BOTTOM_VOLUME_MAX_W),
                // The bottom row is budgeted at exactly `CONTROL_H_SM` (Spec §5.4), so the
                // mute button must be the matching `Xs` (24px) size, not `Sm` (28px).
                true,
                theme,
                cx,
            ),
        ));
    }

    div()
        .id("player-split-card-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.bg)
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
                    display,
                    plan.cover_size,
                    host,
                    theme,
                )))
                .child(deck),
        )
}
