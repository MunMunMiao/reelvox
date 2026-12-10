//! Pure monitor-only canvas block for the app-global transcode queue.
//!
//! Intentionally form-free: contains zero preset selectors, zero folder inputs,
//! and zero job-initiation controls.

use std::fmt;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::component::{Icon, Sizable, spinner::Spinner};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FocusHandle, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window, div, px,
};
use rv_app::{TranscodeJobPhase, TranscodeJobRecord};
use rv_plugin_api::pane::{observed_text, pane_shell};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::empty_state::{EmptyDensity, EmptyState};
use rv_ui_kit::components::{
    MonoButton, MonoButtonSize, MonoButtonVariant, MonoProgress, MonoProgressSize, SurfaceCard,
};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

use crate::results::render_job_result;

/// Canvas monitor block for [`rv_app::AppService::transcode_jobs_snapshot`].
pub struct TranscodeQueueView {
    host: PluginHost,
    tab_id: SharedString,
    focus: FocusHandle,
    _host_sub: Subscription,
    #[cfg(test)]
    test_jobs: Option<Vec<TranscodeJobRecord>>,
}

impl fmt::Debug for TranscodeQueueView {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TranscodeQueueView")
            .field("tab_id", &self.tab_id)
            .finish_non_exhaustive()
    }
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
            jobs.retain(|job| {
                matches!(
                    job.phase,
                    TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
                )
            });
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
                && matches!(
                    job.phase,
                    TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
                )
            {
                job.phase = TranscodeJobPhase::Cancelled;
            }
            cx.notify();
            return;
        }
        self.host.services().app(cx).transcode_cancel(job_id);
        cx.notify();
    }

    fn render_job_card(
        &self,
        job: &TranscodeJobRecord,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_id = self.tab_id.as_ref();
        let job_id = job.job_id;
        let count = job.track_ids.len();
        let title_key = if count == 1 {
            "transcode.queue.jobTitleOne"
        } else {
            "transcode.queue.jobTitle"
        };
        let title = self.host.t_args(
            title_key,
            &[
                ("preset", job.preset_id.as_str()),
                ("count", &count.to_string()),
            ],
            cx,
        );
        let (status_key, badge_variant, is_active) = match &job.phase {
            TranscodeJobPhase::Queued => {
                ("transcode.queue.status.queued", BadgeVariant::Neutral, true)
            }
            TranscodeJobPhase::Running { .. } => {
                ("transcode.queue.status.running", BadgeVariant::Ok, true)
            }
            TranscodeJobPhase::Completed(result) => {
                let variant = if result.failed > 0 {
                    BadgeVariant::Warn
                } else {
                    BadgeVariant::Ok
                };
                ("transcode.queue.status.completed", variant, false)
            }
            TranscodeJobPhase::Cancelled => (
                "transcode.queue.status.cancelled",
                BadgeVariant::Warn,
                false,
            ),
            TranscodeJobPhase::Failed(_) => {
                ("transcode.queue.status.failed", BadgeVariant::Err, false)
            }
        };

        let mut header_actions = div()
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(StatusBadge::new(
                SharedString::from(format!("transcode-queue-status-{tab_id}-{job_id}")),
                self.host.t(status_key, cx),
                badge_variant,
                theme,
            ));
        if is_active {
            let cancel_label = self.host.t("transcode.queue.cancelJob", cx);
            header_actions = header_actions.child(
                MonoButton::icon_only(
                    SharedString::from(format!("transcode-queue-cancel-{tab_id}-{job_id}")),
                    IconName::X,
                    cancel_label.clone(),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .accessibility_label(cancel_label)
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_job(job_id, cx))),
            );
        }

        let mut card = SurfaceCard::subtle(theme)
            .id(SharedString::from(format!(
                "transcode-queue-job-{tab_id}-{job_id}"
            )))
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6)
            .p(metrics::SPACE_10)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(metrics::FONT_SIZE_SM)
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .child(observed_text(title)),
                    )
                    .child(header_actions),
            );

        match &job.phase {
            TranscodeJobPhase::Queued => {
                let progress_text = self.host.t_args(
                    "transcode.queue.progress",
                    &[("processed", "0"), ("total", &count.to_string())],
                    cx,
                );
                card = card.child(
                    div()
                        .id(SharedString::from(format!(
                            "transcode-queue-count-{tab_id}-{job_id}"
                        )))
                        .test_support()
                        .aria_label(progress_text.clone())
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .font_features(tabular_font_features())
                        .child(observed_text(progress_text)),
                );
            }
            TranscodeJobPhase::Running {
                processed,
                total,
                current_path,
            } => {
                let percent = if *total == 0 {
                    0.
                } else {
                    100. * *processed as f32 / *total as f32
                };
                let progress_text = self.host.t_args(
                    "transcode.queue.progress",
                    &[
                        ("processed", &processed.to_string()),
                        ("total", &total.to_string()),
                    ],
                    cx,
                );
                card = card
                    .child(
                        MonoProgress::new(
                            SharedString::from(format!(
                                "transcode-queue-progress-{tab_id}-{job_id}"
                            )),
                            theme,
                        )
                        .value(percent)
                        .accessibility_label(progress_text.clone())
                        .color(theme.accent)
                        .w_full()
                        .size(MonoProgressSize::Xs),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "transcode-queue-spinner-{tab_id}-{job_id}"
                                    )))
                                    .test_support()
                                    .child(Spinner::new().xsmall()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "transcode-queue-count-{tab_id}-{job_id}"
                                    )))
                                    .test_support()
                                    .aria_label(progress_text.clone())
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_2)
                                    .font_features(tabular_font_features())
                                    .child(observed_text(progress_text)),
                            ),
                    )
                    .when_some(current_path.as_ref(), |card, path| {
                        let line = self.host.t_args(
                            "transcode.queue.currentFile",
                            &[("file", path.as_str())],
                            cx,
                        );
                        card.child(
                            div()
                                .id(SharedString::from(format!(
                                    "transcode-queue-current-{tab_id}-{job_id}"
                                )))
                                .test_support()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(metrics::FONT_SIZE_2XS)
                                .text_color(theme.fg_3)
                                .child(observed_text(line)),
                        )
                    });
            }
            TranscodeJobPhase::Completed(result) => {
                card = card.child(render_job_result(
                    tab_id,
                    job_id,
                    job.worklist_id,
                    result,
                    &self.host,
                    theme,
                    cx,
                ));
            }
            TranscodeJobPhase::Cancelled => {
                card = card.child(
                    AlertBanner::new(
                        SharedString::from(format!("transcode-queue-cancelled-{tab_id}-{job_id}")),
                        AlertTone::Info,
                        self.host.t("transcode.status.cancelled", cx),
                        "",
                        theme,
                    )
                    .compact(),
                );
            }
            TranscodeJobPhase::Failed(reason) => {
                card = card.child(
                    AlertBanner::new(
                        SharedString::from(format!("transcode-queue-error-{tab_id}-{job_id}")),
                        AlertTone::Err,
                        self.host.t("transcode.error", cx),
                        self.host.t_args(
                            "transcode.queue.errorDetail",
                            &[("reason", reason.as_str())],
                            cx,
                        ),
                        theme,
                    )
                    .compact(),
                );
            }
        }

        card.into_any_element()
    }
}

impl Render for TranscodeQueueView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let tab_id = self.tab_id.clone();
        let jobs = self.jobs_snapshot(cx);
        let active_count = jobs
            .iter()
            .filter(|job| {
                matches!(
                    job.phase,
                    TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
                )
            })
            .count();
        let has_finished = jobs.iter().any(|job| {
            !matches!(
                job.phase,
                TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
            )
        });

        let toolbar_leading = div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .child(Icon::new(IconName::RefreshCw).size(metrics::ICON_SIZE_SM))
            .child(self.host.t("transcode.queue.name", cx))
            .when(active_count > 0, |row| {
                row.child(StatusBadge::new(
                    SharedString::from(format!("transcode-queue-active-{tab_id}")),
                    self.host.t_args(
                        "transcode.queue.activeCount",
                        &[("count", &active_count.to_string())],
                        cx,
                    ),
                    BadgeVariant::Ok,
                    theme,
                ))
            });

        let toolbar_actions = div()
            .id(SharedString::from(format!(
                "transcode-queue-actions-{tab_id}"
            )))
            .test_support()
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .when(has_finished, |actions| {
                actions.child(
                    MonoButton::new(
                        SharedString::from(format!("transcode-queue-clear-{tab_id}")),
                        self.host.t("transcode.queue.clearFinished", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear_finished(cx))),
                )
            });

        let mut body = div().flex().flex_col().gap_2().pb(metrics::SPACE_16);
        if jobs.is_empty() {
            body = body.child(
                EmptyState::new(
                    SharedString::from(format!("transcode-queue-empty-{tab_id}")),
                    IconName::Disc3,
                    self.host.t("transcode.queue.emptyTitle", cx),
                    self.host.t("transcode.queue.emptyBody", cx),
                    theme,
                )
                .density(EmptyDensity::Compact),
            );
        } else {
            for job in &jobs {
                body = body.child(self.render_job_card(job, theme, cx));
            }
        }

        pane_shell(
            SharedString::from(format!("transcode-queue-scroll-{tab_id}")),
            theme,
            toolbar_leading,
            toolbar_actions,
            body,
            cx,
        )
        .id(SharedString::from(format!("transcode-queue-pane-{tab_id}")))
        .test_support()
        .track_focus(&self.focus)
    }
}
