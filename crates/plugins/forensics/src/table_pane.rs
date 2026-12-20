//! Audited track table list for `ForensicsInspectorView`.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _, Rems,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, rems,
};
use rv_components::{
    BadgeSize, BadgeVariant, ControlSize, Divider, EmptyDensity, EmptyState, InteractiveSurface,
    MonoButton, MonoButtonVariant, MonoPopupMenuItem, MonoProgress, MonoProgressSize,
    MonoSegmentedTab, MonoSegmentedTabs, OverflowMenuButton, PaneFooter, PaneHeader,
    PaneHeaderDensity, StatusBadge, StatusDot, StatusDotSize, SurfaceCard,
};
use rv_core::{ForensicsVerdict, TrackForensicsReport, WorklistForensicsOverview};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::view::{ForensicsFilter, ForensicsInspectorView};

const PROGRESS_BAR_W: Rems = rems(96. / rv_core::REM_BASE_PX);

pub(crate) fn render_toolbar(
    view: Entity<ForensicsInspectorView>,
    host: &PluginHost,
    filter: ForensicsFilter,
    has_active: bool,
    wide: bool,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let sel_view = view.clone();
    let wl_view = view.clone();
    let re_view = view.clone();
    let cancel_view = view.clone();
    let filter_view = view;
    let filter_index = match filter {
        ForensicsFilter::All => 0,
        ForensicsFilter::Verified => 1,
        ForensicsFilter::Suspect => 2,
        ForensicsFilter::Padded => 3,
        ForensicsFilter::Corrupted => 4,
    };

    let dot_color = if has_active { theme.accent } else { theme.ok };
    let reanalyze_label = host.t("forensics.toolbar.reanalyze", cx);
    let cancel_label = host.t("forensics.toolbar.cancel", cx);
    let overflow = OverflowMenuButton::new(
        "forensics-overflow-btn",
        host.t("forensics.name", cx),
        theme,
        move |menu, _, _| {
            let re_view = re_view.clone();
            let cancel_view = cancel_view.clone();
            menu.item(
                MonoPopupMenuItem::new("forensics-reanalyze-btn", reanalyze_label.clone(), theme)
                    .icon(IconName::RefreshCw)
                    .on_click(move |_, _, cx| {
                        re_view.update(cx, |this, cx| this.reanalyze(cx));
                    }),
            )
            .item(
                MonoPopupMenuItem::new("forensics-cancel-btn", cancel_label.clone(), theme)
                    .icon(IconName::X)
                    .disabled(!has_active)
                    .on_click(move |_, _, cx| {
                        cancel_view.update(cx, |this, cx| this.cancel_active(cx));
                    }),
            )
        },
    );

    let filter_tabs = MonoSegmentedTabs::new("forensics-filter-tabs", theme)
        .size(ControlSize::Compact)
        .selected_index(filter_index)
        .tab(MonoSegmentedTab::new(host.t("forensics.filter.all", cx)).id("forensics-filter-all"))
        .tab(
            MonoSegmentedTab::new(host.t("forensics.filter.verified", cx))
                .id("forensics-filter-verified"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("forensics.filter.suspect", cx))
                .id("forensics-filter-suspect"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("forensics.filter.padded", cx))
                .id("forensics-filter-padded"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("forensics.filter.corrupted", cx))
                .id("forensics-filter-corrupted"),
        )
        .on_select(move |ix, _, cx| {
            let filter = match ix {
                0 => ForensicsFilter::All,
                1 => ForensicsFilter::Verified,
                2 => ForensicsFilter::Suspect,
                3 => ForensicsFilter::Padded,
                _ => ForensicsFilter::Corrupted,
            };
            filter_view.update(cx, |this, cx| this.set_filter(filter, cx));
        });

    let mut header = PaneHeader::new("forensics-toolbar", theme)
        .density(PaneHeaderDensity::Compact)
        .leading(
            StatusDot::new("forensics-status-dot", dot_color)
                .size(StatusDotSize::Sm)
                .pulse(has_active),
        )
        .leading(
            MonoButton::new(
                "forensics-analyze-selection-btn",
                host.t("forensics.toolbar.analyzeSelection", cx),
            )
            .icon(IconName::Search)
            .variant(MonoButtonVariant::Primary)
            .size(ControlSize::Compact)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                sel_view.update(cx, |this, cx| this.analyze_selection(cx));
            }),
        )
        .leading(
            MonoButton::new(
                "forensics-analyze-worklist-btn",
                host.t("forensics.toolbar.analyzeWorklist", cx),
            )
            .icon(IconName::ListMusic)
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                wl_view.update(cx, |this, cx| this.analyze_worklist(cx));
            }),
        );

    if wide {
        header = header.trailing(filter_tabs).trailing(overflow);
        return header.into_any_element();
    }

    header = header.trailing(overflow);
    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .w_full()
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_4)
                .bg(theme.bg_chrome)
                .flex_row_dir(cx)
                .items_center()
                .child(filter_tabs),
        )
        .child(Divider::horizontal(theme))
        .into_any_element()
}

pub(crate) fn render_summary_bar(
    host: &PluginHost,
    overview: &WorklistForensicsOverview,
    active_progress: Option<(usize, usize)>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let overview_text = host.t_args(
        "forensics.overview.summary",
        &[
            ("analyzed", &overview.analyzed_count.to_string()),
            ("verified", &overview.verified_count.to_string()),
            (
                "suspect",
                &(overview.suspect_transcode_count + overview.suspect_upsampled_count).to_string(),
            ),
            ("padded", &overview.padded_bits_count.to_string()),
            ("corrupted", &overview.corrupted_count.to_string()),
        ],
        cx,
    );
    let avg_dr = overview.average_dr.map(|dr| {
        host.t_args(
            "forensics.overview.avgDr",
            &[("dr", &format!("{dr:.1}"))],
            cx,
        )
    });

    let mut footer = PaneFooter::new("forensics-footer", theme).leading(
        div()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_2)
            .font_family(mono_font_family(cx))
            .font_features(tabular_font_features())
            .child(overview_text),
    );
    if let Some(label) = avg_dr {
        footer = footer.trailing(
            StatusBadge::new(
                "forensics-overview-avg-dr",
                label,
                BadgeVariant::Neutral,
                theme,
            )
            .size(BadgeSize::Xs),
        );
    }
    if let Some((done, total)) = active_progress {
        let pct = 100.0 * (done as f32 / total.max(1) as f32);
        let progress_label = host.t_args(
            "forensics.toolbar.progress",
            &[
                ("processed", &done.to_string()),
                ("total", &total.to_string()),
            ],
            cx,
        );
        footer = footer
            .trailing(
                StatusBadge::new(
                    "forensics-running-badge",
                    host.t("forensics.toolbar.running", cx),
                    BadgeVariant::Cue,
                    theme,
                )
                .size(BadgeSize::Xs)
                .dot(true)
                .dot_pulse(true),
            )
            .trailing(
                div().w(PROGRESS_BAR_W).child(
                    MonoProgress::new("forensics-progress-bar", theme)
                        .value(pct)
                        .size(MonoProgressSize::Sm)
                        .accessibility_label(progress_label),
                ),
            );
    }
    footer.into_any_element()
}

pub(crate) fn verdict_badge_variant(verdict: ForensicsVerdict) -> BadgeVariant {
    match verdict {
        ForensicsVerdict::VerifiedLossless => BadgeVariant::Ok,
        ForensicsVerdict::PaddedBitDepth | ForensicsVerdict::SuspectUpsampledHiRes => {
            BadgeVariant::Warn
        }
        ForensicsVerdict::SuspectLossyTranscode | ForensicsVerdict::CorruptedStream => {
            BadgeVariant::Err
        }
    }
}

pub(crate) fn verdict_label(host: &PluginHost, verdict: ForensicsVerdict, cx: &App) -> String {
    let key = match verdict {
        ForensicsVerdict::VerifiedLossless => "forensics.verdict.verifiedLossless",
        ForensicsVerdict::SuspectLossyTranscode => "forensics.verdict.suspectLossyTranscode",
        ForensicsVerdict::SuspectUpsampledHiRes => "forensics.verdict.suspectUpsampledHiRes",
        ForensicsVerdict::PaddedBitDepth => "forensics.verdict.paddedBitDepth",
        ForensicsVerdict::CorruptedStream => "forensics.verdict.corruptedStream",
    };
    host.t(key, cx)
}

pub(crate) fn verdict_badge_icon(verdict: ForensicsVerdict) -> IconName {
    match verdict {
        ForensicsVerdict::VerifiedLossless => IconName::ShieldCheck,
        ForensicsVerdict::PaddedBitDepth | ForensicsVerdict::SuspectUpsampledHiRes => {
            IconName::TriangleAlert
        }
        ForensicsVerdict::SuspectLossyTranscode | ForensicsVerdict::CorruptedStream => {
            IconName::CircleAlert
        }
    }
}

/// Resolves the verdict badge text, tone, and icon, prioritizing `需要 FFmpeg` when
/// [`rv_app::is_ffmpeg_required_forensics_report`] is `true`.
pub(crate) fn report_verdict_badge(
    host: &PluginHost,
    report: &TrackForensicsReport,
    cx: &App,
) -> (String, BadgeVariant, IconName) {
    if rv_app::is_ffmpeg_required_forensics_report(report) {
        return (
            host.t("forensics.verdict.ffmpegRequired", cx),
            BadgeVariant::Warn,
            IconName::TriangleAlert,
        );
    }
    (
        verdict_label(host, report.verdict, cx),
        verdict_badge_variant(report.verdict),
        verdict_badge_icon(report.verdict),
    )
}

pub(crate) fn render_table_pane(
    view: Entity<ForensicsInspectorView>,
    host: &PluginHost,
    reports: &[&TrackForensicsReport],
    total_count: usize,
    selected_track_id: Option<i64>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let mut list = SurfaceCard::recessed(theme)
        .id("forensics-results-list")
        .w_full()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p(metrics::SPACE_8)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_6);

    if reports.is_empty() {
        let (title_key, body_key) = if total_count == 0 {
            ("forensics.empty.title", "forensics.empty.body")
        } else {
            (
                "forensics.empty.filteredTitle",
                "forensics.empty.filteredBody",
            )
        };
        list = list.child(
            EmptyState::new(
                "forensics-empty-state",
                IconName::Search,
                host.t(title_key, cx),
                host.t(body_key, cx),
                theme,
            )
            .density(EmptyDensity::Compact),
        );
        return list.into_any_element();
    }

    for report in reports {
        let track_id = report.track_id;
        let is_selected = selected_track_id == Some(track_id);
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

        let (verdict_text, badge_variant, badge_icon) = report_verdict_badge(host, report, cx);
        let eff_str = report
            .effective_bit_depth
            .map_or_else(|| "—".to_owned(), |b| b.to_string());
        let cont_str = report
            .container_bit_depth
            .map_or_else(|| "—".to_owned(), |b| b.to_string());
        let bits_text = host.t_args(
            "forensics.row.bitsValue",
            &[("eff", &eff_str), ("container", &cont_str)],
            cx,
        );
        let cutoff_text = if report.effective_bandwidth_hz > 0 {
            format!("{} Hz", report.effective_bandwidth_hz)
        } else {
            "— Hz".to_owned()
        };
        let dr_text = report.official_dr.map_or_else(
            || "DR—".to_owned(),
            |dr| host.t_args("forensics.row.drValue", &[("dr", &dr.to_string())], cx),
        );
        let lufs_text = report
            .integrated_lufs
            .map_or_else(|| "— LUFS".to_owned(), |v| format!("{v:.1} LUFS"));
        let peak_text = format!("{:+.1} dBTP", report.true_peak_dbtp);
        let md5_state = report.md5_valid;

        let row_view = view.clone();
        let card = if is_selected {
            SurfaceCard::elevated(theme)
        } else {
            SurfaceCard::subtle(theme)
        };
        let mut metrics_row = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_6)
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_2)
            .font_family(mono_font_family(cx))
            .font_features(tabular_font_features())
            .child(bits_text)
            .child("·")
            .child(cutoff_text)
            .child("·")
            .child(dr_text)
            .child("·")
            .child(lufs_text)
            .child("·")
            .child(peak_text);

        if let Some(md5_ok) = md5_state {
            let (md5_icon, md5_variant) = if md5_ok {
                (IconName::Check, BadgeVariant::Ok)
            } else {
                (IconName::X, BadgeVariant::Err)
            };
            metrics_row = metrics_row.child(
                StatusBadge::new(
                    SharedString::from(format!("forensics-row-md5-{track_id}")),
                    "MD5",
                    md5_variant,
                    theme,
                )
                .size(BadgeSize::Xs)
                .mono(true)
                .trailing_icon(md5_icon),
            );
        }

        let row = InteractiveSurface::new(
            SharedString::from(format!("forensics-row-{track_id}")),
            theme,
        )
        .accessibility_label(format!("{title} — {verdict_text}"))
        .on_press(move |_, cx| {
            row_view.update(cx, |this, cx| this.select_track(track_id, cx));
        })
        .w_full()
        .child(
            card.w_full()
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_8)
                .flex()
                .flex_col()
                .gap(metrics::SPACE_4)
                .child(
                    div()
                        .w_full()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_6)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg)
                                .child(title),
                        )
                        .child(
                            StatusBadge::new(
                                SharedString::from(format!("forensics-verdict-{track_id}")),
                                verdict_text,
                                badge_variant,
                                theme,
                            )
                            .icon(badge_icon),
                        ),
                )
                .child(metrics_row),
        );

        list = list.child(
            div()
                .id(SharedString::from(format!("forensics-row-wrap-{track_id}")))
                .test_support()
                .w_full()
                .child(row),
        );
    }

    list.into_any_element()
}
