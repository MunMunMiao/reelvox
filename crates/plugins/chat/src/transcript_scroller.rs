//! Virtualized transcript row model and incremental [`TranscriptScrollerState`] sync.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gpui_kit::{
    AppContext, Context, Entity, ListAlignment, ListOffset, ListScrollEvent, ListState, px,
};

use super::message_parts::{ActivityKind, result_batch};
use super::transcript_cache::{CachedMessage, CachedSegment};
use super::{ChatView, DiffFetch, VisibleError};
use rv_core::ToolApprovalDecision;

/// Extra overdraw around the visible transcript viewport so rapid scrolling stays smooth.
const LIST_OVERDRAW: gpui_kit::Pixels = px(256.);

/// Pure-GPUI bottom-aligned virtualized list state for the chat transcript.
pub(crate) struct TranscriptScrollerState {
    list: ListState,
    following_tail: bool,
}

impl TranscriptScrollerState {
    pub(crate) fn new(count: usize, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(count, ListAlignment::Bottom, LIST_OVERDRAW);
        list.set_scroll_handler(cx.listener(|this, event: &ListScrollEvent, _, cx| {
            let following = !event.is_scrolled;
            if this.following_tail != following {
                this.following_tail = following;
                cx.notify();
            }
        }));
        Self {
            list,
            following_tail: true,
        }
    }

    pub(crate) fn list_state(&self) -> ListState {
        self.list.clone()
    }

    pub(crate) fn item_count(&self) -> usize {
        self.list.item_count()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn is_following_tail(&self) -> bool {
        self.following_tail
    }

    pub(crate) fn is_scrolled_up(&self) -> bool {
        !self.following_tail && self.list.item_count() > 0
    }

    pub(crate) fn logical_scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    pub(crate) fn reset(&mut self, count: usize, cx: &mut Context<Self>) {
        self.list.reset(count);
        self.following_tail = true;
        cx.notify();
    }

    pub(crate) fn splice(
        &mut self,
        old_range: std::ops::Range<usize>,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        self.list.splice(old_range, count);
        cx.notify();
    }

    pub(crate) fn remeasure(&mut self, cx: &mut Context<Self>) {
        let len = self.list.item_count();
        if len > 0 {
            self.list.splice(0..len, len);
        }
        cx.notify();
    }

    pub(crate) fn remeasure_items(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let len = self.list.item_count();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start < end {
            self.list.splice(start..end, end - start);
        }
        cx.notify();
    }

    pub(crate) fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let count = self.list.item_count();
        if count == 0 || index >= count {
            self.scroll_to_end(cx);
        } else {
            self.list.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
            self.following_tail = false;
            cx.notify();
        }
    }

    pub(crate) fn scroll_to_offset(&mut self, offset: ListOffset, cx: &mut Context<Self>) {
        let count = self.list.item_count();
        if count == 0 || offset.item_ix >= count {
            self.scroll_to_end(cx);
        } else {
            self.list.scroll_to(offset);
            self.following_tail = false;
            cx.notify();
        }
    }

    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        let count = self.list.item_count();
        self.list.scroll_to(ListOffset {
            item_ix: count,
            offset_in_item: px(0.),
        });
        self.following_tail = true;
        cx.notify();
    }
}

/// Keyboard scrolling inside the first transcript item: arrow keys move by a line-ish step,
/// Page Up by a screenful-ish step, before falling back to whole items.
const ARROW_SCROLL_STEP: gpui_kit::Pixels = px(40.);
const PAGE_SCROLL_STEP: gpui_kit::Pixels = px(200.);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RowIdentity {
    LoadEarlier,
    Message(String),
    StreamingStatus,
    ErrorBanner,
    LiveStatus,
}

#[derive(Clone, Debug)]
pub(super) enum TranscriptRow {
    LoadEarlier,
    Message {
        index: usize,
        is_last_assistant: bool,
    },
    StreamingStatus {
        compacting: bool,
    },
    ErrorBanner,
    LiveStatus {
        label: String,
    },
}

#[derive(Clone)]
pub(super) struct TranscriptSnapshot {
    pub rows: Arc<[TranscriptRow]>,
    pub messages: Arc<[Arc<CachedMessage>]>,
}

impl Default for TranscriptSnapshot {
    fn default() -> Self {
        Self {
            rows: Arc::from([]),
            messages: Arc::from([]),
        }
    }
}

pub(super) struct TranscriptSyncInputs<'a> {
    pub messages: Arc<[Arc<CachedMessage>]>,
    pub has_older: bool,
    pub loading_older: bool,
    pub is_streaming: bool,
    pub compacting: bool,
    pub visible_error: Option<&'a VisibleError>,
    pub error_details_open: bool,
    pub live_status: Option<String>,
    pub trace_open: &'a HashMap<String, HashSet<String>>,
    pub tool_open: &'a HashSet<String>,
    pub diff_open: &'a HashSet<String>,
    pub details_open: &'a HashSet<String>,
    pub compaction_open: &'a HashSet<String>,
    pub approval_args_open: &'a HashSet<String>,
    pub resolved_approvals: &'a HashMap<String, ToolApprovalDecision>,
    pub diff_state: &'a HashMap<i64, DiffFetch>,
    pub undone_batches: &'a HashSet<i64>,
    pub undo_busy: &'a HashSet<i64>,
    pub disclosure_rev: u64,
    pub diff_rev: u64,
    pub locale: rv_core::Locale,
    pub image_source_ptr: Option<usize>,
}

#[derive(Clone, PartialEq, Eq)]
struct SyncScalarKey {
    has_older: bool,
    loading_older: bool,
    is_streaming: bool,
    compacting: bool,
    visible_error: Option<VisibleError>,
    error_details_open: bool,
    live_status: Option<String>,
    disclosure_rev: u64,
    diff_rev: u64,
    locale: rv_core::Locale,
    image_source_ptr: Option<usize>,
}

impl SyncScalarKey {
    fn from_inputs(inputs: &TranscriptSyncInputs<'_>) -> Self {
        Self {
            has_older: inputs.has_older,
            loading_older: inputs.loading_older,
            is_streaming: inputs.is_streaming,
            compacting: inputs.compacting,
            visible_error: inputs.visible_error.cloned(),
            error_details_open: inputs.error_details_open,
            live_status: inputs.live_status.clone(),
            disclosure_rev: inputs.disclosure_rev,
            diff_rev: inputs.diff_rev,
            locale: inputs.locale,
            image_source_ptr: inputs.image_source_ptr,
        }
    }
}

#[derive(Default)]
pub(super) struct TranscriptScrollerSync {
    pub snapshot: TranscriptSnapshot,
    stamps: Vec<(RowIdentity, u64)>,
    scalar_key: Option<SyncScalarKey>,
    pub last_scrolled_up: bool,
}

impl TranscriptScrollerSync {
    pub(super) fn seed(&mut self, inputs: &TranscriptSyncInputs<'_>) -> usize {
        let (snapshot, stamps) = build_snapshot_and_stamps(inputs);
        let len = snapshot.rows.len();
        self.snapshot = snapshot;
        self.stamps = stamps;
        self.scalar_key = Some(SyncScalarKey::from_inputs(inputs));
        len
    }

    pub(super) fn sync(
        &mut self,
        scroller: &gpui_kit::Entity<TranscriptScrollerState>,
        inputs: &TranscriptSyncInputs<'_>,
        force_reset: bool,
        #[cfg(any(test, feature = "test-support"))] perf: &std::cell::RefCell<
            super::test_support::TranscriptPerfStats,
        >,
        cx: &mut gpui_kit::App,
    ) -> bool {
        let next_key = SyncScalarKey::from_inputs(inputs);
        let global_remeasure = self.scalar_key.as_ref().is_some_and(|prev| {
            prev.locale != next_key.locale || prev.image_source_ptr != next_key.image_source_ptr
        });
        if !force_reset
            && Arc::ptr_eq(&self.snapshot.messages, &inputs.messages)
            && self.scalar_key.as_ref() == Some(&next_key)
        {
            return false;
        }

        let (snapshot, new_stamps) = build_snapshot_and_stamps(inputs);
        let old_len = self.stamps.len();
        let new_len = new_stamps.len();
        let current_count = scroller.read(cx).item_count();
        let mut mutated = false;

        if force_reset || current_count != old_len || old_len == 0 || new_len == 0 {
            if current_count != new_len || force_reset || old_len != new_len || new_len > 0 {
                scroller.update(cx, |state, cx| state.reset(new_len, cx));
                #[cfg(any(test, feature = "test-support"))]
                {
                    perf.borrow_mut().scroller_resets += 1;
                }
                mutated = true;
            }
        } else {
            let mut prefix_len = 0;
            while prefix_len < old_len
                && prefix_len < new_len
                && self.stamps[prefix_len].0 == new_stamps[prefix_len].0
            {
                prefix_len += 1;
            }

            let max_suffix = (old_len - prefix_len).min(new_len - prefix_len);
            let mut suffix_len = 0;
            while suffix_len < max_suffix
                && self.stamps[old_len - 1 - suffix_len].0 == new_stamps[new_len - 1 - suffix_len].0
            {
                suffix_len += 1;
            }

            let old_mid_end = old_len - suffix_len;
            let new_mid_len = new_len - prefix_len - suffix_len;
            if prefix_len < old_mid_end || new_mid_len > 0 {
                scroller.update(cx, |state, cx| {
                    state.splice(prefix_len..old_mid_end, new_mid_len, cx);
                });
                #[cfg(any(test, feature = "test-support"))]
                {
                    perf.borrow_mut().scroller_splices += 1;
                }
                mutated = true;
            }

            if global_remeasure {
                scroller.update(cx, |state, cx| state.remeasure(cx));
                #[cfg(any(test, feature = "test-support"))]
                {
                    let mut perf = perf.borrow_mut();
                    perf.scroller_remeasures += 1;
                    perf.scroller_remeasured_items += new_len;
                }
                mutated = true;
            } else {
                let dirty_ranges = collect_dirty_ranges(
                    &self.stamps,
                    &new_stamps,
                    prefix_len,
                    suffix_len,
                    old_len,
                    new_len,
                );
                if !dirty_ranges.is_empty() {
                    scroller.update(cx, |state, cx| {
                        for range in &dirty_ranges {
                            state.remeasure_items(range.clone(), cx);
                        }
                    });
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        let mut perf = perf.borrow_mut();
                        perf.scroller_remeasures += dirty_ranges.len();
                        perf.scroller_remeasured_items +=
                            dirty_ranges.iter().map(|range| range.len()).sum::<usize>();
                    }
                    mutated = true;
                }
            }
        }

        self.snapshot = snapshot;
        self.stamps = new_stamps;
        self.scalar_key = Some(next_key);
        self.last_scrolled_up = scroller.read(cx).is_scrolled_up();
        mutated
    }
}

fn collect_dirty_ranges(
    old_stamps: &[(RowIdentity, u64)],
    new_stamps: &[(RowIdentity, u64)],
    prefix_len: usize,
    suffix_len: usize,
    old_len: usize,
    new_len: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut push_dirty = |idx: usize| match ranges.last_mut() {
        Some(last) if last.end == idx => last.end = idx + 1,
        _ => ranges.push(idx..idx + 1),
    };

    for index in 0..prefix_len {
        if old_stamps[index].1 != new_stamps[index].1 {
            push_dirty(index);
        }
    }
    let old_suffix_start = old_len - suffix_len;
    let new_suffix_start = new_len - suffix_len;
    for offset in 0..suffix_len {
        if old_stamps[old_suffix_start + offset].1 != new_stamps[new_suffix_start + offset].1 {
            push_dirty(new_suffix_start + offset);
        }
    }
    ranges
}

fn build_snapshot_and_stamps(
    inputs: &TranscriptSyncInputs<'_>,
) -> (TranscriptSnapshot, Vec<(RowIdentity, u64)>) {
    let extra = usize::from(inputs.has_older)
        + usize::from(inputs.is_streaming || inputs.compacting)
        + usize::from(inputs.visible_error.is_some())
        + usize::from(inputs.live_status.is_some());
    let cap = inputs.messages.len() + extra;
    let mut rows = Vec::with_capacity(cap);
    let mut stamps = Vec::with_capacity(cap);

    if inputs.has_older {
        rows.push(TranscriptRow::LoadEarlier);
        stamps.push((
            RowIdentity::LoadEarlier,
            hash_values(&(inputs.loading_older, inputs.locale)),
        ));
    }

    let last_assistant = inputs
        .messages
        .iter()
        .rposition(|message| matches!(message.as_ref(), CachedMessage::Assistant { .. }));
    for (index, message) in inputs.messages.iter().enumerate() {
        let is_last = last_assistant == Some(index);
        rows.push(TranscriptRow::Message {
            index,
            is_last_assistant: is_last,
        });
        stamps.push((
            RowIdentity::Message(message.id().to_owned()),
            message_fingerprint(message, is_last, inputs),
        ));
    }

    if inputs.is_streaming || inputs.compacting {
        rows.push(TranscriptRow::StreamingStatus {
            compacting: inputs.compacting,
        });
        stamps.push((
            RowIdentity::StreamingStatus,
            hash_values(&(inputs.compacting, inputs.locale)),
        ));
    }

    if let Some(error) = inputs.visible_error {
        rows.push(TranscriptRow::ErrorBanner);
        stamps.push((
            RowIdentity::ErrorBanner,
            hash_values(&(
                &error.message,
                &error.details,
                inputs.error_details_open,
                inputs.locale,
            )),
        ));
    }

    if let Some(label) = &inputs.live_status {
        rows.push(TranscriptRow::LiveStatus {
            label: label.clone(),
        });
        stamps.push((
            RowIdentity::LiveStatus,
            hash_values(&(label, inputs.locale)),
        ));
    }

    (
        TranscriptSnapshot {
            rows: Arc::from(rows),
            messages: Arc::clone(&inputs.messages),
        },
        stamps,
    )
}

fn message_fingerprint(
    message: &Arc<CachedMessage>,
    is_last_assistant: bool,
    inputs: &TranscriptSyncInputs<'_>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    (Arc::as_ptr(message) as usize).hash(&mut hasher);
    match message.as_ref() {
        CachedMessage::User { .. } => {}
        CachedMessage::CompactionDivider { id, .. } => {
            inputs
                .compaction_open
                .contains(id.as_ref())
                .hash(&mut hasher);
        }
        CachedMessage::Assistant {
            id,
            segments,
            streaming,
            ..
        } => {
            is_last_assistant.hash(&mut hasher);
            (*streaming && inputs.is_streaming).hash(&mut hasher);
            for segment in segments.iter() {
                match segment {
                    CachedSegment::ActivityGroup {
                        id: group_id,
                        items,
                    } => {
                        let open = inputs
                            .trace_open
                            .get(id)
                            .is_some_and(|groups| groups.contains(group_id));
                        open.hash(&mut hasher);
                        if open {
                            for item in items.iter() {
                                if let ActivityKind::Tool(call) = &item.kind {
                                    inputs.tool_open.contains(&call.id).hash(&mut hasher);
                                }
                            }
                        }
                    }
                    CachedSegment::WriteCard { call } => {
                        inputs.diff_open.contains(&call.id).hash(&mut hasher);
                        inputs.details_open.contains(&call.id).hash(&mut hasher);
                        if let Some(batch) = result_batch(call) {
                            inputs
                                .undone_batches
                                .contains(&batch.batch_id)
                                .hash(&mut hasher);
                            inputs.undo_busy.contains(&batch.batch_id).hash(&mut hasher);
                            match inputs.diff_state.get(&batch.batch_id) {
                                None => 0_u8.hash(&mut hasher),
                                Some(DiffFetch::Loading) => 1_u8.hash(&mut hasher),
                                Some(DiffFetch::Failed(err)) => {
                                    2_u8.hash(&mut hasher);
                                    err.hash(&mut hasher);
                                }
                                Some(DiffFetch::Ready(diff)) => {
                                    3_u8.hash(&mut hasher);
                                    diff.items.len().hash(&mut hasher);
                                    diff.undone_at.is_some().hash(&mut hasher);
                                    diff.summary.hash(&mut hasher);
                                }
                            }
                        }
                    }
                    CachedSegment::ToolApproval { approval } => {
                        let call_id = &approval.request.call_id;
                        inputs
                            .approval_args_open
                            .contains(call_id)
                            .hash(&mut hasher);
                        inputs.resolved_approvals.get(call_id).hash(&mut hasher);
                    }
                    CachedSegment::Text { .. } => {}
                }
            }
        }
    }
    hasher.finish()
}

fn hash_values<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

impl ChatView {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn sync_active_transcript_scroller(&mut self, force_reset: bool, cx: &mut Context<Self>) {
        let conversation_id = self.chat.conversation_id;
        let compacting = self.compacting;
        let locale = self.locale(cx);
        let image_source_ptr = self
            .markdown_image_source
            .as_ref()
            .map(|source| Arc::as_ptr(source) as *const () as usize);
        let restored = rv_i18n::t(locale, "agent.restored.title").to_owned();
        let running_conv = conversation_id.is_some_and(|id| self.running.contains(&id));
        let diff_state = &self.diff_state;
        let undone_batches = &self.undone_batches;
        let undo_busy = &self.undo_busy;
        let diff_rev = self.diff_rev;
        let view = &mut self.conversation;
        let Some(scroller) = view.scroller.clone() else {
            return;
        };
        let is_streaming = view.streaming || running_conv;
        let live_status = view
            .live_status
            .clone()
            .or_else(|| (running_conv && !view.streaming).then_some(restored));
        let messages = view.cached_messages();
        let inputs = TranscriptSyncInputs {
            messages,
            has_older: view.has_older,
            loading_older: view.loading_older,
            is_streaming,
            compacting,
            visible_error: view.visible_error.as_ref(),
            error_details_open: view.error_details_open,
            live_status,
            trace_open: &view.trace_open,
            tool_open: &view.tool_open,
            diff_open: &view.diff_open,
            details_open: &view.details_open,
            compaction_open: &view.compaction_open,
            approval_args_open: &view.approval_args_open,
            resolved_approvals: &view.resolved_approvals,
            diff_state,
            undone_batches,
            undo_busy,
            disclosure_rev: view.disclosure_rev,
            diff_rev,
            locale,
            image_source_ptr,
        };
        view.scroller_sync.sync(
            &scroller,
            &inputs,
            force_reset,
            #[cfg(any(test, feature = "test-support"))]
            &view.perf,
            cx,
        );
    }

    pub(crate) fn ensure_transcript_scroller(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Entity<TranscriptScrollerState> {
        if let Some(scroller) = &self.conversation.scroller {
            return scroller.clone();
        }
        let locale = self.locale(cx);
        let image_source_ptr = self
            .markdown_image_source
            .as_ref()
            .map(|source| Arc::as_ptr(source) as *const () as usize);
        let is_streaming = self.is_streaming();
        let compacting = self.compacting;
        let live_status = self.live_status_label(cx);
        let messages = self.conversation.cached_messages();
        let inputs = TranscriptSyncInputs {
            messages,
            has_older: self.conversation.has_older,
            loading_older: self.conversation.loading_older,
            is_streaming,
            compacting,
            visible_error: self.conversation.visible_error.as_ref(),
            error_details_open: self.conversation.error_details_open,
            live_status,
            trace_open: &self.conversation.trace_open,
            tool_open: &self.conversation.tool_open,
            diff_open: &self.conversation.diff_open,
            details_open: &self.conversation.details_open,
            compaction_open: &self.conversation.compaction_open,
            approval_args_open: &self.conversation.approval_args_open,
            resolved_approvals: &self.conversation.resolved_approvals,
            diff_state: &self.diff_state,
            undone_batches: &self.undone_batches,
            undo_busy: &self.undo_busy,
            disclosure_rev: self.conversation.disclosure_rev,
            diff_rev: self.diff_rev,
            locale,
            image_source_ptr,
        };
        let count = self.conversation.scroller_sync.seed(&inputs);
        let scroller = cx.new(|cx| TranscriptScrollerState::new(count, cx));
        let sub = cx.observe(&scroller, |pane, scroller, cx| {
            if pane.conversation.scroller.as_ref() == Some(&scroller) {
                let scrolled_up = scroller.read(cx).is_scrolled_up();
                if scrolled_up != pane.conversation.scroller_sync.last_scrolled_up {
                    pane.conversation.scroller_sync.last_scrolled_up = scrolled_up;
                    cx.notify();
                }
            }
        });
        self.conversation.scroller_sync.last_scrolled_up = scroller.read(cx).is_scrolled_up();
        self.conversation.scroller = Some(scroller.clone());
        self.conversation.scroller_sub = Some(sub);
        scroller
    }

    pub(crate) fn sync_jump_button_visibility(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(scroller) = &self.conversation.scroller else {
            return false;
        };
        let scrolled_up = scroller.read(cx).is_scrolled_up();
        if scrolled_up != self.conversation.scroller_sync.last_scrolled_up {
            self.conversation.scroller_sync.last_scrolled_up = scrolled_up;
            true
        } else {
            false
        }
    }

    pub(crate) fn handle_transcript_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if !matches!(
            key,
            "up" | "down" | "pageup" | "pagedown" | "home" | "end" | "space"
        ) {
            return false;
        }
        let scroller = self.ensure_transcript_scroller(cx);
        let count = scroller.read(cx).item_count();
        if count == 0 {
            return true;
        }
        let top = scroller.read(cx).logical_scroll_top();
        let page_items = 3usize;
        scroller.update(cx, |state, cx| match key {
            "up" => {
                if top.offset_in_item > ARROW_SCROLL_STEP {
                    state.scroll_to_offset(
                        ListOffset {
                            item_ix: top.item_ix,
                            offset_in_item: top.offset_in_item - ARROW_SCROLL_STEP,
                        },
                        cx,
                    );
                } else if top.offset_in_item > px(0.) {
                    state.scroll_to_item(top.item_ix, cx);
                } else if top.item_ix > 0 {
                    state.scroll_to_item(top.item_ix - 1, cx);
                }
            }
            "down" => {
                if top.item_ix + 1 < count {
                    state.scroll_to_item(top.item_ix + 1, cx);
                } else {
                    state.scroll_to_end(cx);
                }
            }
            "pageup" => {
                if top.item_ix == 0 && top.offset_in_item > px(0.) {
                    let next = (top.offset_in_item - PAGE_SCROLL_STEP).max(px(0.));
                    state.scroll_to_offset(
                        ListOffset {
                            item_ix: 0,
                            offset_in_item: next,
                        },
                        cx,
                    );
                } else {
                    let target = top.item_ix.min(count).saturating_sub(page_items);
                    state.scroll_to_item(target, cx);
                }
            }
            "pagedown" | "space" => {
                let target = top.item_ix.saturating_add(page_items);
                if target < count {
                    state.scroll_to_item(target, cx);
                } else {
                    state.scroll_to_end(cx);
                }
            }
            "home" => {
                state.scroll_to_item(0, cx);
            }
            "end" => {
                state.scroll_to_end(cx);
            }
            _ => {}
        });
        self.conversation.scroller_sync.last_scrolled_up = scroller.read(cx).is_scrolled_up();
        true
    }
}
