//! Test probes, isolated pane fixtures, and readback for the integration harness.

use std::cell::RefCell;

use gpui_kit::accesskit::{Node, NodeId, Role};
use rv_core::SkillSummary;

#[cfg(feature = "test-support")]
pub use crate::view::{AttachedFile, ChatView, QueuedPrompt};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscriptPerfStats {
    pub transcript_clones: usize,
    pub segment_group_builds: usize,
    pub markdown_builds: usize,
    pub rendered_rows: usize,
    pub scroller_resets: usize,
    pub scroller_splices: usize,
    pub scroller_remeasures: usize,
    pub scroller_remeasured_items: usize,
}

thread_local! {
    pub static SLASH_EDITOR_ACCESSKIT: RefCell<Option<Node>> = const { RefCell::new(None) };
    pub static SLASH_LIST_ACCESSKIT: RefCell<Option<(Node, Vec<String>)>> = const { RefCell::new(None) };
}

pub(super) fn record_slash_editor(role: Role, annotate: impl FnOnce(&mut Node)) {
    let mut node = Node::new(role);
    annotate(&mut node);
    SLASH_EDITOR_ACCESSKIT.replace(Some(node));
}

pub(super) fn record_slash_list(skills: &[SkillSummary], cursor: usize) -> Option<NodeId> {
    let mut node = Node::new(Role::ListBox);
    node.set_children((1..=skills.len() as u64).map(NodeId).collect::<Vec<_>>());
    let active = node.children().get(cursor).copied();
    let names = skills.iter().map(|skill| skill.name.clone()).collect();
    SLASH_LIST_ACCESSKIT.replace(Some((node, names)));
    active
}

pub use crate::session_run_id;
#[cfg(feature = "test-support")]
pub use crate::{
    conversation_view::{CompactedContext, ConversationView},
    input_events::skill_key,
    message_list::markdown_text_view_style,
    model_effort::clamped_effort,
    tab_state::{CHAT_PLUGIN, ChatTabState},
    transcript_cache::{append_snapshot, tool_calls},
};

#[cfg(feature = "test-support")]
pub mod context_checkpoint {
    pub use crate::context_checkpoint::resolve_strategy;
    pub use rv_ai::compaction_history_hash as source_hash;
}

#[cfg(feature = "test-support")]
pub const CONTEXT_METER_NAMESPACE: &str = crate::CONTEXT_METER_NAMESPACE;

#[cfg(feature = "test-support")]
pub mod message_parts {
    pub use crate::message_parts::*;
    pub use rv_ai::estimate_active_context_tokens as estimate_context_tokens;
}

#[cfg(feature = "test-support")]
pub mod settings {
    pub use crate::settings::test_support::*;
}
