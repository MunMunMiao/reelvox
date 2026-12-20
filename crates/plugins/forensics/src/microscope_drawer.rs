//! Detail microscope drawer: Bit-Monitor, Spectral Envelope, Metrics, Spectrogram & AI handoffs.

use gpui_kit::assets::IconName;
use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement as _, ParentElement as _, Pixels, Rems, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, rems,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, EmptyDensity, EmptyState, KeyValueTable,
    KeyValueTableRow, MonoButton, MonoButtonVariant, StatusBadge, SurfaceCard,
};
use rv_core::{ForensicsReasonCode, TrackForensicsReport};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::bit_monitor_canvas::{render_bit_monitor_canvas, render_spectrum_curve_canvas};
use crate::table_pane::report_verdict_badge;
use crate::view::ForensicsInspectorView;

const BIT_CANVAS_H: Rems = rems(104. / rv_core::REM_BASE_PX);
const SPEC_CANVAS_H: Rems = rems(136. / rv_core::REM_BASE_PX);

pub(crate) fn render_microscope_drawer(
    view: Entity<ForensicsInspectorView>,
    host: &PluginHost,
    report: Option<&TrackForensicsReport>,
    theme: MonoTheme,
    rem_size: Pixels,
    cx: &App,
) -> AnyElement {
    let mut drawer = SurfaceCard::recessed(theme)
        .id("forensics-microscope-drawer")
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p(metrics::SPACE_10)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8);

    let Some(report) = report else {
        drawer = drawer.child(
            EmptyState::new(
                "forensics-drawer-empty",
                IconName::Search,
                host.t("forensics.name", cx),
                host.t("forensics.drawer.selectPrompt", cx),
                theme,
            )
            .density(EmptyDensity::Compact),
        );
        return drawer.into_any_element();
    };

    let track_id = report.track_id;
    let title = host
        .services()
        .cached_track_title(track_id, cx)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            host.t_args(
                "forensics.row.trackFallback",
                &[("id", &track_id.to_string())],
                cx,
            )
        });
    let ffmpeg_required = rv_app::is_ffmpeg_required_forensics_report(report);
    let (verdict_text, verdict_variant, verdict_icon) = report_verdict_badge(host, report, cx);
    let conf = host.t_args(
        "forensics.drawer.confidence",
        &[("percent", &report.confidence_percent.to_string())],
        cx,
    );
    let spec_view = view.clone();
    let ai_view = view;

    drawer = drawer.child(
        div()
            .w_full()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_2)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_MD)
                            .text_color(theme.fg)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .flex_wrap()
                            .items_center()
                            .gap(metrics::SPACE_6)
                            .child(
                                StatusBadge::new(
                                    "forensics-drawer-verdict",
                                    verdict_text,
                                    verdict_variant,
                                    theme,
                                )
                                .icon(verdict_icon),
                            )
                            .when(!ffmpeg_required, |row| {
                                row.child(
                                    div()
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .text_color(theme.fg_2)
                                        .font_family(mono_font_family(cx))
                                        .font_features(tabular_font_features())
                                        .child(conf),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(
                        MonoButton::new(
                            "forensics-open-spectrogram-btn",
                            host.t("forensics.drawer.openSpectrogram", cx),
                        )
                        .icon(IconName::ChartArea)
                        .variant(MonoButtonVariant::Secondary)
                        .size(ControlSize::Compact)
                        .build(&theme, cx)
                        .on_click(move |_, _, cx| {
                            spec_view.update(cx, |this, cx| this.open_spectrogram(track_id, cx));
                        }),
                    )
                    .child(
                        MonoButton::new(
                            "forensics-ask-ai-btn",
                            host.t("forensics.drawer.askAi", cx),
                        )
                        .icon(IconName::Sparkles)
                        .variant(MonoButtonVariant::Primary)
                        .size(ControlSize::Compact)
                        .build(&theme, cx)
                        .on_click(move |_, _, cx| {
                            ai_view.update(cx, |this, cx| this.ask_ai(track_id, cx));
                        }),
                    ),
            ),
    );

    if ffmpeg_required {
        let desc = report
            .decode_error
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| host.t("forensics.drawer.ffmpegRequiredDesc", cx));
        drawer = drawer.child(
            AlertBanner::new(
                "forensics-ffmpeg-banner",
                AlertTone::Warn,
                host.t("forensics.verdict.ffmpegRequired", cx),
                desc,
                theme,
            )
            .compact(),
        );
    } else if let Some(err) = report
        .decode_error
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        drawer = drawer.child(
            AlertBanner::new(
                "forensics-decode-error-banner",
                AlertTone::Err,
                host.t("forensics.verdict.corruptedStream", cx),
                err.to_owned(),
                theme,
            )
            .compact(),
        );
    }

    if !report.reasons.is_empty() && !ffmpeg_required {
        let mut reason_wrap = div()
            .w_full()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_4);
        for (idx, &reason) in report.reasons.iter().enumerate() {
            let (label, variant) = reason_badge(host, reason, cx);
            reason_wrap = reason_wrap.child(StatusBadge::new(
                SharedString::from(format!("forensics-reason-{track_id}-{idx}")),
                label,
                variant,
                theme,
            ));
        }
        drawer = drawer.child(reason_wrap);
    }

    // Matte dark microscopy telemetry cards (Bit-Monitor + Spectral Envelope)
    drawer = drawer.child(
        SurfaceCard::code(theme)
            .id("forensics-bit-monitor-card")
            .bg(theme.brand_tile_bg)
            .p(metrics::SPACE_8)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.viewer_fg.opacity(0.75))
                    .font_family(mono_font_family(cx))
                    .child(host.t("forensics.drawer.bitMonitorTitle", cx)),
            )
            .child(
                div()
                    .w_full()
                    .h(BIT_CANVAS_H)
                    .overflow_hidden()
                    .child(render_bit_monitor_canvas(report, host, theme, rem_size, cx)),
            ),
    );

    drawer = drawer.child(
        SurfaceCard::code(theme)
            .id("forensics-spectrum-curve-card")
            .bg(theme.brand_tile_bg)
            .p(metrics::SPACE_8)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.viewer_fg.opacity(0.75))
                    .font_family(mono_font_family(cx))
                    .child(host.t("forensics.drawer.spectrumCurveTitle", cx)),
            )
            .child(div().w_full().h(SPEC_CANVAS_H).overflow_hidden().child(
                render_spectrum_curve_canvas(report, host, theme, rem_size, cx),
            )),
    );

    // Numeric metrics rows
    let eff = report
        .effective_bit_depth
        .map_or_else(|| "—".to_owned(), |v| v.to_string());
    let cont = report
        .container_bit_depth
        .map_or_else(|| "—".to_owned(), |v| v.to_string());
    let md5_text = match report.md5_valid {
        Some(true) => {
            let short = report
                .actual_md5
                .as_deref()
                .map_or("—", |s| &s[..s.len().min(8)]);
            host.t_args("forensics.drawer.md5Pass", &[("hash", short)], cx)
        }
        Some(false) => host.t("forensics.drawer.md5Fail", cx),
        None => host.t("forensics.drawer.md5None", cx),
    };

    let rows: [(&str, &str, String); 11] = [
        (
            "forensics-metric-bits",
            "forensics.drawer.effectiveBits",
            format!("{eff} / {cont} bit @ {} Hz", report.sample_rate),
        ),
        (
            "forensics-metric-lsbs",
            "forensics.drawer.zeroLsbs",
            report.zero_lsb_count.to_string(),
        ),
        (
            "forensics-metric-hdcd",
            "forensics.drawer.hdcdPackets",
            report.hdcd_packets_detected.to_string(),
        ),
        (
            "forensics-metric-bw",
            "forensics.drawer.bandwidth",
            format!("{} Hz", report.effective_bandwidth_hz),
        ),
        (
            "forensics-metric-slope",
            "forensics.drawer.rolloffSlope",
            format!("{:.2} dB/kHz", report.rolloff_slope_db_per_khz),
        ),
        (
            "forensics-metric-mdct",
            "forensics.drawer.mdctHoles",
            format!("{} ‰", report.mdct_hole_ratio_permille),
        ),
        (
            "forensics-metric-coherence",
            "forensics.drawer.ultrasonicCoherence",
            report
                .ultrasonic_coherence
                .map_or_else(|| "—".to_owned(), |v| format!("{v:.3}")),
        ),
        (
            "forensics-metric-dr",
            "forensics.drawer.officialDr",
            report
                .official_dr
                .map_or_else(|| "—".to_owned(), |v| format!("DR{v}")),
        ),
        (
            "forensics-metric-lufs",
            "forensics.drawer.integratedLufs",
            report.integrated_lufs.map_or_else(
                || "—".to_owned(),
                |v| {
                    let lra = report
                        .loudness_range_lu
                        .map_or_else(|| "—".to_owned(), |l| format!("{l:.1}"));
                    format!("{v:.1} LUFS (LRA {lra} LU)")
                },
            ),
        ),
        (
            "forensics-metric-peaks",
            "forensics.drawer.peaks",
            format!(
                "{:+.2} dBFS / {:+.2} dBTP (clip {} / over {})",
                report.sample_peak_dbfs,
                report.true_peak_dbtp,
                report.clipped_samples,
                report.intersample_overs
            ),
        ),
        ("forensics-metric-md5", "forensics.drawer.md5", md5_text),
    ];

    let mut metrics_table = KeyValueTable::new("forensics-metrics-card", theme);
    for (row_id, label_key, value) in rows {
        metrics_table = metrics_table.row(KeyValueTableRow::new(
            row_id,
            host.t(label_key, cx),
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg)
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .child(value),
        ));
    }

    drawer.child(metrics_table).into_any_element()
}

fn reason_badge(
    host: &PluginHost,
    reason: ForensicsReasonCode,
    cx: &App,
) -> (String, BadgeVariant) {
    let (key, variant) = match reason {
        ForensicsReasonCode::BrickwallCutoff => {
            ("forensics.reason.brickwallCutoff", BadgeVariant::Err)
        }
        ForensicsReasonCode::HighBandMdctHoles => {
            ("forensics.reason.highBandMdctHoles", BadgeVariant::Err)
        }
        ForensicsReasonCode::UltrasonicNoiseUncorrelated => (
            "forensics.reason.ultrasonicNoiseUncorrelated",
            BadgeVariant::Warn,
        ),
        ForensicsReasonCode::LowerBitsZeroPadded => {
            ("forensics.reason.lowerBitsZeroPadded", BadgeVariant::Warn)
        }
        ForensicsReasonCode::Md5Mismatch => ("forensics.reason.md5Mismatch", BadgeVariant::Err),
        ForensicsReasonCode::StreamDecodeError => {
            ("forensics.reason.streamDecodeError", BadgeVariant::Err)
        }
        ForensicsReasonCode::SevereClipping => {
            ("forensics.reason.severeClipping", BadgeVariant::Warn)
        }
        ForensicsReasonCode::HdcdDetected => ("forensics.reason.hdcdDetected", BadgeVariant::Cue),
        ForensicsReasonCode::NaturalAnalogRolloff => {
            ("forensics.reason.naturalAnalogRolloff", BadgeVariant::Ok)
        }
    };
    (host.t(key, cx), variant)
}
