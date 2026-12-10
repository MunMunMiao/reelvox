//! Per-file transcode results and follow-up actions for `TranscodeQueueView`.

use std::path::Path;

use gpui_kit::base::{Disableable, LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ParentElement, SharedString, Styled, div, px};
use rv_core::{TranscodeOutcomeStatus, TranscodeTracksResult};
use rv_plugin_api::PluginHost;
use rv_plugin_api::pane::observed_text;
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

pub(super) fn render_job_result(
    tab_id: &str,
    job_id: u64,
    worklist_id: Option<i64>,
    result: &TranscodeTracksResult,
    host: &PluginHost,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let summary = host.t_args(
        "transcode.resultSummary",
        &[
            ("succeeded", &result.completed.to_string()),
            ("failed", &result.failed.to_string()),
        ],
        cx,
    );
    let worklists = host.services().worklists(cx);
    let target_worklist_id = match worklist_id {
        Some(id) => worklists.iter().any(|list| list.id == id).then_some(id),
        None => host
            .services()
            .active_worklist_id(cx)
            .filter(|id| worklists.iter().any(|list| list.id == *id))
            .or_else(|| worklists.first().map(|list| list.id)),
    };
    let can_import = target_worklist_id.is_some();
    let tone = if result.failed > 0 {
        AlertTone::Warn
    } else {
        AlertTone::Info
    };
    let mut column = div().flex().flex_col().gap_1().child(
        AlertBanner::new(
            SharedString::from(format!("transcode-queue-result-banner-{tab_id}-{job_id}")),
            tone,
            summary,
            "",
            theme,
        )
        .compact(),
    );
    if result.skipped > 0 {
        column = column.child(observed_text(format!(
            "{}: {}",
            host.t("transcode.skipped", cx),
            result.skipped
        )));
    }
    for (index, outcome) in result.outcomes.iter().enumerate() {
        let (label_key, variant) = match outcome.status {
            TranscodeOutcomeStatus::Completed => ("transcode.status.completed", BadgeVariant::Ok),
            TranscodeOutcomeStatus::Failed => ("transcode.status.failed", BadgeVariant::Err),
            TranscodeOutcomeStatus::Skipped => ("transcode.skipped", BadgeVariant::Warn),
        };
        let output = outcome.output_path.clone().unwrap_or_default();
        column = column.child(
            div()
                .id(SharedString::from(format!(
                    "transcode-outcome-{tab_id}-{job_id}-{index}"
                )))
                .test_support()
                .flex()
                .flex_col()
                .gap_1()
                .child(StatusBadge::new(
                    SharedString::from(format!(
                        "transcode-outcome-badge-{tab_id}-{job_id}-{index}"
                    )),
                    host.t(label_key, cx),
                    variant,
                    theme,
                ))
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .font_family(mono_font_family(cx))
                        .text_size(metrics::FONT_SIZE_2XS)
                        .child(observed_text(outcome.source_path.clone())),
                )
                .when(!output.is_empty(), |this| {
                    this.child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .font_family(mono_font_family(cx))
                            .text_size(metrics::FONT_SIZE_2XS)
                            .child(observed_text(output.clone())),
                    )
                })
                .children(outcome.error_message.clone().map(|message| {
                    div()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.err)
                        .child(observed_text(message))
                }))
                .when(
                    outcome.status == TranscodeOutcomeStatus::Completed && !output.is_empty(),
                    |this| {
                        let reveal_path = output.clone();
                        let import_path = output.clone();
                        let reveal_host = host.clone();
                        let import_host = host.clone();
                        this.child(
                            div()
                                .flex_row_dir(cx)
                                .flex_wrap()
                                .gap_1()
                                .child(
                                    MonoButton::new(
                                        SharedString::from(format!(
                                            "transcode-reveal-{tab_id}-{job_id}-{index}"
                                        )),
                                        host.t(
                                            if cfg!(target_os = "macos") {
                                                "transcode.revealMac"
                                            } else {
                                                "transcode.revealOther"
                                            },
                                            cx,
                                        ),
                                    )
                                    .size(MonoButtonSize::Xs)
                                    .build(&theme, cx)
                                    .on_click(
                                        move |_, _, cx| {
                                            let services = reveal_host.services();
                                            if services
                                                .app(cx)
                                                .shell_hooks()
                                                .reveal_in_file_manager(Path::new(&reveal_path))
                                                .is_err()
                                            {
                                                services.push_toast(
                                                    reveal_host.t("transcode.revealError", cx),
                                                    ToastTone::Err,
                                                    cx,
                                                );
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    MonoButton::new(
                                        SharedString::from(format!(
                                            "transcode-import-{tab_id}-{job_id}-{index}"
                                        )),
                                        host.t("transcode.importOutput", cx),
                                    )
                                    .variant(MonoButtonVariant::Primary)
                                    .size(MonoButtonSize::Xs)
                                    .build(&theme, cx)
                                    .disabled(!can_import)
                                    .on_click(
                                        move |_, _, cx| {
                                            if let Some(worklist_id) = target_worklist_id {
                                                import_host.services().import_paths_to_worklist(
                                                    vec![import_path.clone()],
                                                    Some(worklist_id),
                                                    cx,
                                                );
                                            }
                                        },
                                    ),
                                ),
                        )
                    },
                ),
        );
    }
    column.into_any_element()
}
