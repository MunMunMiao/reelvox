//! Main `ForensicsInspectorView` entity, queue event sync, filter bar, and layout.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    App, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Rems,
    Render, SharedString, Styled as _, Subscription, Window, div, rems,
};
use rv_app::{AppService, ForensicsJobPhase, ForensicsJobRecord};
use rv_components::{SplitPane, ToastTone};
use rv_core::{
    ForensicsVerdict, LibraryQuery, TrackForensicsReport, WorklistForensicsOverview, dedup_ids,
};
use rv_plugin_api::{HostEvent, Invocation, PluginHost};
use rv_ui_kit::theme::metrics;
use serde::{Deserialize, Serialize};

use crate::microscope_drawer::render_microscope_drawer;
use crate::table_pane::{render_summary_bar, render_table_pane, render_toolbar};

const WIDE_SPLIT_MIN_W: Rems = rems(760. / rv_core::REM_BASE_PX);

/// Verdict filter applied to the forensics results list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForensicsFilter {
    #[default]
    All,
    Verified,
    Suspect,
    Padded,
    Corrupted,
}

impl ForensicsFilter {
    pub(crate) fn matches_report(self, report: &TrackForensicsReport) -> bool {
        let ffmpeg_required = rv_app::is_ffmpeg_required_forensics_report(report);
        match self {
            Self::All => true,
            Self::Verified => {
                !ffmpeg_required && report.verdict == ForensicsVerdict::VerifiedLossless
            }
            Self::Suspect => {
                !ffmpeg_required
                    && matches!(
                        report.verdict,
                        ForensicsVerdict::SuspectLossyTranscode
                            | ForensicsVerdict::SuspectUpsampledHiRes
                    )
            }
            Self::Padded => !ffmpeg_required && report.verdict == ForensicsVerdict::PaddedBitDepth,
            Self::Corrupted => {
                ffmpeg_required || report.verdict == ForensicsVerdict::CorruptedStream
            }
        }
    }
}

/// Persisted tab state for `forensics.inspector`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ForensicsTabState {
    pub track_ids: Vec<i64>,
    pub selected_track_id: Option<i64>,
    pub filter: ForensicsFilter,
    pub auto_enqueue: bool,
}

/// Live Audio Forensics & Bit-Monitor canvas block (`forensics.inspector`).
pub struct ForensicsInspectorView {
    tab_id: SharedString,
    host: PluginHost,
    app: Arc<AppService>,
    tab_state: ForensicsTabState,
    scope_track_ids: Vec<i64>,
    reports: BTreeMap<i64, TrackForensicsReport>,
    overview: WorklistForensicsOverview,
    jobs: Vec<ForensicsJobRecord>,
    pane_focus: FocusHandle,
    _subs: Vec<Subscription>,
}

rv_core::impl_debug_non_exhaustive!(ForensicsInspectorView, tab_id, tab_state);

impl ForensicsInspectorView {
    pub(crate) fn new(
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app = host.services().app(cx);
        let tab_state: ForensicsTabState = host.state(cx);
        let events = host.services().events(cx);
        let host_sub = cx.subscribe(&events, |this: &mut Self, _, event, cx| {
            this.on_host_event(event, cx);
        });

        let mut view = Self {
            tab_id,
            host,
            app,
            tab_state,
            scope_track_ids: Vec::new(),
            reports: BTreeMap::new(),
            overview: WorklistForensicsOverview::default(),
            jobs: Vec::new(),
            pane_focus: cx.focus_handle(),
            _subs: vec![host_sub],
        };
        view.refresh_from_backend(cx);
        if view.tab_state.auto_enqueue && !view.tab_state.track_ids.is_empty() {
            let ids = view.tab_state.track_ids.clone();
            view.tab_state.auto_enqueue = false;
            view.host.set_state(&view.tab_state, cx);
            view.enqueue_ids(ids, false, cx);
        }
        view
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::ForensicsQueueChanged => {
                self.refresh_from_backend(cx);
                cx.notify();
            }
            HostEvent::LibraryChanged { .. } | HostEvent::SelectionChanged => {
                self.refresh_from_backend(cx);
                cx.notify();
            }
            HostEvent::TabStateChanged { tab_id } if tab_id == &self.tab_id => {
                let next: ForensicsTabState = self.host.state(cx);
                let pending_ids = (next.auto_enqueue && !next.track_ids.is_empty())
                    .then(|| next.track_ids.clone());
                self.tab_state = next;
                self.refresh_from_backend(cx);
                if let Some(ids) = pending_ids {
                    self.tab_state.auto_enqueue = false;
                    self.host.set_state(&self.tab_state, cx);
                    self.enqueue_ids(ids, false, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn refresh_from_backend(&mut self, cx: &App) {
        self.jobs = self.app.forensics_jobs_snapshot();
        let worklist_id = self.host.services().active_worklist_id(cx);
        self.overview = self
            .app
            .worklist_forensics_overview(worklist_id)
            .unwrap_or_default();

        let mut scope = Vec::new();
        if !self.tab_state.track_ids.is_empty() {
            scope.extend(self.tab_state.track_ids.iter().copied());
        } else {
            if let Ok(page) = self.app.query_tracks_table(&LibraryQuery {
                worklist_id,
                ..LibraryQuery::default()
            }) {
                scope.extend(page.rows.iter().map(|row| row.id));
            }
            for job in &self.jobs {
                scope.extend(job.track_ids.iter().copied());
            }
        }
        self.scope_track_ids = dedup_ids(&scope);

        if self.scope_track_ids.is_empty() {
            self.reports.clear();
        } else if let Ok(batch) = self.app.get_track_forensics_batch(&self.scope_track_ids) {
            self.reports = batch;
        }

        if let Some(selected) = self.tab_state.selected_track_id
            && !self.reports.contains_key(&selected)
        {
            self.tab_state.selected_track_id = self.reports.keys().next().copied();
        } else if self.tab_state.selected_track_id.is_none() {
            self.tab_state.selected_track_id = self.reports.keys().next().copied();
        }
    }

    fn selection_or_fallback_ids(&self, cx: &App) -> Vec<i64> {
        let selected = self.host.services().selected_track_ids(cx);
        if !selected.is_empty() {
            return dedup_ids(&selected);
        }
        if let Some(active) = self.host.services().active_track_id(cx) {
            return vec![active];
        }
        if let Some(selected) = self.tab_state.selected_track_id {
            return vec![selected];
        }
        dedup_ids(&self.tab_state.track_ids)
    }

    fn worklist_track_ids(&self, cx: &App) -> Vec<i64> {
        let worklist_id = self.host.services().active_worklist_id(cx);
        self.app
            .query_tracks_table(&LibraryQuery {
                worklist_id,
                ..LibraryQuery::default()
            })
            .map(|page| page.rows.into_iter().map(|r| r.id).collect())
            .unwrap_or_default()
    }

    fn enqueue_ids(&mut self, ids: Vec<i64>, force: bool, cx: &mut Context<Self>) {
        let ids = dedup_ids(&ids);
        if ids.is_empty() {
            let msg = self.host.t("forensics.toast.noTracks", cx);
            self.host.services().push_toast(msg, ToastTone::Info, cx);
            return;
        }
        self.tab_state.track_ids = dedup_ids(
            &self
                .tab_state
                .track_ids
                .iter()
                .copied()
                .chain(ids.iter().copied())
                .collect::<Vec<_>>(),
        );
        if self.tab_state.selected_track_id.is_none() {
            self.tab_state.selected_track_id = ids.first().copied();
        }
        self.host.set_state(&self.tab_state, cx);

        let count = ids.len();
        match self.app.enqueue_forensics_audit(ids, force) {
            Ok(_) => {
                let msg = if count == 1 {
                    self.host.t("forensics.toast.enqueuedOne", cx)
                } else {
                    self.host.t_args(
                        "forensics.toast.enqueued",
                        &[("count", &count.to_string())],
                        cx,
                    )
                };
                self.host.services().push_toast(msg, ToastTone::Ok, cx);
                self.refresh_from_backend(cx);
                cx.notify();
            }
            Err(err) => {
                let msg = self.host.t_args(
                    "forensics.toast.failed",
                    &[("reason", err.message.as_str())],
                    cx,
                );
                self.host.services().push_toast(msg, ToastTone::Err, cx);
            }
        }
    }

    pub fn analyze_selection(&mut self, cx: &mut Context<Self>) {
        let mut ids = self.selection_or_fallback_ids(cx);
        if ids.is_empty() {
            ids = self.worklist_track_ids(cx);
        }
        self.enqueue_ids(ids, false, cx);
    }

    pub fn analyze_worklist(&mut self, cx: &mut Context<Self>) {
        let ids = self.worklist_track_ids(cx);
        self.enqueue_ids(ids, false, cx);
    }

    pub fn reanalyze(&mut self, cx: &mut Context<Self>) {
        let mut ids = self.selection_or_fallback_ids(cx);
        if ids.is_empty() {
            ids = self.scope_track_ids.clone();
        }
        self.enqueue_ids(ids, true, cx);
    }

    pub fn cancel_active(&mut self, cx: &mut Context<Self>) {
        for job in &self.jobs {
            if matches!(
                job.phase,
                ForensicsJobPhase::Queued | ForensicsJobPhase::Running { .. }
            ) {
                self.app.cancel_forensics_job(job.job_id);
            }
        }
        self.refresh_from_backend(cx);
        cx.notify();
    }

    pub fn select_track(&mut self, track_id: i64, cx: &mut Context<Self>) {
        if self.tab_state.selected_track_id != Some(track_id) {
            self.tab_state.selected_track_id = Some(track_id);
            self.host.set_state(&self.tab_state, cx);
            cx.notify();
        }
    }

    pub fn set_filter(&mut self, filter: ForensicsFilter, cx: &mut Context<Self>) {
        if self.tab_state.filter != filter {
            self.tab_state.filter = filter;
            self.host.set_state(&self.tab_state, cx);
            cx.notify();
        }
    }

    pub(crate) fn open_spectrogram(&self, track_id: i64, cx: &mut Context<Self>) {
        self.host.services().run_plugin_command(
            "spectrogram.track",
            "inspect",
            Invocation {
                track_ids: vec![track_id],
                worklist_id: None,
                arg: None,
            },
            cx,
        );
    }

    pub(crate) fn ask_ai(&self, track_id: i64, cx: &mut Context<Self>) {
        let Some(report) = self.reports.get(&track_id) else {
            return;
        };
        let title = self
            .host
            .services()
            .cached_track_title(track_id, cx)
            .unwrap_or_else(|| format!("Track #{track_id}"));
        let prompt = format!(
            "Analyze forensics for \"{title}\" (track_id={track_id}): verdict={:?}, confidence={}%, container_bits={:?}, effective_bits={:?}, zero_lsbs={}, bandwidth_hz={}, rolloff_db_per_khz={:.2}, mdct_holes_permille={}, ultrasonic_coherence={:?}, official_dr={:?}, integrated_lufs={:?}, true_peak_dbtp={:+.2}, md5_valid={:?}. Explain if this is genuine lossless or fake/padded and recommend next steps.",
            report.verdict,
            report.confidence_percent,
            report.container_bit_depth,
            report.effective_bit_depth,
            report.zero_lsb_count,
            report.effective_bandwidth_hz,
            report.rolloff_slope_db_per_khz,
            report.mdct_hole_ratio_permille,
            report.ultrasonic_coherence,
            report.official_dr,
            report.integrated_lufs,
            report.true_peak_dbtp,
            report.md5_valid,
        );
        self.host.services().run_plugin_command(
            "chat",
            "ask-prompt",
            Invocation {
                track_ids: vec![track_id],
                worklist_id: None,
                arg: Some(prompt.into()),
            },
            cx,
        );
    }

    fn active_job_progress(&self) -> Option<(usize, usize)> {
        let mut active = false;
        let mut processed = 0usize;
        let mut total = 0usize;
        for job in &self.jobs {
            match &job.phase {
                ForensicsJobPhase::Queued => {
                    active = true;
                    total = total.saturating_add(job.track_ids.len().max(1));
                }
                ForensicsJobPhase::Running {
                    processed: done,
                    total: count,
                    ..
                } => {
                    active = true;
                    processed = processed.saturating_add(*done);
                    total = total.saturating_add((*count).max(1));
                }
                _ => {}
            }
        }
        active.then_some((processed.min(total), total.max(1)))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn report_count(&self) -> usize {
        self.reports.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn selected_track_id(&self) -> Option<i64> {
        self.tab_state.selected_track_id
    }
}

impl Render for ForensicsInspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let rem_size = window.rem_size();
        let pane_w = self
            .host
            .services()
            .pane_size(&self.tab_id, window, cx)
            .width;
        let wide = pane_w >= WIDE_SPLIT_MIN_W.to_pixels(rem_size);

        let active_progress = self.active_job_progress();
        let show_batch_table = self.reports.len() >= 2 || self.tab_state.track_ids.len() >= 2;
        let toolbar = render_toolbar(
            cx.entity(),
            &self.host,
            self.tab_state.filter,
            active_progress.is_some(),
            wide,
            theme,
            cx,
        );

        let filtered: Vec<&TrackForensicsReport> = self
            .reports
            .values()
            .filter(|r| self.tab_state.filter.matches_report(r))
            .collect();
        let selected_report = self
            .tab_state
            .selected_track_id
            .and_then(|id| filtered.iter().copied().find(|r| r.track_id == id))
            .or_else(|| filtered.first().copied());

        let summary_bar =
            render_summary_bar(&self.host, &self.overview, active_progress, theme, cx);

        let body = if !show_batch_table {
            let single_content = if let Some(report) = selected_report {
                render_microscope_drawer(cx.entity(), &self.host, Some(report), theme, rem_size, cx)
            } else {
                render_table_pane(
                    cx.entity(),
                    &self.host,
                    &filtered,
                    self.reports.len(),
                    None,
                    theme,
                    cx,
                )
            };
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(metrics::SPACE_12)
                .flex()
                .flex_col()
                .child(single_content)
        } else {
            let table = render_table_pane(
                cx.entity(),
                &self.host,
                &filtered,
                self.reports.len(),
                selected_report.map(|r| r.track_id),
                theme,
                cx,
            );
            let drawer = render_microscope_drawer(
                cx.entity(),
                &self.host,
                selected_report,
                theme,
                rem_size,
                cx,
            );
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .p(metrics::SPACE_12)
                .child(
                    SplitPane::new("forensics-split", theme)
                        .stacked(!wide)
                        .default_ratio(0.46)
                        .primary(
                            div()
                                .size_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(table),
                        )
                        .secondary(
                            div()
                                .size_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(drawer),
                        ),
                )
        };

        div()
            .id(SharedString::from(format!(
                "forensics-inspector-pane-{}",
                self.tab_id
            )))
            .test_support()
            .track_focus(&self.pane_focus)
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(theme.bg)
            .text_color(theme.fg)
            .child(toolbar)
            .child(body)
            .child(summary_bar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_pane::verdict_badge_variant;
    use rv_components::BadgeVariant;

    fn sample_report(
        verdict: ForensicsVerdict,
        decode_error: Option<&str>,
    ) -> TrackForensicsReport {
        serde_json::from_value(serde_json::json!({
            "trackId": 7,
            "fileSize": 1024,
            "fileMtime": 0,
            "analyzerVersion": 1,
            "analyzedAt": "2026-01-01T00:00:00Z",
            "verdict": verdict,
            "confidencePercent": 95,
            "reasons": [],
            "sampleRate": 96000,
            "channels": 2,
            "containerBitDepth": 24,
            "effectiveBitDepth": 24,
            "zeroLsbCount": 0,
            "bitActivityPermille": vec![500; 32],
            "hdcdPacketsDetected": 0,
            "effectiveBandwidthHz": 44100,
            "rolloffSlopeDbPerKhz": -1.2,
            "mdctHoleRatioPermille": 0,
            "ultrasonicCoherence": 0.85,
            "spectrumCurveDb": [],
            "integratedLufs": -14.0,
            "loudnessRangeLu": 8.0,
            "samplePeakDbfs": -0.5,
            "truePeakDbtp": -0.3,
            "clippedSamples": 0,
            "intersampleOvers": 0,
            "officialDr": 12,
            "embeddedMd5": null,
            "actualMd5": null,
            "md5Valid": true,
            "decodeError": decode_error,
        }))
        .expect("sample forensics report")
    }

    #[test]
    fn filter_and_badge_distinguish_ffmpeg_required_and_verdicts() {
        let verified = sample_report(ForensicsVerdict::VerifiedLossless, None);
        let upsampled = sample_report(ForensicsVerdict::SuspectUpsampledHiRes, None);
        let transcode = sample_report(ForensicsVerdict::SuspectLossyTranscode, None);
        let ffmpeg_req = sample_report(
            ForensicsVerdict::CorruptedStream,
            Some("External ffmpeg binary is required to decode ALAC"),
        );

        assert!(!rv_app::is_ffmpeg_required_forensics_report(&verified));
        assert!(rv_app::is_ffmpeg_required_forensics_report(&ffmpeg_req));

        assert_eq!(verdict_badge_variant(verified.verdict), BadgeVariant::Ok);
        assert_eq!(verdict_badge_variant(upsampled.verdict), BadgeVariant::Warn);
        assert_eq!(verdict_badge_variant(transcode.verdict), BadgeVariant::Err);

        assert!(ForensicsFilter::Verified.matches_report(&verified));
        assert!(!ForensicsFilter::Verified.matches_report(&ffmpeg_req));
        assert!(ForensicsFilter::Suspect.matches_report(&upsampled));
        assert!(ForensicsFilter::Suspect.matches_report(&transcode));
        assert!(ForensicsFilter::Corrupted.matches_report(&ffmpeg_req));
    }
}
