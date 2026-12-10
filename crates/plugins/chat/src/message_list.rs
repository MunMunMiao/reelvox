//! Transcript, Scheme A markdown, and the usage footer.

use super::ChatView;
use super::code_block::CodeBlockData;
use super::message_actions::{assistant_footer, error_banner, track_actions_hover, user_bubble};
use super::message_parts::MessagePart;
use super::thinking_trace::render_activity;
use super::transcript_cache::{
    CachedCodeBlock, CachedMessage, CachedSegment, ResolvedMarkdownLink,
};
use super::transcript_scroller::{TranscriptRow, TranscriptSnapshot};
use super::write_receipt::render_write_card;
use gpui_kit::assets::IconName;
use gpui_kit::base::text::MarkdownExtensions;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::button::ButtonRounded;
use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::{MarkdownNode, TextView, TextViewStyle, markdown_ast::Node};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, IntoElement, Pixels, Role, SharedString, StyleRefinement, div, px,
};
use rv_app::is_safe_external_url;
use rv_ui_kit::components::{
    Disclosure, DisclosureChevron, MonoButton, MonoButtonSize, SurfaceCard,
};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::{MonoTheme, tabular_font_features};
use std::sync::Arc;

/// Gap between markdown paragraphs: `metrics::SPACE_12` at GPUI's 16 px rem
/// (`TextViewStyle::paragraph_gap` is typed in rems).
const PARAGRAPH_GAP: gpui_kit::Rems = gpui_kit::rems(0.75);

pub(crate) fn render_message_list(
    pane: &mut ChatView,
    _window: &mut gpui_kit::Window,
    cx: &mut Context<ChatView>,
) -> AnyElement {
    let theme = pane.theme(cx);
    let scroller = pane.ensure_transcript_scroller(cx);
    pane.sync_active_transcript_scroller(false, cx);
    let snapshot: TranscriptSnapshot = pane.conversation.scroller_sync.snapshot.clone();
    let scrolled_up = scroller.read(cx).is_scrolled_up();
    let pane_entity = cx.entity();
    let scroller_id = SharedString::from(format!(
        "chat-transcript-scroller-{}",
        scroller.entity_id().as_u64()
    ));

    let message_scroller = MessageScroller::new(scroller_id, scroller.clone(), {
        let pane_entity = pane_entity.clone();
        move |index, window, cx| {
            let Some(row) = snapshot.rows.get(index) else {
                return div().into_any_element();
            };
            #[cfg(any(test, feature = "test-support"))]
            {
                pane_entity
                    .read(cx)
                    .conversation
                    .perf
                    .borrow_mut()
                    .rendered_rows += 1;
            }
            div()
                .w_full()
                .max_w(super::TRANSCRIPT_MAX_W)
                .mx_auto()
                .child(render_transcript_row(
                    &pane_entity,
                    row,
                    &snapshot.messages,
                    window,
                    cx,
                ))
                .into_any_element()
        }
    })
    .jump_button(false)
    .with_list_style(
        StyleRefinement::default()
            .pt(metrics::SPACE_16)
            .pb(metrics::SPACE_6),
    )
    .with_row_style(StyleRefinement::default().pb(metrics::SPACE_16));

    let scroller_for_prepaint = scroller;
    let pane_for_prepaint = pane_entity;
    div()
        .id("chat-transcript-frame")
        .test_support()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(
            div()
                .id("chat-transcript")
                .test_support()
                .track_focus(&pane.transcript_focus)
                .size_full()
                .min_h_0()
                .aria_label(SharedString::from(pane.t(cx, "agent.transcript.label")))
                .on_key_down(cx.listener(|pane, event: &gpui_kit::KeyDownEvent, _, cx| {
                    if pane.handle_transcript_key(event.keystroke.key.as_str(), cx) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .size_full()
                        .min_h_0()
                        .on_children_prepainted(move |_, _, cx| {
                            if scroller_for_prepaint.read(cx).is_scrolled_up() != scrolled_up {
                                let pane_entity = pane_for_prepaint.clone();
                                cx.defer(move |cx| {
                                    pane_entity.update(cx, |pane, cx| {
                                        if pane.sync_jump_button_visibility(cx) {
                                            cx.notify();
                                        }
                                    });
                                });
                            }
                        })
                        .child(message_scroller),
                ),
        )
        .when(scrolled_up, |this| {
            let jump = pane.t(cx, "agent.transcript.jump");
            this.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(metrics::SPACE_12)
                    .flex()
                    .justify_center()
                    .child(
                        SurfaceCard::floating_pill("chat-jump-to-bottom-shell", theme)
                            .animated_enter(true)
                            .child(
                                MonoButton::icon_only(
                                    "chat-jump-to-bottom",
                                    IconName::ArrowDown,
                                    jump,
                                )
                                .size(MonoButtonSize::Md)
                                .build(&theme, cx)
                                .rounded(ButtonRounded::Size(metrics::RADIUS_FULL))
                                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation()
                                })
                                .on_click(cx.listener(
                                    |pane, _, window, cx| {
                                        cx.stop_propagation();
                                        pane.transcript_focus.focus(window, cx);
                                        pane.jump_to_bottom(cx);
                                    },
                                )),
                            ),
                    ),
            )
        })
        .into_any_element()
}

fn render_transcript_row(
    pane_entity: &Entity<ChatView>,
    row: &TranscriptRow,
    messages: &[Arc<CachedMessage>],
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    match row {
        TranscriptRow::LoadEarlier => {
            let pane = pane_entity.read(cx);
            let theme = pane.theme(cx);
            let loading_older = pane.conversation.loading_older;
            let label = if loading_older {
                pane.t(cx, "agent.transcript.loadingEarlier")
            } else {
                pane.t(cx, "agent.transcript.loadEarlier")
            };
            let load_view = pane_entity.clone();
            MonoButton::new("chat-load-earlier", label)
                .size(MonoButtonSize::Xs)
                .build_base(&theme)
                .disabled(loading_older)
                .on_click(move |_, _, cx| load_view.update(cx, |pane, cx| pane.load_earlier(cx)))
                .into_any_element()
        }
        TranscriptRow::Message {
            index,
            is_last_assistant,
        } => match messages.get(*index) {
            Some(message) => render_message(
                pane_entity,
                *index,
                message.as_ref(),
                *is_last_assistant,
                window,
                cx,
            ),
            None => div().into_any_element(),
        },
        TranscriptRow::StreamingStatus { compacting } => {
            let pane = pane_entity.read(cx);
            let theme = pane.theme(cx);
            let (id, key) = if *compacting {
                ("chat-compacting-status", "agent.compaction.running")
            } else {
                ("chat-streaming-status", "agent.status.streaming")
            };
            let label = pane.t(cx, key);
            div()
                .id(id)
                .test_support()
                .role(Role::Status)
                .aria_label(SharedString::from(label.clone()))
                .child(
                    ShimmerText::new(label)
                        .id(SharedString::from(format!("{id}-shimmer")))
                        .duration(rv_ui_kit::motion::dur_shimmer())
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_2),
                )
                .into_any_element()
        }
        TranscriptRow::ErrorBanner => {
            let pane = pane_entity.read(cx);
            error_banner(pane_entity, pane, cx)
        }
        TranscriptRow::LiveStatus { label } => {
            let pane = pane_entity.read(cx);
            let theme = pane.theme(cx);
            let completed = *label == pane.t(cx, "agent.announce.completed");
            div()
                .id("chat-live-status")
                .test_support()
                .role(Role::Status)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_2)
                .aria_label(SharedString::from(label.clone()))
                .when(completed, |this| {
                    this.w_0().h_0().overflow_hidden().opacity(0.)
                })
                .when(!completed, |this| this.child(label.clone()))
                .into_any_element()
        }
    }
}

fn render_message(
    pane_entity: &Entity<ChatView>,
    index: usize,
    message: &CachedMessage,
    is_last_assistant: bool,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    match message {
        CachedMessage::User { content, .. } => user_bubble(pane_entity, index, content, window, cx),
        CachedMessage::CompactionDivider { id, summary, .. } => {
            let pane = pane_entity.read(cx);
            compaction(pane_entity, pane, index, id.as_ref(), summary.clone(), cx)
        }
        CachedMessage::Assistant {
            id,
            parts,
            segments,
            plain_text,
            streaming,
            usage,
            latency_ms,
            tps,
            ..
        } => assistant_message(
            pane_entity,
            index,
            AssistantBits {
                id,
                parts,
                segments,
                plain_text: plain_text.clone(),
                streaming: *streaming,
                usage: usage.as_ref(),
                latency_ms: *latency_ms,
                tps: *tps,
                is_last: is_last_assistant,
            },
            window,
            cx,
        ),
    }
}

fn compaction(
    pane_entity: &Entity<ChatView>,
    pane: &ChatView,
    index: usize,
    id: &str,
    summary: SharedString,
    cx: &App,
) -> AnyElement {
    let theme = pane.theme(cx);
    let open = pane.conversation.compaction_open.contains(id);
    let label = pane.t(cx, "agent.compaction.completedUnknown");
    let divider_id = id.to_owned();
    let toggle_view = pane_entity.clone();
    Disclosure::new(
        format!("agent-compaction-divider-{index}"),
        format!("compaction-toggle-{divider_id}"),
        theme,
    )
    .open(open)
    .chevron(DisclosureChevron::None)
    .aria_label(label.clone())
    .trigger_style(
        StyleRefinement::default()
            .w_full()
            .py(metrics::SPACE_2)
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.fg_3),
    )
    .trigger_content(
        div()
            .flex_1()
            .flex_row_dir(cx)
            .items_center()
            .gap_2()
            .child(div().flex_1().h(px(1.)).bg(theme.border))
            .child(div().px_2().child(label.clone().test_text(label)))
            .child(div().flex_1().h(px(1.)).bg(theme.border)),
    )
    .on_toggle(move |_, _, cx| {
        toggle_view.update(cx, |pane, cx| pane.toggle_compaction(&divider_id, cx))
    })
    .content(
        div()
            .id(SharedString::from(format!(
                "agent-compaction-summary-{index}"
            )))
            .test_support()
            .mt_1()
            .self_center()
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.fg_2)
            .child(summary),
    )
    .into_any_element()
}

pub(super) struct AssistantBits<'a> {
    pub(super) id: &'a str,
    pub(super) parts: &'a [MessagePart],
    pub(super) segments: &'a [CachedSegment],
    pub(super) plain_text: SharedString,
    pub(super) streaming: bool,
    pub(super) usage: Option<&'a rv_core::ChatTurnUsage>,
    pub(super) latency_ms: Option<u64>,
    pub(super) tps: Option<f64>,
    pub(super) is_last: bool,
}

fn assistant_message(
    pane_entity: &Entity<ChatView>,
    index: usize,
    message: AssistantBits<'_>,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    let AssistantBits {
        id,
        parts,
        segments,
        plain_text,
        streaming,
        usage,
        latency_ms,
        tps,
        is_last,
    } = message;
    let actions_hover = window.use_keyed_state(
        SharedString::from(format!("chat-reply-actions-hover-{id}")),
        cx,
        |_, _| false,
    );
    let last_activity = segments
        .iter()
        .rposition(|segment| matches!(segment, CachedSegment::ActivityGroup { .. }));
    let role_label = pane_entity.read(cx).t(cx, "agent.role.assistant");
    let mut body = div()
        .id(SharedString::from(format!(
            "agent-message-assistant-{index}"
        )))
        .on_hover(track_actions_hover(actions_hover))
        .test_support()
        .role(Role::Group)
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_10)
        .aria_label(SharedString::from(role_label));
    let mut next_code_index = 0;
    for (idx, segment) in segments.iter().enumerate() {
        body = body.child(match segment {
            CachedSegment::ActivityGroup {
                id: group_id,
                items,
            } => render_activity(
                pane_entity,
                pane_entity.read(cx),
                id,
                group_id,
                items,
                streaming,
                last_activity == Some(idx),
                cx,
            ),
            CachedSegment::WriteCard { call } => {
                render_write_card(pane_entity, pane_entity.read(cx), call, cx)
            }
            CachedSegment::Text {
                id: text_id,
                content,
                code_offsets,
                links,
                code_blocks,
            } => markdown(
                pane_entity,
                id,
                text_id,
                content,
                code_offsets,
                links,
                code_blocks,
                &mut next_code_index,
                window,
                cx,
            ),
        });
    }
    if !streaming {
        body = body.child(assistant_footer(
            pane_entity,
            AssistantBits {
                id,
                parts,
                segments,
                plain_text,
                streaming,
                usage,
                latency_ms,
                tps,
                is_last,
            },
            window,
            cx,
        ));
    }
    body.into_any_element()
}

#[derive(Clone)]
struct CachedMarkdownElement {
    code_offsets: Arc<Vec<usize>>,
    links: Arc<Vec<ResolvedMarkdownLink>>,
    code_blocks: Arc<[CachedCodeBlock]>,
    theme: MonoTheme,
    locale: rv_core::Locale,
    rem_size: Pixels,
    first_code_index: usize,
    image_source_ptr: Option<usize>,
    style: TextViewStyle,
    extensions: MarkdownExtensions,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        dead_code,
        reason = "re-exported by the test-support feature for integration tests"
    )
)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn markdown_text_view_style(theme: &MonoTheme) -> TextViewStyle {
    markdown_text_view_style_at(theme, px(rv_core::REM_BASE_PX))
}

fn markdown_text_view_style_at(theme: &MonoTheme, rem_size: Pixels) -> TextViewStyle {
    let mut style = TextViewStyle {
        is_dark: theme.is_dark,
        highlight_theme: if theme.is_dark {
            HighlightTheme::default_dark()
        } else {
            HighlightTheme::default_light()
        },
        paragraph_gap: PARAGRAPH_GAP,
        // The resolver's second argument is this base. Passing the live `1rem`
        // makes each heading token scale with `UiFontSize`.
        heading_base_font_size: rem_size,
        heading_font_size: Some(std::sync::Arc::new(|level, rem_size| {
            match level {
                1 => metrics::FONT_SIZE_2XL,
                2 => metrics::FONT_SIZE_XL,
                3 => metrics::FONT_SIZE_LG,
                _ => metrics::FONT_SIZE_LG,
            }
            .to_pixels(rem_size)
        })),
        ..TextViewStyle::default()
    };
    style.inline_code = gpui_kit::HighlightStyle {
        background_color: Some(theme.bg_subtle),
        ..Default::default()
    };
    style.table = StyleRefinement::default()
        .border_0()
        .bg(gpui_kit::transparent_black())
        .rounded(px(0.));
    style.table.overflow.x = Some(gpui_kit::Overflow::Scroll);
    style.table_head = StyleRefinement::default()
        .bg(gpui_kit::transparent_black())
        .text_color(theme.fg)
        .px(metrics::SPACE_14)
        .py(metrics::SPACE_8)
        .font_features(tabular_font_features())
        .font_weight(gpui_kit::FontWeight::SEMIBOLD);
    style.table_cell = StyleRefinement::default()
        .border_color(gpui_kit::transparent_black())
        .px(metrics::SPACE_14)
        .py(metrics::SPACE_8)
        .font_features(tabular_font_features());
    style
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed one message's cached markdown parts from one render pass"
)]
fn markdown(
    pane_entity: &Entity<ChatView>,
    message_id: &str,
    text_id: &SharedString,
    content: &SharedString,
    code_offsets: &Arc<Vec<usize>>,
    links: &Arc<Vec<ResolvedMarkdownLink>>,
    code_blocks: &Arc<[CachedCodeBlock]>,
    next_code_index: &mut usize,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> AnyElement {
    let (theme, locale, app, image_source, image_source_ptr, copy_label, copied_label, fallback) = {
        let pane = pane_entity.read(cx);
        let theme = pane.theme(cx);
        let locale = pane.locale(cx);
        let app = pane.app();
        let image_source = pane.markdown_image_source.clone();
        let image_source_ptr = image_source
            .as_ref()
            .map(|source| Arc::as_ptr(source) as *const () as usize);
        let copy_label = pane.t(cx, "agent.code.copy");
        let copied_label = pane.t(cx, "agent.code.copied");
        let fallback = pane.t(cx, "agent.code.blockFallback");
        (
            theme,
            locale,
            app,
            image_source,
            image_source_ptr,
            copy_label,
            copied_label,
            fallback,
        )
    };
    let keyboard_links = {
        let links = Arc::clone(links);
        let app = app.clone();
        let id = format!("chat-md-link-{message_id}-{text_id}");
        move |range: std::ops::Range<usize>, cx: &gpui_kit::App| {
            let first = links.partition_point(|(offset, ..)| *offset < range.start);
            let last = links.partition_point(|(offset, ..)| *offset < range.end);
            (first < last).then(|| {
                div().flex_row_dir(cx).children(links[first..last].iter().map(|(_, index, label, url)| {
                    let app = app.clone();
                    let url = url.clone();
                    gpui_kit::base::Button::new(format!("{id}-{index}"))
                        .role(Role::Link)
                        .accessibility_label(label.clone())
                        .cursor_pointer()
                        .w_0()
                        .h_0()
                        .opacity(0.)
                        .overflow_hidden()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.accent)
                        .focus_visible(move |style| {
                            style
                                .w_auto()
                                .h_auto()
                                .px_1()
                                .opacity(1.)
                                .bg(theme.bg_elev)
                                .shadow(rv_ui_kit::elevation::focus_ring_shadows(&theme, theme.bg))
                        })
                        .child(label.clone())
                        .on_click(move |event, _, _| {
                            if !matches!(event, gpui_kit::ClickEvent::Keyboard(event) if event.button == gpui_kit::KeyboardButton::Space) {
                                let _ = app.shell_hooks().open_external_url(url.as_ref());
                            }
                        })
                }))
            })
        }
    };
    // TextView owns pointer links. Place the separate Tab stops between the source's code controls.
    let final_links = keyboard_links(
        code_offsets.last().copied().unwrap_or_default()..usize::MAX,
        cx,
    );
    let first_code_index = *next_code_index;
    *next_code_index += code_offsets.len();

    let entity = pane_entity.clone();
    let cache_state = window.use_keyed_state(
        SharedString::from(format!("chat-md-cache-{message_id}-{text_id}")),
        cx,
        |_, _| Option::<CachedMarkdownElement>::None,
    );
    let cached_hit = cache_state
        .read(cx)
        .as_ref()
        .filter(|cached| {
            cached.theme == theme
                && cached.locale == locale
                && cached.rem_size == window.rem_size()
                && cached.first_code_index == first_code_index
                && cached.image_source_ptr == image_source_ptr
                && (Arc::ptr_eq(&cached.code_offsets, code_offsets)
                    || *cached.code_offsets == **code_offsets)
                && (Arc::ptr_eq(&cached.links, links) || *cached.links == **links)
                && (Arc::ptr_eq(&cached.code_blocks, code_blocks)
                    || *cached.code_blocks == **code_blocks)
        })
        .map(|cached| (cached.style.clone(), cached.extensions.clone()));

    let (style, extensions) = if let Some(hit) = cached_hit {
        hit
    } else {
        #[cfg(any(test, feature = "test-support"))]
        {
            pane_entity
                .read(cx)
                .conversation
                .perf
                .borrow_mut()
                .markdown_builds += 1;
        }
        let rem_size = window.rem_size();
        let style = markdown_text_view_style_at(&theme, rem_size);
        let message_key = message_id.to_owned();
        let code_offsets_for_ext = Arc::clone(code_offsets);
        let code_blocks_for_ext = Arc::clone(code_blocks);
        let renderer_style = style.clone();
        let card_theme = theme;
        let extensions = MarkdownExtensions::default()
            .block_parser(move |node, cx| {
                let Node::Code(code) = node else {
                    return None;
                };
                Some(
                    MarkdownNode::new(
                        "rv-code-block",
                        CodeBlockData {
                            offset: cx.offset() + code.position.as_ref()?.start.offset,
                            lang: code.lang.clone().unwrap_or_default(),
                            code: code.value.clone(),
                        },
                    )
                    .text(code.value.clone()),
                )
            })
            .block_renderer("rv-code-block", {
                let entity = entity.clone();
                let code_offsets = Arc::clone(&code_offsets_for_ext);
                let code_blocks = Arc::clone(&code_blocks_for_ext);
                move |node: &MarkdownNode, window, app_cx| {
                    let Some(data) = node.data::<CodeBlockData>() else {
                        return div().into_any_element();
                    };
                    // The render-time offsets include append chunks that the parser may have coalesced.
                    let Ok(index) = code_offsets.binary_search(&data.offset) else {
                        return div().into_any_element();
                    };
                    let preceding_links = keyboard_links(
                        code_offsets[..index].last().copied().unwrap_or_default()..data.offset,
                        app_cx,
                    );
                    let index = first_code_index + index;
                    let card = super::code_block::render_code_block(
                        &entity,
                        data,
                        &code_blocks,
                        &message_key,
                        index,
                        &renderer_style,
                        card_theme,
                        &fallback,
                        &copy_label,
                        &copied_label,
                        window,
                        app_cx,
                    );
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .children(preceding_links)
                        .child(card)
                        .into_any_element()
                }
            });
        cache_state.update(cx, |slot, _| {
            *slot = Some(CachedMarkdownElement {
                code_offsets: code_offsets_for_ext,
                links: Arc::clone(links),
                code_blocks: code_blocks_for_ext,
                theme,
                locale,
                rem_size,
                first_code_index,
                image_source_ptr,
                style: style.clone(),
                extensions: extensions.clone(),
            });
        });
        (style, extensions)
    };

    let markdown = TextView::markdown(
        SharedString::from(format!("md-{message_id}-{text_id}")),
        content.clone(),
    )
    .style(style)
    .when(
        LayoutDirection::global(cx).is_rtl() && !contains_rtl_script(content),
        |tv| tv.text_left(),
    )
    .selectable(true)
    .markdown_extensions(extensions);
    let markdown = if let Some(source) = image_source {
        markdown.image_source(move |uri| source(uri))
    } else {
        markdown
    };
    let markdown = markdown
        .link(|link, _| is_safe_external_url(link.url.as_ref()).then(|| link.clone()))
        .on_link_click({
            let app = app.clone();
            move |url, click, _, _| {
                let activate = match click {
                    gpui_kit::ClickEvent::Mouse(click) => matches!(
                        click.up.button,
                        gpui_kit::MouseButton::Left | gpui_kit::MouseButton::Middle
                    ),
                    gpui_kit::ClickEvent::Keyboard(click) => {
                        click.button == gpui_kit::KeyboardButton::Enter
                    }
                    gpui_kit::ClickEvent::Touch(click) => !click.long_press,
                };
                if activate && is_safe_external_url(url.as_ref()) {
                    let _ = app.shell_hooks().open_external_url(url.as_ref());
                }
            }
        });
    div()
        .id(SharedString::from(format!(
            "chat-markdown-{message_id}-{text_id}"
        )))
        .test_support()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .text_size(metrics::FONT_SIZE_READING)
        .line_height(metrics::LINE_HEIGHT_READING)
        .when(
            LayoutDirection::global(cx).is_rtl() && !contains_rtl_script(content),
            |this| this.text_left(),
        )
        .child(markdown)
        .children(final_links)
        .into_any_element()
}

fn contains_rtl_script(content: &str) -> bool {
    content
        .chars()
        .any(|ch| matches!(ch, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FEFF}'))
}

#[test]
fn prose_direction_preserves_ltr_and_rtl_scripts() {
    assert!(!contains_rtl_script("English text\nDone. `code` 中文"));
    assert!(contains_rtl_script("مرحبا English"));
    assert!(contains_rtl_script("שלום"));
    assert!(contains_rtl_script("\u{FB1D}"));
}
