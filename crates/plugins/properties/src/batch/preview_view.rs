//! Live diff preview table and batch-edit warnings.
use rv_ui_kit::components::MonoButton;

use super::*;
use rv_ui_kit::theme::metrics;

/// Fixed height of every virtualized batch-preview row (`uniform_list` requires uniform rows).
const PREVIEW_ROW_H: gpui_kit::Rems = metrics::CONTROL_H_LG;

impl BatchView {
    pub(super) fn render_preview(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let pane = cx.entity();
        let only = self.draft.only_changed;
        let mut column = div().flex().flex_col().gap_2().child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .flex_wrap()
                .gap_1()
                .justify_flex_end()
                .when(self.preview.is_none(), |header| {
                    header
                        .justify_between()
                        .child(self.host.t("properties.batch.previewHeading", cx))
                })
                .child({
                    let only_label = self.host.t("properties.batch.onlyChanged", cx);
                    MonoCheckbox::new(SharedString::from(format!("multi-only-changed-{tab_id}")))
                        .xsmall()
                        .checked(only)
                        .accessibility_label(only_label.clone())
                        .child(observed_text(only_label))
                        .on_change(move |_, _w, cx| {
                            pane.update(cx, |this, cx| {
                                this.draft.only_changed = !this.draft.only_changed;
                                this.rebuild_filtered_preview();
                                this.persist_draft(cx);
                                cx.notify();
                            });
                        })
                }),
        );
        if self.preview_loading {
            column = column.child(
                div()
                    .id(SharedString::from(format!(
                        "multi-preview-loading-{tab_id}"
                    )))
                    .test_support()
                    .child(observed_text(
                        self.host.t("properties.batch.previewLoading", cx),
                    )),
            );
        }
        if let Some(error) = &self.preview_error {
            let pane = cx.entity();
            column = column.child(
                AlertBanner::new(
                    SharedString::from(format!("multi-preview-error-{tab_id}")),
                    AlertTone::Err,
                    self.host
                        .t_args("properties.batch.previewError", &[("reason", error)], cx),
                    "",
                    theme,
                )
                .action(
                    MonoButton::new(
                        SharedString::from(format!("multi-preview-retry-{tab_id}")),
                        self.host.t("inspector.action.retry", cx),
                    )
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        pane.update(cx, |this, cx| {
                            this.preview_key = None;
                            this.ensure_preview(cx);
                            cx.notify();
                        })
                    }),
                ),
            );
        }
        if let Some(preview) = &self.preview {
            let changed = preview
                .items
                .iter()
                .filter(|item| !item.diffs.is_empty() || item.cover_changed)
                .count();
            column = column.child(
                div()
                    .id(SharedString::from(format!(
                        "multi-preview-summary-{tab_id}"
                    )))
                    .test_support()
                    .font_features(tabular_font_features())
                    .aria_label(SharedString::from(self.host.t_args(
                        "properties.batch.previewSummary",
                        &[
                            ("changed", &changed.to_string()),
                            ("total", &preview.items.len().to_string()),
                        ],
                        cx,
                    )))
                    .child(self.host.t_args(
                        "properties.batch.previewSummary",
                        &[
                            ("changed", &changed.to_string()),
                            ("total", &preview.items.len().to_string()),
                        ],
                        cx,
                    )),
            );
            if !preview.warnings.is_empty() {
                column = column.child(StatusBadge::new(
                    SharedString::from(format!("multi-preview-warnings-{tab_id}")),
                    self.host.t_args(
                        "properties.batch.previewWarnings",
                        &[("count", &preview.warnings.len().to_string())],
                        cx,
                    ),
                    BadgeVariant::Warn,
                    theme,
                ));
                for (index, warning) in preview.warnings.iter().enumerate() {
                    column = column.child(AlertBanner::new(
                        SharedString::from(format!("multi-warning-{tab_id}-{index}")),
                        AlertTone::Warn,
                        warning_title(warning.kind, &self.host, cx),
                        warning.message.clone(),
                        theme,
                    ));
                }
            }
            if self.filtered_preview.is_empty() {
                let empty = self.host.t("properties.batch.previewEmptyFiltered", cx);
                column = column.child(
                    div()
                        .id(SharedString::from(format!(
                            "multi-preview-empty-filtered-{tab_id}"
                        )))
                        .test_support()
                        .aria_label(SharedString::from(empty.clone()))
                        .child(empty),
                );
            } else {
                let row_count = self.filtered_preview.len();
                let pane = cx.entity();
                let row_tab_id = tab_id.to_owned();
                let row_h = PREVIEW_ROW_H.to_pixels(metrics::app_rem_size(cx));
                column = column.child(preview_table(
                    format!("multi-preview-table-{tab_id}"),
                    self.host.t("properties.batch.previewHeading", cx),
                    [
                        self.host.t("properties.batch.diffTrack", cx),
                        self.host.t("properties.batch.previewHeading", cx),
                    ],
                    row_count,
                    row_h,
                    &self.preview_scroll,
                    move |range, _window, cx| {
                        let this = pane.read(cx);
                        let Some(preview) = this.preview.as_ref() else {
                            return Vec::new();
                        };
                        let rtl = this.host.services().is_rtl(cx);
                        let mono = rv_ui_kit::theme::mono_font_family(cx);
                        range
                            .filter_map(|visible_index| {
                                let &item_index = this.filtered_preview.get(visible_index)?;
                                let item = preview.items.get(item_index)?;
                                let title = this
                                    .tracks
                                    .get(&item.track_id)
                                    .and_then(|track| track.row.title.clone())
                                    .unwrap_or_else(|| item.path.clone());
                                let mut diffs = item
                                    .diffs
                                    .iter()
                                    .map(|diff| {
                                        if rtl {
                                            format!(
                                                "{}: {} ← {}",
                                                diff.key,
                                                show_values(&diff.after),
                                                show_values(&diff.before)
                                            )
                                        } else {
                                            format!(
                                                "{}: {} → {}",
                                                diff.key,
                                                show_values(&diff.before),
                                                show_values(&diff.after)
                                            )
                                        }
                                    })
                                    .collect::<Vec<_>>();
                                if item.cover_changed {
                                    diffs.push(this.host.t("properties.batch.diffNewCover", cx));
                                }
                                Some(
                                    div()
                                        .id(SharedString::from(format!(
                                            "multi-diff-{row_tab_id}-{}",
                                            item.track_id
                                        )))
                                        .test_support()
                                        .role(Role::Row)
                                        .aria_label(SharedString::from(diffs.join(" | ")))
                                        .h(PREVIEW_ROW_H)
                                        .w_full()
                                        .grid()
                                        .grid_cols(2)
                                        .items_center()
                                        .gap_2()
                                        .px_2()
                                        .border_t_1()
                                        .border_color(theme.border)
                                        .child(
                                            grid_cell(0, 2, cx)
                                                .id("track")
                                                .role(Role::Cell)
                                                .test_support()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(observed_text(title)),
                                        )
                                        .child(
                                            grid_cell(1, 2, cx)
                                                .id("diff")
                                                .role(Role::Cell)
                                                .test_support()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .font_family(mono.clone())
                                                .text_size(metrics::FONT_SIZE_2XS)
                                                .child(observed_text(diffs.join(" · "))),
                                        )
                                        .into_any_element(),
                                )
                            })
                            .collect()
                    },
                    theme,
                    cx,
                ));
            }
        } else if !self.preview_loading && self.preview_error.is_none() {
            column = column.child(self.host.t("properties.batch.previewPrompt", cx));
        }
        column.into_any_element()
    }
}

fn warning_title(kind: BatchEditWarningKind, host: &PluginHost, cx: &App) -> String {
    let key = match kind {
        BatchEditWarningKind::Readonly => "properties.batch.warning.readOnly",
        BatchEditWarningKind::Missing => "properties.batch.warning.missing",
        BatchEditWarningKind::ShortenReadonly => "properties.batch.warning.readOnly",
        BatchEditWarningKind::WmaMultiValue => "properties.batch.warning.wmaLimited",
        BatchEditWarningKind::CueCoverUnsupported => "properties.batch.warning.cueCoverUnsupported",
        BatchEditWarningKind::CueFieldIgnored => "inspector.cue.fieldReadOnly",
    };
    host.t(key, cx)
}

fn show_values(values: &[String]) -> String {
    if values.is_empty() {
        empty_mark().to_owned()
    } else {
        values.join(", ")
    }
}
