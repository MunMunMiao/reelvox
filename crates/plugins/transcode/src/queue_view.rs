//! Compact monitor-only canvas block (`transcode.queue`) for the app-global transcode queue.
//!
//! Renders a [`PaneHeader`] with an [`OverflowMenuButton`] and a 3-column [`DataTable`]
//! (`曲目文件 | 目标预设 | 进度与状态`) showing compact rows with live speed multiplier and
//! percentage text paired with [`MonoProgress`].

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, FocusHandle, FontWeight, IntoElement, ParentElement, Pixels, Rems, Render,
    ScrollHandle, SharedString, Styled, Subscription, Window, div, px, rems,
};
use rv_app::{TranscodeJobPhase, TranscodeJobRecord};
use rv_components::{
    BadgeVariant, ControlSize, DataTable, DataTableColumn, DataTableRow, EmptyDensity, EmptyState,
    Icon, MonoButton, MonoButtonVariant, MonoPopupMenuItem, MonoProgress, MonoProgressSize,
    OverflowMenuButton, PaneHeader, PaneHeaderDensity, ScrollArea, StatusBadge, TableDensity,
    ToastTone,
};
use rv_core::{SupportedPlatform, TrackIdsParams, TranscodeOutcomeStatus};
use rv_plugin_api::pane::observed_text;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::{SETTINGS_PAGE_PRESETS, TRANSCODE_PLUGIN};

const QUEUE_PROGRESS_MIN_W: Pixels = px(28.);
const QUEUE_TITLE_MIN_W: Pixels = px(44.);
const QUEUE_OVERFLOW_MENU_MIN_W: Pixels = px(188.);
const QUEUE_PCT_MIN_W: Pixels = px(24.);
const QUEUE_SPEED_MIN_W: Pixels = px(28.);
const COL_PRESET_W: Rems = rems(5.5);
const COL_PROGRESS_W: Rems = rems(10.5);
const MIN_SPEED_ELAPSED_SECS: f64 = 0.05;
const MIN_DISPLAY_SPEED_X: f64 = 0.1;
const MAX_DISPLAY_SPEED_X: f64 = 999.9;

/// Canvas monitor block for [`rv_app::AppService::transcode_jobs_snapshot`].
pub struct TranscodeQueueView {
    host: PluginHost,
    tab_id: SharedString,
    focus: FocusHandle,
    scroll: ScrollHandle,
    job_started_at: HashMap<u64, Instant>,
    job_audio_secs: HashMap<u64, f64>,
    _host_sub: Subscription,
    #[cfg(test)]
    test_jobs: Option<Vec<TranscodeJobRecord>>,
}

rv_core::impl_debug_non_exhaustive!(TranscodeQueueView, tab_id);

fn is_active_phase(phase: &TranscodeJobPhase) -> bool {
    matches!(
        phase,
        TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
    )
}

fn source_ext_upper(path: &str) -> Option<String> {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(|e| e.to_ascii_uppercase())
}

fn filename_stem(path: &str) -> Option<String> {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl TranscodeQueueView {
    pub fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let events = host.services().events(cx);
        let host_sub = cx.subscribe(&events, |_: &mut Self, _, event, cx| match event {
            HostEvent::TranscodeQueueChanged | HostEvent::LibraryChanged { .. } => cx.notify(),
            _ => {}
        });
        Self {
            host,
            tab_id,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            job_started_at: HashMap::new(),
            job_audio_secs: HashMap::new(),
            _host_sub: host_sub,
            #[cfg(test)]
            test_jobs: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_jobs(
        &mut self,
        jobs: Option<Vec<TranscodeJobRecord>>,
        cx: &mut Context<Self>,
    ) {
        self.test_jobs = jobs;
        cx.notify();
    }

    fn jobs_snapshot(&self, cx: &gpui_kit::App) -> Vec<TranscodeJobRecord> {
        #[cfg(test)]
        if let Some(jobs) = &self.test_jobs {
            return jobs.clone();
        }
        self.host.services().app(cx).transcode_jobs_snapshot()
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(jobs) = &mut self.test_jobs {
            jobs.retain(|job| is_active_phase(&job.phase));
            cx.notify();
            return;
        }
        self.host.services().app(cx).transcode_clear_finished();
        cx.notify();
    }

    fn cancel_job(&mut self, job_id: u64, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(jobs) = &mut self.test_jobs {
            if let Some(job) = jobs.iter_mut().find(|job| job.job_id == job_id)
                && is_active_phase(&job.phase)
            {
                job.phase = TranscodeJobPhase::Cancelled;
            }
            cx.notify();
            return;
        }
        self.host.services().app(cx).transcode_cancel(job_id);
        cx.notify();
    }

    fn cancel_all(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if let Some(jobs) = &mut self.test_jobs {
            for job in jobs.iter_mut() {
                if is_active_phase(&job.phase) {
                    job.phase = TranscodeJobPhase::Cancelled;
                }
            }
            cx.notify();
            return;
        }
        let app = self.host.services().app(cx);
        for job in app.transcode_jobs_snapshot() {
            if is_active_phase(&job.phase) {
                app.transcode_cancel(job.job_id);
            }
        }
        cx.notify();
    }

    fn sync_running_telemetry(&mut self, jobs: &[TranscodeJobRecord], cx: &gpui_kit::App) {
        let active_ids: Vec<u64> = jobs.iter().map(|j| j.job_id).collect();
        self.job_started_at.retain(|id, _| active_ids.contains(id));
        self.job_audio_secs.retain(|id, _| active_ids.contains(id));

        let app = self.host.services().app(cx);
        for job in jobs {
            if matches!(job.phase, TranscodeJobPhase::Running { .. }) {
                self.job_started_at
                    .entry(job.job_id)
                    .or_insert_with(Instant::now);
                self.job_audio_secs.entry(job.job_id).or_insert_with(|| {
                    app.get_tracks(&TrackIdsParams {
                        ids: job.track_ids.clone(),
                    })
                    .map(|details| {
                        details
                            .iter()
                            .map(|d| (d.row.duration_ms.max(0) as f64) / 1000.0)
                            .sum::<f64>()
                    })
                    .unwrap_or(0.0)
                });
            }
        }
    }

    fn format_running_speed(&self, job_id: u64, processed: usize, total: usize) -> String {
        if processed == 0 {
            return "—".to_owned();
        }
        let elapsed = self
            .job_started_at
            .get(&job_id)
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(MIN_SPEED_ELAPSED_SECS)
            .max(MIN_SPEED_ELAPSED_SECS);
        let audio_secs = self.job_audio_secs.get(&job_id).copied().unwrap_or(0.0);
        let raw_speed = if audio_secs > 0.0 && total > 0 {
            (audio_secs * (processed as f64 / total as f64)) / elapsed
        } else {
            (processed as f64) / elapsed
        };
        let clamped = raw_speed.clamp(MIN_DISPLAY_SPEED_X, MAX_DISPLAY_SPEED_X);
        format!("{clamped:.1}x")
    }

    fn reveal_output(&self, output_path: String, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        if app
            .shell_hooks()
            .reveal_in_file_manager(Path::new(&output_path))
            .is_err()
        {
            let msg = self.host.t("transcode.revealError", cx);
            self.host.services().push_toast(msg, ToastTone::Err, cx);
        }
    }

    fn render_compact_job_row(
        &self,
        job: &TranscodeJobRecord,
        row_ix: usize,
        total_rows: usize,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> DataTableRow {
        let tab_id = self.tab_id.as_ref();
        let job_id = job.job_id;
        let count = job.track_ids.len();
        let rtl = LayoutDirection::global(cx).is_rtl();
        let preset_name = job
            .preset_config
            .as_ref()
            .map(|cfg| cfg.name.clone())
            .unwrap_or_else(|| job.preset_id.as_str().to_uppercase());

        let (row_title, src_format, current_file_marker) = match &job.phase {
            TranscodeJobPhase::Running {
                current_path: Some(path),
                ..
            } => (
                filename_stem(path).unwrap_or_else(|| {
                    self.host.t_args(
                        if count == 1 {
                            "transcode.queue.jobTitleOne"
                        } else {
                            "transcode.queue.jobTitle"
                        },
                        &[("preset", &preset_name), ("count", &count.to_string())],
                        cx,
                    )
                }),
                source_ext_upper(path)
                    .unwrap_or_else(|| self.host.t("transcode.queue.sourceUnknown", cx)),
                Some(path.clone()),
            ),
            TranscodeJobPhase::Completed(result) => {
                let first_src = result.outcomes.first().map(|o| o.source_path.as_str());
                let title = if count == 1 {
                    first_src
                        .and_then(filename_stem)
                        .unwrap_or_else(|| preset_name.clone())
                } else {
                    self.host.t_args(
                        "transcode.queue.jobTitle",
                        &[("preset", &preset_name), ("count", &count.to_string())],
                        cx,
                    )
                };
                let src = first_src
                    .and_then(source_ext_upper)
                    .unwrap_or_else(|| self.host.t("transcode.queue.sourceUnknown", cx));
                (title, src, None)
            }
            _ => (
                self.host.t_args(
                    if count == 1 {
                        "transcode.queue.jobTitleOne"
                    } else {
                        "transcode.queue.jobTitle"
                    },
                    &[("preset", &preset_name), ("count", &count.to_string())],
                    cx,
                ),
                self.host.t("transcode.queue.sourceUnknown", cx),
                None,
            ),
        };

        let (percent, progress_label) = match &job.phase {
            TranscodeJobPhase::Queued => (
                0.0,
                self.host.t_args(
                    "transcode.queue.progress",
                    &[("processed", "0"), ("total", &count.to_string())],
                    cx,
                ),
            ),
            TranscodeJobPhase::Running {
                processed, total, ..
            } => {
                let pct = if *total == 0 {
                    0.0
                } else {
                    100.0 * (*processed as f32) / (*total as f32)
                };
                (
                    pct,
                    self.host.t_args(
                        "transcode.queue.progress",
                        &[
                            ("processed", &processed.to_string()),
                            ("total", &total.to_string()),
                        ],
                        cx,
                    ),
                )
            }
            TranscodeJobPhase::Completed(result) => {
                let completed_usize = usize::try_from(result.completed.max(0)).unwrap_or(0);
                (
                    100.0,
                    format!("{}/{}", result.completed, count.max(completed_usize)),
                )
            }
            TranscodeJobPhase::Cancelled | TranscodeJobPhase::Failed(_) => (0.0, "—".to_owned()),
        };

        let (status_id, status_key, badge_variant, is_active) = match &job.phase {
            TranscodeJobPhase::Queued => (
                format!("transcode-queue-status-{tab_id}-{job_id}"),
                "transcode.queue.status.queued",
                BadgeVariant::Neutral,
                true,
            ),
            TranscodeJobPhase::Running { .. } => (
                format!("transcode-queue-status-{tab_id}-{job_id}"),
                "transcode.queue.status.running",
                BadgeVariant::Ok,
                true,
            ),
            TranscodeJobPhase::Completed(result) => (
                format!("transcode-queue-status-{tab_id}-{job_id}"),
                "transcode.queue.status.completed",
                if result.failed > 0 {
                    BadgeVariant::Warn
                } else {
                    BadgeVariant::Ok
                },
                false,
            ),
            TranscodeJobPhase::Cancelled => (
                format!("transcode-queue-cancelled-{tab_id}-{job_id}"),
                "transcode.queue.status.cancelled",
                BadgeVariant::Warn,
                false,
            ),
            TranscodeJobPhase::Failed(_) => (
                format!("transcode-queue-error-{tab_id}-{job_id}"),
                "transcode.queue.status.failed",
                BadgeVariant::Err,
                false,
            ),
        };

        let mut trailing_actions = div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .flex_shrink_0()
            .child(StatusBadge::new(
                SharedString::from(status_id),
                self.host.t(status_key, cx),
                badge_variant,
                theme,
            ));

        if is_active {
            let cancel_label = self.host.t("transcode.queue.cancelJob", cx);
            trailing_actions = trailing_actions.child(
                MonoButton::icon_only(
                    SharedString::from(format!("transcode-queue-cancel-{tab_id}-{job_id}")),
                    IconName::X,
                    cancel_label.clone(),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .accessibility_label(cancel_label)
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_job(job_id, cx))),
            );
        } else if let TranscodeJobPhase::Completed(result) = &job.phase {
            let completed_outputs: Vec<String> = result
                .outcomes
                .iter()
                .filter(|o| o.status == TranscodeOutcomeStatus::Completed)
                .filter_map(|o| o.output_path.clone())
                .collect();
            if let Some(first_output) = completed_outputs.first().cloned() {
                let platform = self.host.services().app(cx).app_capabilities().platform;
                let reveal_label = if completed_outputs.len() > 1 {
                    self.host.t("transcode.openOutputDir", cx)
                } else {
                    match platform {
                        SupportedPlatform::Darwin => self.host.t("transcode.revealDarwin", cx),
                        SupportedPlatform::Win32 => self.host.t("transcode.revealWin32", cx),
                        SupportedPlatform::Linux => self.host.t("transcode.revealLinux", cx),
                    }
                };
                let out_reveal = first_output.clone();
                trailing_actions = trailing_actions.child(
                    MonoButton::icon_only(
                        SharedString::from(format!("transcode-reveal-{tab_id}-{job_id}-0")),
                        IconName::FolderOpen,
                        reveal_label.clone(),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .accessibility_label(reveal_label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reveal_output(out_reveal.clone(), cx);
                    })),
                );

                if let Some(wl_id) = job.worklist_id
                    && self
                        .host
                        .services()
                        .worklists(cx)
                        .iter()
                        .any(|w| w.id == wl_id && !w.is_watched_folder())
                {
                    let import_label = self.host.t("transcode.importOutput", cx);
                    let host_import = self.host.clone();
                    let paths_to_import = completed_outputs;
                    trailing_actions = trailing_actions.child(
                        MonoButton::icon_only(
                            SharedString::from(format!("transcode-import-{tab_id}-{job_id}-0")),
                            IconName::ListPlus,
                            import_label.clone(),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(ControlSize::Compact)
                        .build(&theme, cx)
                        .accessibility_label(import_label)
                        .on_click(move |_, _, cx| {
                            host_import.services().import_paths_to_worklist(
                                paths_to_import.clone(),
                                Some(wl_id),
                                cx,
                            );
                        }),
                    );
                }
            }
        }

        let running_telemetry = match &job.phase {
            TranscodeJobPhase::Running {
                processed, total, ..
            } => Some((
                format!("{:.0}%", percent.clamp(0.0, 100.0)),
                self.format_running_speed(job_id, *processed, *total),
            )),
            _ => None,
        };

        let file_cell = {
            let title_div = div()
                .flex_1()
                .min_w(QUEUE_TITLE_MIN_W)
                .truncate()
                .text_start(cx)
                .text_size(metrics::FONT_SIZE_XS)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.fg)
                .child(observed_text(row_title));
            if current_file_marker.is_some() {
                title_div
                    .id(SharedString::from(format!(
                        "transcode-queue-current-{tab_id}-{job_id}"
                    )))
                    .test_support()
                    .into_any_element()
            } else {
                title_div.into_any_element()
            }
        };

        let route_arrow = if rtl {
            IconName::ArrowLeft
        } else {
            IconName::ArrowRight
        };
        let preset_cell = div()
            .w(COL_PRESET_W)
            .flex_shrink_0()
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .font_family(mono_font_family(cx))
            .text_size(metrics::FONT_SIZE_2XS)
            .text_color(theme.fg_2)
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .child(observed_text(src_format)),
            )
            .child(Icon::new(route_arrow).xsmall().text_color(theme.fg_3))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .child(observed_text(preset_name)),
            );

        let progress_status_cell = div()
            .w(COL_PROGRESS_W)
            .flex_shrink_0()
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_center()
            .justify_end()
            .gap(metrics::SPACE_4)
            .child(
                div().flex_1().min_w(QUEUE_PROGRESS_MIN_W).child(
                    MonoProgress::new(
                        SharedString::from(format!("transcode-queue-progress-{tab_id}-{job_id}")),
                        theme,
                    )
                    .value(percent)
                    .accessibility_label(progress_label)
                    .color(theme.accent)
                    .w_full()
                    .size(MonoProgressSize::Xs),
                ),
            )
            .when_some(running_telemetry, |row, (pct_text, speed_text)| {
                row.child(
                    div()
                        .id(SharedString::from(format!(
                            "transcode-queue-pct-{tab_id}-{job_id}"
                        )))
                        .test_support()
                        .min_w(QUEUE_PCT_MIN_W)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_end(cx)
                        .text_size(metrics::FONT_SIZE_2XS)
                        .font_features(tabular_font_features())
                        .text_color(theme.fg_2)
                        .child(observed_text(pct_text)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "transcode-queue-speed-{tab_id}-{job_id}"
                        )))
                        .test_support()
                        .min_w(QUEUE_SPEED_MIN_W)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_end(cx)
                        .text_size(metrics::FONT_SIZE_2XS)
                        .font_features(tabular_font_features())
                        .text_color(theme.fg_3)
                        .child(observed_text(speed_text)),
                )
            })
            .child(trailing_actions);

        DataTableRow::new(
            SharedString::from(format!("transcode-queue-job-{tab_id}-{job_id}")),
            theme,
        )
        .density(TableDensity::Compact)
        .striped(row_ix % 2 == 1)
        .divider(row_ix + 1 < total_rows)
        .child(file_cell)
        .child(preset_cell)
        .child(progress_status_cell)
    }
}

impl Render for TranscodeQueueView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let tab_id = self.tab_id.clone();
        let jobs = self.jobs_snapshot(cx);
        self.sync_running_telemetry(&jobs, cx);
        let active_count = jobs
            .iter()
            .filter(|job| is_active_phase(&job.phase))
            .count();
        let finished_count = jobs.len().saturating_sub(active_count);
        let output_dir_to_open: Option<String> = jobs.iter().find_map(|job| {
            if let TranscodeJobPhase::Completed(result) = &job.phase
                && let Some(out) = result
                    .outcomes
                    .iter()
                    .find(|o| o.status == TranscodeOutcomeStatus::Completed)
                    .and_then(|o| o.output_path.as_deref())
            {
                return Some(out.to_owned());
            }
            job.dest_dir
                .as_deref()
                .and_then(|d| d.to_str())
                .filter(|d| !d.trim().is_empty())
                .map(str::to_owned)
        });

        let summary_text = self.host.t_args(
            "transcode.queue.summaryCounts",
            &[
                ("active", &active_count.to_string()),
                ("finished", &finished_count.to_string()),
            ],
            cx,
        );

        let host_presets = self.host.clone();
        let view_menu = cx.entity();
        let tab_for_menu = tab_id.clone();
        let clear_label = self.host.t("transcode.queue.clearFinished", cx);
        let cancel_all_label = self.host.t("transcode.queue.cancelAll", cx);
        let presets_label = self.host.t("transcode.queue.presetSettings", cx);
        let open_dir_label = self.host.t("transcode.openOutputDir", cx);
        let more_label = self.host.t("transcode.queue.moreActions", cx);
        let overflow_btn = OverflowMenuButton::new(
            SharedString::from(format!("transcode-queue-overflow-{tab_id}")),
            more_label,
            theme,
            move |menu, _, _| {
                let v_clear = view_menu.clone();
                let v_cancel = view_menu.clone();
                let v_dir = view_menu.clone();
                let h_presets = host_presets.clone();
                let dir_path = output_dir_to_open.clone();
                let mut clear_item = MonoPopupMenuItem::new(
                    SharedString::from(format!("transcode-queue-clear-{tab_for_menu}")),
                    clear_label.clone(),
                    theme,
                )
                .icon(IconName::Trash)
                .disabled(finished_count == 0);
                if finished_count > 0 {
                    clear_item = clear_item.on_click(move |_, _, cx| {
                        v_clear.update(cx, |this, cx| this.clear_finished(cx));
                    });
                }

                let mut cancel_all_item = MonoPopupMenuItem::new(
                    SharedString::from(format!("transcode-queue-cancel-all-{tab_for_menu}")),
                    cancel_all_label.clone(),
                    theme,
                )
                .icon(IconName::X)
                .disabled(active_count == 0);
                if active_count > 0 {
                    cancel_all_item = cancel_all_item.on_click(move |_, _, cx| {
                        v_cancel.update(cx, |this, cx| this.cancel_all(cx));
                    });
                }

                let presets_item = MonoPopupMenuItem::new(
                    SharedString::from(format!("transcode-queue-presets-{tab_for_menu}")),
                    presets_label.clone(),
                    theme,
                )
                .icon(IconName::SlidersHorizontal)
                .on_click(move |_, _, cx| {
                    h_presets.services().open_settings_page(
                        TRANSCODE_PLUGIN,
                        SETTINGS_PAGE_PRESETS,
                        cx,
                    );
                });

                let mut open_dir_item = MonoPopupMenuItem::new(
                    SharedString::from(format!("transcode-queue-open-output-{tab_for_menu}")),
                    open_dir_label.clone(),
                    theme,
                )
                .icon(IconName::FolderOpen)
                .disabled(dir_path.is_none());
                if let Some(path) = dir_path {
                    open_dir_item = open_dir_item.on_click(move |_, _, cx| {
                        v_dir.update(cx, |this, cx| this.reveal_output(path.clone(), cx));
                    });
                }

                menu.min_w(QUEUE_OVERFLOW_MENU_MIN_W)
                    .item(clear_item)
                    .item(cancel_all_item)
                    .separator()
                    .item(presets_item)
                    .item(open_dir_item)
            },
        );

        let header = PaneHeader::new(
            SharedString::from(format!("transcode-queue-header-{tab_id}")),
            theme,
        )
        .density(PaneHeaderDensity::Compact)
        .icon(IconName::RefreshCw)
        .title(self.host.t("transcode.queue.name", cx))
        .leading(
            div()
                .id(SharedString::from(format!(
                    "transcode-queue-summary-{tab_id}"
                )))
                .test_support()
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_2)
                .font_features(tabular_font_features())
                .child(observed_text(summary_text)),
        )
        .trailing(
            div()
                .id(SharedString::from(format!(
                    "transcode-queue-actions-{tab_id}"
                )))
                .test_support()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .child(overflow_btn),
        );

        let scroll_body = if jobs.is_empty() {
            ScrollArea::new(
                SharedString::from(format!("transcode-queue-scroll-{tab_id}")),
                self.scroll.clone(),
            )
            .p(metrics::SPACE_12)
            .child(
                EmptyState::new(
                    SharedString::from(format!("transcode-queue-empty-{tab_id}")),
                    IconName::Disc3,
                    self.host.t("transcode.queue.emptyTitle", cx),
                    self.host.t("transcode.queue.emptyBody", cx),
                    theme,
                )
                .density(EmptyDensity::Compact),
            )
            .into_any_element()
        } else {
            let total_rows = jobs.len();
            let table = DataTable::new(
                SharedString::from(format!("transcode-queue-table-{tab_id}")),
                vec![
                    DataTableColumn::flex(
                        format!("transcode-queue-col-file-{tab_id}"),
                        self.host.t("transcode.queue.colFile", cx),
                    ),
                    DataTableColumn::fixed(
                        format!("transcode-queue-col-preset-{tab_id}"),
                        self.host.t("transcode.queue.colPreset", cx),
                        COL_PRESET_W,
                    ),
                    DataTableColumn::fixed(
                        format!("transcode-queue-col-progress-{tab_id}"),
                        self.host.t("transcode.queue.colProgress", cx),
                        COL_PROGRESS_W,
                    )
                    .align_end(),
                ],
                theme,
            )
            .framed(false)
            .density(TableDensity::Compact)
            .rows(jobs.iter().enumerate().map(|(ix, job)| {
                self.render_compact_job_row(job, ix, total_rows, theme, cx)
                    .into_any_element()
            }));

            ScrollArea::new(
                SharedString::from(format!("transcode-queue-scroll-{tab_id}")),
                self.scroll.clone(),
            )
            .child(table)
            .into_any_element()
        };

        div()
            .id(SharedString::from(format!("transcode-queue-pane-{tab_id}")))
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .bg(theme.bg)
            .flex()
            .flex_col()
            .child(header)
            .child(scroll_body)
    }
}
