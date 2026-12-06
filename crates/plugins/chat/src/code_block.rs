//! Fenced code cards with language labels and copy feedback.

use super::ChatView;
use super::transcript_cache::CachedCodeBlock;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, IntoElement, SharedString, StyleRefinement, div, px};
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;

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
    let copy_id = id.clone();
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
    let mut inner = renderer_style.clone();
    inner.code_block = StyleRefinement::default()
        .border_0()
        .bg(gpui_kit::transparent_black())
        .rounded(px(0.))
        .text_left()
        .whitespace_nowrap();
    let card = div()
        .w_full()
        .min_w(px(0.))
        .rounded(px(card_theme.radius_lg))
        .border_1()
        .border_color(card_theme.border)
        .bg(card_theme.surface_code)
        .overflow_hidden()
        .child(
            div()
                .px(metrics::SPACE_14)
                .pt(metrics::SPACE_8)
                .pb(metrics::SPACE_4)
                .bg(card_theme.bg_chrome)
                .border_b(px(1.))
                .border_color(card_theme.border)
                .flex_row_dir(app_cx)
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "chat-code-lang-{message_key}-{index}"
                        )))
                        .test_support()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(card_theme.fg_3)
                        .aria_label(shown.clone())
                        .test_text(shown.clone())
                        .child(shown),
                )
                .child(
                    Clipboard::new(SharedString::from(id))
                        .small()
                        .value(code_for_click)
                        .accessibility_label(label.clone())
                        .tooltip(label)
                        .on_copied(move |_, _, cx| {
                            entity
                                .update(cx, |pane, cx| pane.note_code_copied(copy_id.clone(), cx));
                        }),
                ),
        )
        .child(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "chat-code-scroll-{message_key}-{index}"
                        )))
                        .test_support()
                        .track_scroll(&scroll)
                        .flex()
                        .w_full()
                        .min_w_0()
                        .text_left()
                        .overflow_x_scroll()
                        .pb(metrics::SPACE_6)
                        .child(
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
                        ),
                )
                .child(
                    div().absolute().inset_0().child(
                        Scrollbar::horizontal(&scroll)
                            .id(SharedString::from(format!(
                                "chat-code-scrollbar-{message_key}-{index}"
                            )))
                            .mode(ScrollbarMode::Always)
                            .viewport_from_layout(),
                    ),
                ),
        );

    card.into_any_element()
}
