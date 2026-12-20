//! Which compaction strategy and portable checkpoint the context meter reads.
//!
//! `rv-ai` owns the checkpoint format, its TanStack source hash and the strategy key; this
//! module only picks the provider and model the meter describes.

use rv_app::AppService;

use super::CONTEXT_BUDGET;

pub(super) use rv_ai::PortableCheckpoint;
pub(super) use rv_ai::compaction_history_hash as source_hash;

/// The stored portable checkpoint when it still describes `messages`; `Err` when one is
/// stored but stale, so the meter falls back to counting every message.
pub(super) fn load_portable(
    app: &AppService,
    conversation_id: i64,
    strategy: &str,
    messages: &[rv_ai::StoredMessage],
) -> Result<Option<PortableCheckpoint>, ()> {
    app.agent_portable_checkpoint_blocking(conversation_id, strategy, messages)
        .map_err(|_| ())
}

#[cfg(feature = "test-support")]
pub fn resolve_strategy(
    app: &AppService,
    conversation_id: i64,
    selection: Option<(Option<i64>, Option<String>)>,
) -> Option<(String, String)> {
    let conversation = app
        .agent_conversation(&rv_core::ConversationIdParams { conversation_id })
        .ok()?;
    resolve_strategy_for(app, conversation, selection)
}

/// The compaction strategy key and meter key for `conversation` under the pane's selection.
pub(super) fn resolve_strategy_for(
    app: &AppService,
    conversation: rv_core::ConversationSummary,
    selection: Option<(Option<i64>, Option<String>)>,
) -> Option<(String, String)> {
    let (provider_id, model) = selection.unwrap_or_default();
    let provider = app
        .providers_get_blocking(provider_id.unwrap_or(conversation.provider_id))
        .ok()?;
    let model = model
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| {
            if provider.id == conversation.provider_id && !conversation.model.trim().is_empty() {
                conversation.model
            } else {
                crate::view_model::first_enabled_model_id(&provider).to_owned()
            }
        });
    let portable = rv_ai::compaction_strategy_key(&provider, &model, CONTEXT_BUDGET);
    let meter = format!("{}:{model}:{portable}", provider.id);
    Some((portable, meter))
}
