//! Cached transcript and markdown metadata for [`super::ChatView`].
//!
//! Keeps keystrokes, hover toggles, and streaming token deltas from deep-cloning
//! unchanged conversation history or re-parsing completed markdown segments.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use gpui_kit::SharedString;
use gpui_kit::base::text::{MarkdownExtensions, editor_host::parse_markdown, markdown_ast::Node};
use rv_app::is_safe_external_url;
use rv_core::ChatTurnUsage;

use super::ConversationView;
use super::message_parts::{
    ActivityItem, ChatMessage, MessagePart, MessageSegment, ToolApprovalState, ToolCallState,
    ToolStatus, group_message_parts, plain_assistant_text, result_batch,
};

const MAX_MARKDOWN_REF_CACHE_ENTRIES: usize = 512;

pub(crate) type ResolvedMarkdownLink = (usize, usize, String, SharedString);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CachedCodeBlock {
    pub offset: usize,
    pub lang: SharedString,
    pub code: SharedString,
    pub fenced: SharedString,
}

#[derive(Clone)]
pub(crate) enum CachedSegment {
    ActivityGroup {
        id: String,
        items: Arc<[ActivityItem]>,
    },
    WriteCard {
        call: ToolCallState,
    },
    ToolApproval {
        approval: ToolApprovalState,
    },
    Text {
        id: SharedString,
        content: SharedString,
        code_offsets: Arc<Vec<usize>>,
        links: Arc<Vec<ResolvedMarkdownLink>>,
        code_blocks: Arc<[CachedCodeBlock]>,
    },
}

#[derive(Clone)]
pub(crate) enum CachedMessage {
    User {
        id: String,
        content: SharedString,
        raw: ChatMessage,
    },
    CompactionDivider {
        id: SharedString,
        summary: SharedString,
        raw: ChatMessage,
    },
    Assistant {
        id: String,
        segments: Arc<[CachedSegment]>,
        plain_text: SharedString,
        streaming: bool,
        usage: Option<ChatTurnUsage>,
        raw: ChatMessage,
    },
}

impl CachedMessage {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::User { id, .. } => id,
            Self::CompactionDivider { id, .. } => id.as_ref(),
            Self::Assistant { id, .. } => id,
        }
    }

    pub(crate) fn raw(&self) -> &ChatMessage {
        match self {
            Self::User { raw, .. }
            | Self::CompactionDivider { raw, .. }
            | Self::Assistant { raw, .. } => raw,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct TranscriptKey {
    persisted_rev: u64,
    persisted_len: usize,
    live_rev: u64,
    streaming: bool,
    snapshot_len: usize,
    optimistic_user: Option<String>,
    optimistic_after_row: i64,
    rows_len: usize,
}

#[derive(Default)]
pub(super) struct TranscriptCache {
    persisted_rev: u64,
    persisted_len: usize,
    persisted_items: Vec<Arc<CachedMessage>>,
    assembled_key: Option<TranscriptKey>,
    assembled: Option<Arc<[Arc<CachedMessage>]>>,
}

#[derive(Default)]
struct MarkdownReferences {
    code_offsets: Vec<usize>,
    code_blocks: Vec<CachedCodeBlock>,
    links: Vec<(usize, String, LinkTarget)>,
    urls: HashMap<String, SharedString>,
}

enum LinkTarget {
    Direct(SharedString),
    Reference(String),
}

impl MarkdownReferences {
    fn parse(content: &str) -> Self {
        let references = Arc::new(Mutex::new(Self::default()));
        let extensions = MarkdownExtensions::default().block_parser({
            let references = references.clone();
            move |node, _| {
                references
                    .lock()
                    .expect("markdown references")
                    .collect(node);
                None
            }
        });
        let _ = parse_markdown(content, Arc::new(extensions));
        let mut references = std::mem::take(&mut *references.lock().expect("markdown references"));
        references.code_offsets.sort_unstable();
        references.code_offsets.dedup();
        references
            .code_blocks
            .sort_unstable_by_key(|block| block.offset);
        references.code_blocks.dedup_by_key(|block| block.offset);
        references
            .links
            .sort_unstable_by_key(|(offset, _, _)| *offset);
        references.links.dedup_by_key(|(offset, _, _)| *offset);
        references
    }

    fn collect(&mut self, node: &Node) {
        match node {
            Node::Code(code) => {
                if let Some(position) = &code.position {
                    let offset = position.start.offset;
                    self.code_offsets.push(offset);
                    let raw_lang = code.lang.as_deref().unwrap_or("");
                    let trimmed = raw_lang.trim();
                    let fence = fence_for(&code.value);
                    let fenced = format!("{fence}{trimmed}\n{}\n{fence}", code.value);
                    self.code_blocks.push(CachedCodeBlock {
                        offset,
                        lang: SharedString::from(trimmed.to_owned()),
                        code: SharedString::from(code.value.clone()),
                        fenced: SharedString::from(fenced),
                    });
                }
            }
            Node::Definition(definition) => {
                self.urls
                    .entry(definition.identifier.clone())
                    .or_insert_with(|| definition.url.clone().into());
            }
            Node::Link(link) => {
                self.collect_link(node, LinkTarget::Direct(link.url.clone().into()))
            }
            Node::LinkReference(link) => {
                self.collect_link(node, LinkTarget::Reference(link.identifier.clone()))
            }
            _ => {}
        }
        if let Some(children) = node.children() {
            for child in children {
                self.collect(child);
            }
        }
    }

    fn collect_link(&mut self, node: &Node, target: LinkTarget) {
        if let Some(position) = node.position() {
            let mut label = String::new();
            link_label(node, &mut label);
            self.links.push((position.start.offset, label, target));
        }
    }
}

#[derive(Clone)]
struct CachedMarkdownRefs {
    content: Arc<str>,
    code_offsets: Arc<Vec<usize>>,
    links: Arc<Vec<ResolvedMarkdownLink>>,
    code_blocks: Arc<[CachedCodeBlock]>,
}

#[derive(Default)]
struct MarkdownRefCache {
    order: VecDeque<(u64, usize)>,
    entries: HashMap<(u64, usize), CachedMarkdownRefs>,
}

thread_local! {
    static MARKDOWN_REF_CACHE: RefCell<MarkdownRefCache> = RefCell::new(MarkdownRefCache::default());
}

type MarkdownRefsResult = (
    Arc<Vec<usize>>,
    Arc<Vec<ResolvedMarkdownLink>>,
    Arc<[CachedCodeBlock]>,
);

fn may_contain_markdown_refs(content: &str) -> bool {
    let b = content.as_bytes();
    let mut spaces = 0usize;
    for (i, &c) in b.iter().enumerate() {
        if c == b' ' {
            spaces += 1;
            if spaces >= 4 {
                return true;
            }
            continue;
        }
        spaces = 0;
        if matches!(c, b'`' | b'~' | b'[' | b'<' | b'\t' | b'@')
            || (c == b':' && b.get(i + 1..i + 3) == Some(b"//"))
            || ((c == b'w' || c == b'W')
                && b.get(i..i + 4)
                    .is_some_and(|w| w.eq_ignore_ascii_case(b"www.")))
        {
            return true;
        }
    }
    false
}

fn empty_markdown_refs() -> MarkdownRefsResult {
    static EMPTY: std::sync::OnceLock<MarkdownRefsResult> = std::sync::OnceLock::new();
    let (offsets, links, blocks) = EMPTY.get_or_init(|| {
        (
            Arc::new(Vec::new()),
            Arc::new(Vec::new()),
            Arc::from([] as [CachedCodeBlock; 0]),
        )
    });
    (Arc::clone(offsets), Arc::clone(links), Arc::clone(blocks))
}

pub(super) fn cached_markdown_refs(content: &str) -> MarkdownRefsResult {
    if !may_contain_markdown_refs(content) {
        return empty_markdown_refs();
    }
    let mut hasher = DefaultHasher::new();
    content.hash(&mut hasher);
    let key = (hasher.finish(), content.len());
    if let Some(hit) = MARKDOWN_REF_CACHE.with(|cache| {
        cache
            .borrow()
            .entries
            .get(&key)
            .filter(|entry| entry.content.as_ref() == content)
            .map(|entry| {
                (
                    entry.code_offsets.clone(),
                    entry.links.clone(),
                    entry.code_blocks.clone(),
                )
            })
    }) {
        return hit;
    }

    let (code_offsets, links, code_blocks) = parse_markdown_refs_uncached(content);

    MARKDOWN_REF_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if !cache.entries.contains_key(&key) {
            while cache.entries.len() >= MAX_MARKDOWN_REF_CACHE_ENTRIES {
                let Some(evicted) = cache.order.pop_front() else {
                    break;
                };
                cache.entries.remove(&evicted);
            }
            cache.order.push_back(key);
        }
        cache.entries.insert(
            key,
            CachedMarkdownRefs {
                content: Arc::from(content),
                code_offsets: code_offsets.clone(),
                links: links.clone(),
                code_blocks: code_blocks.clone(),
            },
        );
    });

    (code_offsets, links, code_blocks)
}

pub(super) fn parse_markdown_refs_uncached(content: &str) -> MarkdownRefsResult {
    let references = MarkdownReferences::parse(content);
    let code_offsets = Arc::new(references.code_offsets);
    let code_blocks: Arc<[CachedCodeBlock]> = Arc::from(references.code_blocks);
    let links = Arc::new(
        references
            .links
            .into_iter()
            .enumerate()
            .filter_map(|(index, (offset, label, target))| {
                let url = match target {
                    LinkTarget::Direct(url) => url,
                    LinkTarget::Reference(id) => references.urls.get(&id)?.clone(),
                };
                if !is_safe_external_url(&url) {
                    return None;
                }
                let label = if label.is_empty() {
                    url.to_string()
                } else {
                    label
                };
                Some((offset, index, label, url))
            })
            .collect::<Vec<_>>(),
    );
    (code_offsets, links, code_blocks)
}

fn link_label(node: &Node, label: &mut String) {
    match node {
        Node::Text(text) => label.push_str(&text.value),
        Node::InlineCode(code) => label.push_str(&code.value),
        Node::Image(image) => label.push_str(&image.alt),
        Node::ImageReference(image) => label.push_str(&image.alt),
        Node::Break(_) => label.push(' '),
        _ => {
            if let Some(children) = node.children() {
                for child in children {
                    link_label(child, label);
                }
            }
        }
    }
}

fn fence_for(code: &str) -> String {
    let mut longest = 2_usize;
    let mut run = 0_usize;
    for ch in code.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest + 1)
}

fn build_cached_message(
    view: &ConversationView,
    message: ChatMessage,
    reuse: Option<&Arc<CachedMessage>>,
) -> Arc<CachedMessage> {
    if let Some(existing) = reuse
        && existing.raw() == &message
    {
        return Arc::clone(existing);
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = view;

    match message {
        ChatMessage::User { id, content } => Arc::new(CachedMessage::User {
            content: SharedString::from(content.clone()),
            raw: ChatMessage::User {
                id: id.clone(),
                content,
            },
            id,
        }),
        ChatMessage::CompactionDivider { id, summary } => {
            Arc::new(CachedMessage::CompactionDivider {
                id: SharedString::from(id.clone()),
                summary: SharedString::from(summary.clone()),
                raw: ChatMessage::CompactionDivider { id, summary },
            })
        }
        ChatMessage::Assistant {
            id,
            parts,
            streaming,
            usage,
            latency_ms,
            tps,
        } => {
            #[cfg(any(test, feature = "test-support"))]
            {
                view.perf.borrow_mut().segment_group_builds += 1;
            }
            let raw_segments = group_message_parts(&parts);
            let segments = raw_segments
                .into_iter()
                .map(|segment| match segment {
                    MessageSegment::ActivityGroup { id, items } => CachedSegment::ActivityGroup {
                        id,
                        items: Arc::from(items),
                    },
                    MessageSegment::WriteCard { call, .. } => CachedSegment::WriteCard { call },
                    MessageSegment::ToolApproval { approval, .. } => {
                        CachedSegment::ToolApproval { approval }
                    }
                    MessageSegment::Text { id, content } => {
                        let (code_offsets, links, code_blocks) = cached_markdown_refs(&content);
                        CachedSegment::Text {
                            id: SharedString::from(id),
                            content: SharedString::from(content),
                            code_offsets,
                            links,
                            code_blocks,
                        }
                    }
                })
                .collect::<Vec<_>>();
            let plain_text = SharedString::from(plain_assistant_text(&parts));
            let raw = ChatMessage::Assistant {
                id: id.clone(),
                parts,
                streaming,
                usage,
                latency_ms,
                tps,
            };
            Arc::new(CachedMessage::Assistant {
                id,
                segments: Arc::from(segments),
                plain_text,
                streaming,
                usage,
                raw,
            })
        }
    }
}

impl ConversationView {
    pub(super) fn cached_messages(&self) -> Arc<[Arc<CachedMessage>]> {
        let snapshot = if self.streaming {
            &self.reducer.snapshot_prefix
        } else {
            &self.folded_snapshot
        };
        let key = TranscriptKey {
            persisted_rev: self.persisted_rev,
            persisted_len: self.persisted.len(),
            live_rev: self.live_rev,
            streaming: self.streaming,
            snapshot_len: snapshot.len(),
            optimistic_user: self.optimistic_user.clone(),
            optimistic_after_row: self.optimistic_after_row,
            rows_len: self.rows.len(),
        };

        let mut cache = self.transcript_cache.borrow_mut();
        if cache.persisted_rev == self.persisted_rev
            && cache.persisted_len == self.persisted.len()
            && cache.assembled_key.as_ref() == Some(&key)
            && let Some(assembled) = &cache.assembled
        {
            return Arc::clone(assembled);
        }

        if cache.persisted_rev != self.persisted_rev || cache.persisted_len != self.persisted.len()
        {
            let previous = std::mem::take(&mut cache.persisted_items);
            let mut by_id: HashMap<&str, &Arc<CachedMessage>> =
                HashMap::with_capacity(previous.len());
            for item in &previous {
                by_id.insert(item.id(), item);
            }
            let next_persisted = self
                .persisted
                .iter()
                .map(|message| {
                    let reuse = by_id.get(message.id()).copied();
                    if let Some(existing) = reuse
                        && existing.raw() == message
                    {
                        return Arc::clone(existing);
                    }
                    build_cached_message(self, message.clone(), reuse)
                })
                .collect();
            cache.persisted_items = next_persisted;
            cache.persisted_rev = self.persisted_rev;
            cache.persisted_len = self.persisted.len();
        }

        let previous_tail: HashMap<&str, Arc<CachedMessage>> = cache
            .assembled
            .as_ref()
            .map(|items| {
                items
                    .iter()
                    .skip(cache.persisted_items.len())
                    .map(|item| (item.id(), Arc::clone(item)))
                    .collect()
            })
            .unwrap_or_default();

        let mut items = if !snapshot.is_empty() {
            let tail_window = snapshot.len().min(self.persisted.len());
            let prefix_len = self.persisted.len() - tail_window;
            let mut tail_raw = self.persisted[prefix_len..].to_vec();
            let replaced = append_snapshot(&mut tail_raw, snapshot);
            let keep_len = self.persisted.len().saturating_sub(replaced);
            let mut merged = Vec::with_capacity(prefix_len + tail_raw.len());
            merged.extend(cache.persisted_items[..keep_len].iter().cloned());
            for message in tail_raw.into_iter().skip(keep_len - prefix_len) {
                let reuse = previous_tail.get(message.id());
                merged.push(build_cached_message(self, message, reuse));
            }
            merged
        } else {
            let mut merged = Vec::with_capacity(cache.persisted_items.len() + 2);
            merged.extend(cache.persisted_items.iter().cloned());
            merged
        };

        if let Some(text) = &self.optimistic_user {
            if !matches!(snapshot.last(), Some(ChatMessage::User { content, .. }) if content == text)
            {
                let message = ChatMessage::User {
                    id: "optimistic-user".to_owned(),
                    content: text.clone(),
                };
                let reuse = previous_tail.get("optimistic-user");
                items.push(build_cached_message(self, message, reuse));
            }
        } else if let Some(user) = self.checkpointed_user() {
            let reuse = previous_tail.get(user.id());
            items.push(build_cached_message(self, user, reuse));
        }

        if let Some(live) = self.reducer.live_message() {
            let reuse = previous_tail.get(live.id());
            items.push(build_cached_message(self, live, reuse));
        } else if let Some(folded) = &self.folded_live {
            let reuse = previous_tail.get(folded.id());
            items.push(build_cached_message(self, folded.clone(), reuse));
        }

        let assembled: Arc<[Arc<CachedMessage>]> = Arc::from(items);
        cache.assembled_key = Some(key);
        cache.assembled = Some(Arc::clone(&assembled));
        assembled
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn tool_calls(message: &ChatMessage) -> Vec<&ToolCallState> {
    let ChatMessage::Assistant { parts, .. } = message else {
        return Vec::new();
    };
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect()
}

pub(super) fn replay_tool_matches(old: &ToolCallState, next: &ToolCallState) -> bool {
    if old.name != next.name {
        return false;
    }
    if let (Some(old), Some(next)) = (result_batch(old), result_batch(next)) {
        return old.batch_id == next.batch_id;
    }
    if is_recovered_receipt(old) || is_recovered_receipt(next) {
        return false;
    }
    let arguments_match = old.arguments == next.arguments
        || serde_json::from_str::<serde_json::Value>(&old.arguments)
            .ok()
            .is_some_and(|args| {
                serde_json::from_str::<serde_json::Value>(&next.arguments)
                    .is_ok_and(|next| args == next)
            });
    arguments_match && old.result_content == next.result_content
}

pub(super) fn replay_matches(old: &ChatMessage, next: &ChatMessage, cancelled: bool) -> bool {
    let (
        ChatMessage::Assistant {
            parts: old_parts, ..
        },
        ChatMessage::Assistant {
            parts: next_parts, ..
        },
    ) = (old, next)
    else {
        return false;
    };
    let text = plain_assistant_text(old_parts);
    if text != plain_assistant_text(next_parts) {
        return false;
    }
    if !text.is_empty() {
        return true;
    }
    let old: Vec<_> = tool_calls(old)
        .into_iter()
        .filter(|call| !is_recovered_receipt(call))
        .collect();
    let mut next = tool_calls(next)
        .into_iter()
        .filter(|call| !is_recovered_receipt(call))
        .peekable();
    if next.peek().is_none() && old.iter().all(|call| cancelled && dropped_tool(call)) {
        return old_parts
            .iter()
            .filter(|part| matches!(part, MessagePart::Thinking { .. }))
            .eq(next_parts
                .iter()
                .filter(|part| matches!(part, MessagePart::Thinking { .. })));
    }
    for old in old {
        if next
            .next_if(|next| old.id == next.id || replay_tool_matches(old, next))
            .is_none()
            && !(cancelled && dropped_tool(old))
        {
            return false;
        }
    }
    next.next().is_none()
}

pub(super) fn dropped_tool(call: &ToolCallState) -> bool {
    call.status == ToolStatus::Stopped && call.receipt.is_none()
}

pub(super) fn is_recovered_receipt(call: &ToolCallState) -> bool {
    call.receipt.is_some() && call.id.starts_with("receipt-batch-")
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn append_snapshot(messages: &mut Vec<ChatMessage>, snapshot: &[ChatMessage]) -> usize {
    let end = (1..=snapshot.len())
        .rev()
        .find(|&end| {
            let count = messages.len().min(end);
            count != 0
                && messages[messages.len() - count..]
                    .iter()
                    .zip(&snapshot[end - count..end])
                    .all(|(saved, incoming)| {
                        saved.id() == incoming.id()
                            || match (saved, incoming) {
                                (
                                    ChatMessage::User {
                                        id: saved,
                                        content: a,
                                    },
                                    ChatMessage::User {
                                        id: incoming,
                                        content: b,
                                    },
                                ) => {
                                    (saved.starts_with("stored-user-")
                                        || incoming.starts_with("snapshot-user-"))
                                        && a == b
                                }
                                (
                                    ChatMessage::CompactionDivider { summary: a, .. },
                                    ChatMessage::CompactionDivider { summary: b, .. },
                                ) => a == b,
                                _ => replay_matches(saved, incoming, false),
                            }
                    })
        })
        .unwrap_or(0);
    let earlier = end.saturating_sub(messages.len());
    let first = messages.len().saturating_sub(end);
    let replaced = messages.len() - first;
    for (saved, incoming) in messages[first..].iter_mut().zip(&snapshot[earlier..end]) {
        if saved.id() == incoming.id() {
            let mut merged = incoming.clone();
            if let (
                ChatMessage::Assistant {
                    usage,
                    latency_ms,
                    tps,
                    ..
                },
                ChatMessage::Assistant {
                    usage: saved_usage,
                    latency_ms: saved_latency,
                    tps: saved_tps,
                    ..
                },
            ) = (&mut merged, &*saved)
            {
                *usage = usage.or(*saved_usage);
                *latency_ms = latency_ms.or(*saved_latency);
                *tps = tps.or(*saved_tps);
            }
            *saved = merged;
        }
    }
    messages.splice(..0, snapshot[..earlier].iter().cloned());
    messages.extend_from_slice(&snapshot[end..]);
    replaced
}
