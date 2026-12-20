//! Write-receipt cards with diff, undo, and locate.

use rv_ui_kit::theme::metrics;
use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, IntoElement, Role, SharedString, div, px};
use rv_core::{EditBatchDiff, EditSource, Locale};

use super::message_parts::{
    ToolCallState, ToolStatus, extract_tool_error_text, format_structured_write_summary,
    is_batch_write_tool_name, parse_json_object, resolve_tool_label, result_batch,
};
use super::tool_card::json_details;
use super::{ChatView, DiffFetch};
use rv_components::{
    BadgeVariant, ControlSize, Icon, MonoButton, StatusBadge, SurfaceCard, disclosure_chevron,
};
use rv_ui_kit::theme::mono_font_family;

/// Tallest the inline tag diff grows before it scrolls.
const DIFF_MAX_H: gpui_kit::Pixels = px(240.);

/// The summary a batch's history row is shown with, in the UI locale.
pub(crate) fn stored_batch_summary(
    pane: &ChatView,
    diff: &EditBatchDiff,
    cx: &App,
) -> Option<String> {
    localized_batch_summary(pane.locale(cx), diff)
}

/// UI edits store no prose: a batch-edit panel batch reads as its kind and track count, a
/// single-track edit as "Edit {title}" with the title its edit item recorded, both in
/// `locale`. Older UI rows stored a summary in the locale of the day (batch ones in English);
/// a single-track one still shows it as stored. Agent batches show the summary the agent
/// wrote.
pub(crate) fn localized_batch_summary(locale: Locale, diff: &EditBatchDiff) -> Option<String> {
    let summary = diff.summary.trim();
    match diff.source {
        EditSource::UiBatch => Some(match diff.items.len() {
            1 => rv_i18n::t(locale, "agent.write.uiBatchSummaryOne").to_owned(),
            count => rv_i18n::t_args(
                locale,
                "agent.write.uiBatchSummaryMany",
                &[("count", &count.to_string())],
            ),
        }),
        EditSource::UiSingle if summary.is_empty() => {
            let item = diff.items.first()?;
            let title = item.title.clone().unwrap_or_else(|| {
                Path::new(&item.path).file_name().map_or_else(
                    || item.path.clone(),
                    |name| name.to_string_lossy().into_owned(),
                )
            });
            Some(rv_i18n::t_args(
                locale,
                "agent.write.uiSingleSummary",
                &[("title", &title)],
            ))
        }
        _ => (!summary.is_empty()).then(|| summary.to_owned()),
    }
}

pub(crate) fn render_write_card(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call: &ToolCallState,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let locale = pane.locale(cx);
    let label = resolve_tool_label(locale, &call.name);
    let batch = result_batch(call);
    let batch_id = batch.as_ref().map(|item| item.batch_id);
    let undone = batch_id.is_some_and(|batch_id| pane.undone_batches.contains(&batch_id))
        || batch_id
            .and_then(|bid| pane.diff_state.get(&bid))
            .is_some_and(
                |fetch| matches!(fetch, DiffFetch::Ready(diff) if diff.undone_at.is_some()),
            );
    let affected = batch.as_ref().map(|item| {
        if item.updated_track_ids.is_empty() {
            call.receipt
                .as_ref()
                .filter(|receipt| receipt.batch_id == Some(item.batch_id))
                .map_or(1, |receipt| receipt.track_ids.len().max(1))
        } else {
            item.updated_track_ids.len()
        }
    });
    let structured = (!is_batch_write_tool_name(&call.name))
        .then(|| {
            call.result_content
                .as_deref()
                .and_then(parse_json_object)
                .map(serde_json::Value::Object)
                .and_then(|output| {
                    format_structured_write_summary(locale, &call.name, &call.arguments, &output)
                })
        })
        .flatten();
    let bare_error = (structured.is_none() && call.status == ToolStatus::Error)
        .then(|| extract_tool_error_text(call))
        .flatten();
    let card_id = format!("tool-card-{}-{}", call.name, call.id);
    let border = if !undone && call.status == ToolStatus::Error {
        theme.err.opacity(0.45)
    } else {
        theme.border
    };
    let mut card = SurfaceCard::subtle(theme)
        .id(SharedString::from(card_id))
        .border_override(border)
        .w_full()
        .rounded(metrics::RADIUS_LG)
        .p(metrics::SPACE_12)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .aria_label(SharedString::from(label.clone()))
        .child(header_row(
            pane_entity,
            pane,
            call,
            undone,
            affected,
            batch_id,
            cx,
        ));
    if batch_id.is_some()
        && let Some(summary) = batch_summary_line(pane, call, batch_id, cx)
    {
        card = card.child(
            div()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(summary),
        );
    }
    if batch_id.is_some()
        && pane.conversation.diff_open.contains(&call.id)
        && let Some(batch_id) = batch_id
    {
        card = card.child(diff_section(pane_entity, pane, call, batch_id, cx));
    }
    if !is_batch_write_tool_name(&call.name)
        && let Some(details) = structured.as_ref()
    {
        card = card.child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(details.summary.clone()),
        );
        card = card.child(structured_extra(pane, details, cx));
    }
    if batch_id.is_none() && pane.conversation.details_open.contains(&call.id) {
        card = card.child(json_details(pane, call, cx));
    }
    if let Some(error) = bare_error {
        card = card.child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.err)
                .child(error),
        );
    }
    card.into_any_element()
}

fn structured_extra(
    pane: &ChatView,
    details: &super::message_parts::StructuredWriteDetails,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let mut extra = div().flex().flex_col().gap(metrics::SPACE_4);
    if let Some(dir) = &details.output_dir {
        extra = extra.child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(format!("{}: {dir}", pane.t(cx, "agent.write.outputDir"))),
        );
    }
    if !details.outputs.is_empty() {
        let mut outputs = div().flex().flex_col().gap(metrics::SPACE_4).child(
            div()
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_3)
                .child(pane.t(cx, "agent.write.outputsLabel")),
        );
        for path in &details.outputs {
            outputs = outputs.child(
                div()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.fg_2)
                    .child(path.clone()),
            );
        }
        extra = extra.child(outputs);
    }
    if !details.errors.is_empty() {
        let mut errors = div().flex().flex_col().gap(metrics::SPACE_4).child(
            div()
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.err)
                .child(pane.t(cx, "agent.write.errorsLabel")),
        );
        for message in &details.errors {
            errors = errors.child(
                div()
                    .text_size(metrics::FONT_SIZE_2XS)
                    .text_color(theme.err)
                    .child(message.clone()),
            );
        }
        extra = extra.child(errors);
    }
    extra.into_any_element()
}

fn batch_summary_line(
    pane: &ChatView,
    call: &ToolCallState,
    batch_id: Option<i64>,
    cx: &App,
) -> Option<String> {
    let from_diff = batch_id.and_then(|id| match pane.diff_state.get(&id) {
        Some(DiffFetch::Ready(diff)) => stored_batch_summary(pane, diff, cx),
        _ => None,
    });
    if from_diff.is_some() {
        return from_diff;
    }
    parse_json_object(&call.arguments).and_then(|object| {
        object
            .get("summary")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

fn header_row(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call: &ToolCallState,
    undone: bool,
    affected: Option<usize>,
    batch_id: Option<i64>,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let label = resolve_tool_label(pane.locale(cx), &call.name);
    let badge_variant = if undone {
        BadgeVariant::Neutral
    } else {
        match call.status {
            ToolStatus::Complete => BadgeVariant::Ok,
            ToolStatus::Error => BadgeVariant::Err,
            ToolStatus::Pending | ToolStatus::Running | ToolStatus::Stopped => {
                BadgeVariant::Neutral
            }
        }
    };
    let status = if undone {
        pane.t(cx, "agent.tool.undone")
    } else {
        pane.t(cx, call.status.label_key())
    };
    let count_label = affected.map(|count| {
        if count == 1 {
            pane.t(cx, "agent.write.affectedTracksOne")
        } else {
            pane.t_args(
                cx,
                "agent.write.affectedTracksMany",
                &[("count", &count.to_string())],
            )
        }
    });
    let badge_label = if batch_id.is_some() {
        count_label.unwrap_or_else(|| status.clone())
    } else {
        status.clone()
    };
    let group = div()
        .id(SharedString::from(format!("write-status-{}", call.id)))
        .test_support()
        .role(Role::Status)
        .aria_label(status.clone())
        .flex_row_dir(cx)
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_8)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(label.to_owned()),
        )
        .child(
            StatusBadge::new(
                format!("write-badge-{}", call.id),
                badge_label,
                badge_variant,
                theme,
            )
            .dot(true),
        );
    let mut row = div()
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .child(group);
    let mut actions = div()
        .flex_row_dir(cx)
        .flex_shrink_0()
        .items_center()
        .gap(metrics::SPACE_4);
    if let Some(batch_id) = batch_id {
        let call_id = call.id.clone();
        let diff_open = pane.conversation.diff_open.contains(&call.id);
        let undoing = pane.undo_busy.contains(&batch_id);
        let undo_label = if undone {
            pane.t(cx, "agent.tool.undone")
        } else if undoing {
            pane.t(cx, "agent.tool.undoing")
        } else {
            pane.t(cx, "agent.write.undo")
        };
        let diff_view = pane_entity.clone();
        let undo_view = pane_entity.clone();
        actions = actions
            .child(
                MonoButton::new(
                    format!("write-diff-toggle-{}", call.id),
                    pane.t(cx, "agent.write.diffToggle"),
                )
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .icon(Icon::new(disclosure_chevron(diff_open, cx)))
                .aria_expanded(diff_open)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    diff_view.update(cx, |pane, cx| pane.toggle_diff(&call_id, batch_id, cx));
                }),
            )
            .child(
                MonoButton::new(format!("write-undo-{}", call.id), undo_label)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .icon(Icon::new(IconName::Undo2))
                    .disabled(undone || undoing)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        undo_view.update(cx, |pane, cx| pane.undo_write(batch_id, cx));
                    }),
            );
    } else {
        let open = pane.conversation.details_open.contains(&call.id);
        let call_id = call.id.clone();
        let toggle = if open {
            pane.t(cx, "agent.tool.details.hide")
        } else {
            pane.t(cx, "agent.tool.details.show")
        };
        let details_view = pane_entity.clone();
        actions = actions.child(
            MonoButton::new(format!("write-details-{}", call.id), toggle)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .icon(Icon::new(disclosure_chevron(open, cx)))
                .aria_expanded(open)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    details_view.update(cx, |pane, cx| pane.toggle_write_details(&call_id, cx));
                }),
        );
    }
    row = row.child(actions);
    row.into_any_element()
}

fn diff_section(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call: &ToolCallState,
    batch_id: i64,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let body = match pane.diff_state.get(&batch_id) {
        None | Some(DiffFetch::Loading) => div()
            .child(pane.t(cx, "agent.write.diffLoading"))
            .into_any_element(),
        Some(DiffFetch::Failed(message)) => {
            let retry_batch = batch_id;
            let retry_view = pane_entity.clone();
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(format!("{} {message}", pane.t(cx, "agent.write.diffError")))
                .child(
                    MonoButton::new(
                        format!("write-diff-retry-{}", call.id),
                        pane.t(cx, "agent.write.diffRetry"),
                    )
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        retry_view.update(cx, |pane, cx| pane.retry_diff(retry_batch, cx));
                    }),
                )
                .into_any_element()
        }
        Some(DiffFetch::Ready(diff)) => render_diff_items(pane_entity, pane, call, diff, cx),
    };
    div()
        .id(SharedString::from(format!("write-diff-{}", call.id)))
        .test_support()
        .max_h(DIFF_MAX_H)
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_8)
        .text_size(metrics::FONT_SIZE_SM)
        .child(body)
        .into_any_element()
}

fn render_diff_items(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call: &ToolCallState,
    diff: &EditBatchDiff,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let items: Vec<_> = diff
        .items
        .iter()
        .filter(|item| !item.diffs.is_empty() || item.cover_changed)
        .collect();
    if items.is_empty() {
        return div()
            .child(pane.t(cx, "agent.write.diffEmpty"))
            .into_any_element();
    }
    let mut list = div().flex().flex_col().gap(metrics::SPACE_8);
    for item in items {
        let name = Path::new(&item.path)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(item.path.as_str())
            .to_owned();
        let track_id = item.track_id;
        let call_id = call.id.clone();
        let mut card = SurfaceCard::recessed(theme)
            .id(SharedString::from(format!(
                "write-track-{call_id}-{track_id}"
            )))
            .role(Role::Group)
            .aria_label(name.clone())
            .rounded(metrics::RADIUS_SM)
            .p(metrics::SPACE_8)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(metrics::FONT_SIZE_SM)
                            .child(name.clone()),
                    )
                    .child(locate_button(
                        pane_entity,
                        pane,
                        &call_id,
                        track_id,
                        &name,
                        &theme,
                        cx,
                    )),
            );
        if item.cover_changed {
            card = card.child(StatusBadge::new(
                format!("write-cover-badge-{call_id}-{track_id}"),
                pane.t(cx, "agent.write.coverChanged"),
                BadgeVariant::Cue,
                theme,
            ));
        }
        for field in &item.diffs {
            let before = join_values(&field.before);
            let after = join_values(&field.after);
            let empty = pane.t(cx, "agent.write.emptyValue");
            let before_text = if before.is_empty() {
                empty.clone()
            } else {
                before
            };
            let after_text = if after.is_empty() { empty } else { after };
            let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
            let arrow_icon = if rtl {
                IconName::ArrowLeft
            } else {
                IconName::ArrowRight
            };
            let field_label = format!("{before_text} → {after_text}");
            card = card.child(
                div()
                    .id(SharedString::from(format!(
                        "write-field-{}-{}-{}",
                        call.id, item.track_id, field.key
                    )))
                    .test_support()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .text_size(metrics::FONT_SIZE_XS)
                    .aria_label(SharedString::from(field_label))
                    .child(format!("{}: ", field.key))
                    .child(
                        div()
                            .min_w_0()
                            .text_color(theme.fg_3)
                            .line_through()
                            .child(before_text),
                    )
                    .child(Icon::new(arrow_icon).xsmall().text_color(theme.fg_3))
                    .child(div().min_w_0().text_color(theme.fg).child(after_text)),
            );
        }
        list = list.child(card);
    }
    list.into_any_element()
}

fn locate_button(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    call_id: &str,
    track_id: i64,
    name: &str,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &App,
) -> AnyElement {
    let enabled = pane.locating_track.is_none();
    let label = pane.t(cx, "agent.write.locateTrack");
    let aria = pane.t_args(cx, "agent.write.locateTrackAria", &[("name", name)]);
    let view = pane_entity.clone();
    MonoButton::new(format!("write-locate-{call_id}-{track_id}"), label)
        .size(ControlSize::Compact)
        .build(theme, cx)
        .icon(Icon::new(IconName::Crosshair))
        .disabled(!enabled)
        .accessibility_label(aria)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            view.update(cx, |pane, cx| pane.locate_written_track(track_id, cx));
        })
        .into_any_element()
}

fn join_values(values: &[String]) -> String {
    values.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::EditBatchDiffItem;

    fn diff(source: EditSource, summary: &str, titles: &[Option<&str>]) -> EditBatchDiff {
        EditBatchDiff {
            batch_id: 1,
            source,
            summary: summary.into(),
            created_at: String::new(),
            undone_at: None,
            items: titles
                .iter()
                .enumerate()
                .map(|(index, title)| EditBatchDiffItem {
                    track_id: index as i64 + 1,
                    path: format!("/music/{index}.flac"),
                    diffs: Vec::new(),
                    cover_changed: false,
                    title: title.map(str::to_owned),
                })
                .collect(),
        }
    }

    #[test]
    fn ui_history_rows_localize_at_display_and_legacy_rows_keep_their_text() {
        let (en, zh) = (Locale::EnUs, Locale::ZhHans);
        let single = diff(EditSource::UiSingle, "", &[Some("Song")]);
        assert_eq!(
            localized_batch_summary(en, &single).as_deref(),
            Some("Edit Song")
        );
        let zh_summary = localized_batch_summary(zh, &single);
        assert_eq!(
            zh_summary,
            Some(rv_i18n::t_args(
                zh,
                "agent.write.uiSingleSummary",
                &[("title", "Song")]
            ))
        );
        assert_ne!(zh_summary.as_deref(), Some("Edit Song"));
        // Without a recorded title the row names the file.
        assert_eq!(
            localized_batch_summary(en, &diff(EditSource::UiSingle, "", &[None])).as_deref(),
            Some("Edit 0.flac")
        );
        // A row saved before UI edits went locale-neutral shows the text it stored.
        assert_eq!(
            localized_batch_summary(zh, &diff(EditSource::UiSingle, "Edit Old", &[None]))
                .as_deref(),
            Some("Edit Old")
        );
        // UI batches read as kind and count, legacy English rows included.
        assert_eq!(
            localized_batch_summary(
                en,
                &diff(EditSource::UiBatch, "Batch edit 2 tracks", &[None, None])
            )
            .as_deref(),
            Some("Batch edit (2 tracks)")
        );
        // Agent batches show what the agent wrote.
        assert_eq!(
            localized_batch_summary(zh, &diff(EditSource::Agent, " Fix tags ", &[None])).as_deref(),
            Some("Fix tags")
        );
        assert_eq!(
            localized_batch_summary(en, &diff(EditSource::Agent, "  ", &[None])),
            None
        );
    }
}
