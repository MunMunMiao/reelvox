//! iOS square-widget archetype (`124 <= H < 320`, square-ish panes).

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, Styled as _,
    div, prelude::FluentBuilder as _, px,
};
use rv_ui_kit::theme::metrics;

use crate::layout::VolumePlacement;
use crate::metadata;
use crate::volume;
use crate::{
    LayoutContext, PlayerView, render_cover_slot, render_error_alert, render_stopped_label,
    render_transport_controls,
};

/// Centered square deck ceiling.
const SQUARE_DECK_MAX_W: Pixels = px(420.);
/// Centered dedicated bottom volume row ceiling.
const BOTTOM_VOLUME_MAX_W: Pixels = px(200.);
/// Header gap between the cover, info and popover trigger.
const HEADER_GAP: Rems = metrics::SPACE_8;
/// Space reserved for the header-end popover trigger (`CONTROL_H_MD + SPACE_8`).
const POPOVER_TRIGGER_W: Pixels = px(36.);
/// The stacked progress times row paints two physical pixels taller than
/// `LINE_HEIGHT_XS` (the chip's box), so reserve them or a tight square overflows.
const STACKED_TIMES_EXTRA_H: Pixels = px(2.);

pub(crate) fn render_square_widget(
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
    let pad = metrics::SPACE_8;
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
    let popover_in_header = plan.volume_placement == VolumePlacement::Popover;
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
    let header_budget = pane_size.height
        - pad_px * 2.0
        - progress_h
        - transport_h
        - volume_h
        - gaps_px * (rows - 1.0);
    let deck_w = pane_size.width.min(SQUARE_DECK_MAX_W);
    let trigger_w = if popover_in_header {
        POPOVER_TRIGGER_W
    } else {
        px(0.)
    };
    // Budget the metadata column against the real centered deck width so neither the cover
    // nor the header-end popover can squeeze it into clipping at any rem scale. The header
    // adds one gap per adjacent child: cover -> info, plus info -> trigger when present.
    let header_gap_px = HEADER_GAP.to_pixels(rem_size);
    let header_gaps = if popover_in_header {
        header_gap_px * 2.0
    } else {
        header_gap_px
    };
    let info_w = deck_w - pad_px * 2.0 - plan.cover_size.side_px() - header_gaps - trigger_w;
    let title_size = metrics::FONT_SIZE_MD;
    // A CUE/transcoding pill row only renders when the header can hold the title plus
    // that one row; otherwise a tight square would paint past its own budget.
    let min_ops_header = metadata::title_line_height(title_size, rem_size)
        + metrics::SPACE_2.to_pixels(rem_size)
        + metrics::CONTROL_H_XS.to_pixels(rem_size);
    let show_ops = info_w >= metadata::MIN_OP_ROW_WIDTH
        && metadata::has_operational_badges(display)
        && header_budget >= min_ops_header;
    // Full-spec squares render their pills inside the info column (unlike a compact bar),
    // so reserve the rows those actual pills need instead of a single ops row.
    let specs_planned = plan.info_tier == crate::layout::InfoTier::FullWithSpecs;
    let badge_rows = if specs_planned {
        metadata::estimate_spec_badge_rows(display, plan.show_bitrate, info_w, rem_size)
    } else {
        usize::from(show_ops)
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
    let show_op_inline = show_ops && !show_specs_here;

    let mut header = div()
        .id("player-square-header")
        .test_support()
        .w_full()
        .min_w_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(HEADER_GAP)
        .child(render_cover_slot(display, plan.cover_size, host, theme));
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
    if popover_in_header {
        header = header.child(div().id("player-square-volume").flex_shrink_0().child(
            volume::render_popover_volume(
                display,
                volume_slider,
                volume_popover_open,
                mute_tooltip_suppressed,
                plan.compact_buttons,
                theme,
                cx,
            ),
        ));
    }

    div()
        .id("player-square-widget-layout")
        .test_support()
        .size_full()
        .min_w_0()
        .flex()
        .justify_center()
        .bg(theme.bg)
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
                )
                .when(bottom_volume, |this| {
                    this.child(div().w_full().flex().justify_center().child(
                        volume::render_inline_volume(
                            display,
                            volume_slider,
                            mute_tooltip_suppressed,
                            None,
                            Some(BOTTOM_VOLUME_MAX_W),
                            // The bottom row is budgeted at exactly `CONTROL_H_SM`, so
                            // the mute button must be the matching `Xs` size.
                            true,
                            theme,
                            cx,
                        ),
                    ))
                }),
        )
}
