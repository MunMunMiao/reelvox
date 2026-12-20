//! Fenced code cards with language labels and copy feedback.

use super::ChatView;
use super::transcript_cache::CachedCodeBlock;
use gpui_kit::base::text::{TextView, TextViewStyle};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, IntoElement, SharedString, StyleRefinement, div, px};
use rv_components::CodeCard;
use rv_ui_kit::theme::MonoTheme;

#[derive(Clone)]
pub(super) struct CodeBlockData {
    pub(super) offset: usize,
    pub(super) lang: String,
    pub(super) code: String,
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed one message's cached code-block state and localized labels"
)]
pub(super) fn render_code_block(
    entity: &Entity<ChatView>,
    data: &CodeBlockData,
    code_blocks: &[CachedCodeBlock],
    message_key: &str,
    index: usize,
    renderer_style: &TextViewStyle,
    card_theme: MonoTheme,
    fallback: &str,
    copy_label: &str,
    copied_label: &str,
    window: &mut gpui_kit::Window,
    app_cx: &mut App,
) -> AnyElement {
    let id = format!("chat-code-copy-{message_key}-{index}");
    let scroll = window
        .use_keyed_state(
            SharedString::from(format!("chat-code-scroll-state-{message_key}-{index}")),
            app_cx,
            |_, _| gpui_kit::ScrollHandle::default(),
        )
        .read(app_cx)
        .clone();
    let cached_block = code_blocks
        .binary_search_by_key(&data.offset, |block| block.offset)
        .ok()
        .map(|block_idx| &code_blocks[block_idx]);
    let shown: SharedString = cached_block
        .map(|block| {
            if block.lang.is_empty() || block.lang.eq_ignore_ascii_case("plaintext") {
                SharedString::from(fallback.to_owned())
            } else {
                block.lang.clone()
            }
        })
        .unwrap_or_else(|| {
            let trimmed = data.lang.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("plaintext") {
                SharedString::from(fallback.to_owned())
            } else {
                SharedString::from(trimmed.to_owned())
            }
        });
    let copied = entity.read(app_cx).copied_code.contains_key(&id);
    let label = if copied {
        copied_label.to_owned()
    } else {
        copy_label.to_owned()
    };
    let entity = entity.clone();
    let code_for_click: SharedString = cached_block
        .map(|block| block.code.clone())
        .unwrap_or_else(|| SharedString::from(data.code.clone()));
    let fenced: SharedString = cached_block
        .map(|block| block.fenced.clone())
        .unwrap_or_else(|| {
            let trimmed = data.lang.trim();
            SharedString::from(format!("```{trimmed}\n{}\n```", data.code))
        });
    let inner = renderer_style.clone().with_code_block(
        StyleRefinement::default()
            .p(px(0.))
            .border_0()
            .bg(gpui_kit::transparent_black())
            .rounded(px(0.))
            .text_left()
            .whitespace_nowrap(),
    );
    let copy_id = SharedString::from(id);
    CodeCard::new(
        SharedString::from(format!("chat-code-card-{message_key}-{index}")),
        shown,
        code_for_click,
        card_theme,
    )
    .lang_id(SharedString::from(format!(
        "chat-code-lang-{message_key}-{index}"
    )))
    .copy_id(copy_id.clone())
    .scroll_id(SharedString::from(format!(
        "chat-code-scroll-{message_key}-{index}"
    )))
    .copy_label(label)
    .copied(copied)
    .on_copied(move |_, cx| {
        entity.update(cx, |pane, cx| {
            pane.note_code_copied(copy_id.to_string(), cx)
        });
    })
    .scroll_handle(scroll)
    .body(
        TextView::markdown(
            SharedString::from(format!("md-code-{message_key}-{index}")),
            fenced,
        )
        .style(inner)
        // Let the scroll handle measure the code's intrinsic width.
        .flex_none()
        .min_w_full()
        .code_block_actions(|_, _, _| div())
        .selectable(true),
    )
    .into_any_element()
}
