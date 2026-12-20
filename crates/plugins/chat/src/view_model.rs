//! Derived state the pane renderers read: catalogs, effective model, context tokens, and visible messages.

use super::*;

pub(crate) fn first_enabled_model_id(provider: &ProviderSummary) -> &str {
    provider
        .models
        .iter()
        .find(|entry| entry.enabled && !entry.id.trim().is_empty())
        .or_else(|| {
            provider
                .models
                .iter()
                .find(|entry| !entry.id.trim().is_empty())
        })
        .map_or("", |entry| entry.id.as_str())
}

impl ChatView {
    pub(super) fn app(&self) -> Arc<AppService> {
        Arc::clone(&self.app)
    }

    pub(crate) fn theme(&self, cx: &gpui_kit::App) -> MonoTheme {
        self.host.services().theme(cx)
    }

    pub(crate) fn locale(&self, cx: &gpui_kit::App) -> rv_core::Locale {
        self.host.services().locale(cx)
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn t(&self, cx: &gpui_kit::App, key: &str) -> String {
        self.host.t(key, cx)
    }

    pub(crate) fn t_args(&self, cx: &gpui_kit::App, key: &str, args: &[(&str, &str)]) -> String {
        self.host.t_args(key, args, cx)
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn is_streaming(&self) -> bool {
        self.conversation.streaming
            || self
                .chat
                .conversation_id
                .is_some_and(|id| self.running.contains(&id))
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn selected_track_count(&self, cx: &Context<Self>) -> usize {
        self.selected_tracks(cx).len()
    }

    pub(super) fn selected_tracks(&self, cx: &App) -> Arc<[i64]> {
        let host = self.host.services();
        let selected = host.selected_track_ids(cx);
        if !selected.is_empty()
            && ((self.chat.conversation_id.is_some()
                && self.conversation.worklist.is_none()
                && self.active_conversation().is_none())
                || self
                    .session_worklist()
                    .is_some_and(|id| Some(id) != host.active_worklist_id(cx)))
        {
            Arc::from([])
        } else {
            selected
        }
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn session_worklist(&self) -> Option<i64> {
        self.active_conversation()
            .map(|conversation| conversation.worklist_id)
            .or(self.conversation.worklist)
            .flatten()
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn active_conversation(&self) -> Option<&ConversationSummary> {
        let id = self.chat.conversation_id?;
        self.conversations
            .iter()
            .find(|conversation| conversation.id == id)
    }

    pub(crate) fn worklist_label(&self, id: i64, cx: &Context<Self>) -> Option<String> {
        self.host
            .services()
            .worklists(cx)
            .into_iter()
            .find(|item| item.id == id)
            .map(|item| item.name)
    }

    pub(crate) fn history_conversations(&self) -> &[ConversationSummary] {
        &self.conversations
    }

    #[cfg(feature = "test-support")]
    pub fn connected_mcp_count(&self) -> usize {
        self.mcp
            .iter()
            .filter(|status| status.state == McpConnectionState::Connected)
            .count()
    }

    pub(crate) fn enabled_providers(&self) -> Vec<ProviderSummary> {
        self.providers
            .iter()
            .filter(|provider| provider.enabled)
            .cloned()
            .collect()
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn effective_provider(&self) -> Option<&ProviderSummary> {
        let enabled = || self.providers.iter().filter(|provider| provider.enabled);
        let session_provider = self
            .active_conversation()
            .map(|session| session.provider_id);
        enabled()
            .find(|provider| Some(provider.id) == self.chat.provider_id)
            .or_else(|| enabled().find(|provider| Some(provider.id) == session_provider))
            .or_else(|| {
                enabled().find(|provider| {
                    provider
                        .models
                        .iter()
                        .any(|entry| entry.enabled && !entry.id.trim().is_empty())
                })
            })
            .or_else(|| enabled().next())
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn effective_model<'a>(&'a self, provider: &'a ProviderSummary) -> &'a str {
        let fallback = first_enabled_model_id(provider);
        if self.chat.provider_id.is_some_and(|id| id != provider.id) {
            return fallback;
        }
        self.chat
            .model
            .as_deref()
            .filter(|model| !model.trim().is_empty())
            .or_else(|| {
                self.active_conversation()
                    .filter(|session| {
                        session.provider_id == provider.id && !session.model.trim().is_empty()
                    })
                    .map(|session| session.model.as_str())
            })
            .unwrap_or(fallback)
    }

    pub(crate) fn effective_model_entry<'a>(
        &'a self,
        provider: &'a ProviderSummary,
    ) -> Option<&'a rv_core::ProviderModelEntry> {
        let model_id = self.effective_model(provider);
        provider.models.iter().find(|entry| entry.id == model_id)
    }

    pub(crate) fn effective_model_label(&self, provider: &ProviderSummary) -> String {
        if let Some(entry) = self.effective_model_entry(provider) {
            return entry.effective_label().to_owned();
        }
        message_parts::short_model_name(self.effective_model(provider))
    }

    pub(super) fn resolve_session_title(&self, title: Option<&str>, cx: &gpui_kit::App) -> String {
        title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.t(cx, "agent.tab.defaultTitle"))
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn display_title(&self, cx: &Context<Self>) -> String {
        if !self.tab_title.trim().is_empty() {
            return self.tab_title.clone();
        }
        self.active_conversation()
            .and_then(|conversation| conversation.title.as_ref())
            .filter(|title| !title.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| self.t(cx, "agent.tab.defaultTitle"))
    }

    /// Popover width that stays inside the pane after the caller's horizontal inset.
    pub(crate) fn clamped_popover_width(
        &self,
        desired: f32,
        horizontal_inset: f32,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> f32 {
        let width = self
            .pane_width
            .get()
            .filter(|w| *w > 1.0)
            .or_else(|| {
                self.tab_id.as_deref().map(|tab_id| {
                    self.host
                        .services()
                        .pane_size(tab_id, window, cx)
                        .width
                        .as_f32()
                })
            })
            .unwrap_or_else(|| window.viewport_size().width.as_f32());
        (width - horizontal_inset).clamp(140.0, desired)
    }

    #[cfg(feature = "test-support")]
    pub fn context_tokens(&self) -> i64 {
        let view = &self.conversation;
        if let Some(context) = &view.context_override
            && (!view.streaming || view.active_stream_id.as_deref() == Some(&context.stream_id))
        {
            return context.tokens.saturating_add(if view.streaming {
                view.reducer.post_compaction_tokens()
            } else {
                context.reply_tokens
            });
        }
        let mut tokens = view
            .context_override
            .as_ref()
            .map_or(view.persisted_context_tokens, |context| {
                context.tokens.saturating_add(context.reply_tokens)
            });
        let checkpointed_user = view.checkpointed_user();
        if let Some(text) = view.optimistic_user.as_deref().or_else(|| {
            match view
                .reducer
                .snapshot_prefix
                .last()
                .or(checkpointed_user.as_ref())
            {
                Some(ChatMessage::User { content, .. }) => Some(content.as_str()),
                _ => None,
            }
        }) {
            tokens = tokens.saturating_add(rv_ai::estimate_text_tokens_cjk(text));
        }
        if let Some(ChatMessage::Assistant { parts, .. }) = view
            .reducer
            .live_message()
            .as_ref()
            .or(view.folded_live.as_ref())
        {
            tokens = tokens.saturating_add(rv_ai::estimate_text_tokens_cjk(&plain_assistant_text(
                parts,
            )));
        }
        tokens
    }

    pub(crate) fn can_send(&self) -> bool {
        self.catalog_loaded
            && self
                .effective_provider()
                .is_some_and(|provider| !self.effective_model(provider).trim().is_empty())
            && !self.chat.draft.trim().is_empty()
            && !self.busy_action
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn view_messages(&self) -> Vec<ChatMessage> {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.conversation.perf.borrow_mut().transcript_clones += 1;
        }
        let mut messages = self.conversation.persisted.clone();
        let snapshot = if self.conversation.streaming {
            &self.conversation.reducer.snapshot_prefix
        } else {
            &self.conversation.folded_snapshot
        };
        transcript_cache::append_snapshot(&mut messages, snapshot);
        if let Some(text) = &self.conversation.optimistic_user {
            if !matches!(snapshot.last(), Some(ChatMessage::User { content, .. }) if content == text)
            {
                messages.push(ChatMessage::User {
                    id: "optimistic-user".to_owned(),
                    content: text.clone(),
                });
            }
        } else if let Some(user) = self.conversation.checkpointed_user() {
            messages.push(user);
        }
        if let Some(live) = self.conversation.reducer.live_message() {
            messages.push(live);
        } else if let Some(folded) = &self.conversation.folded_live {
            messages.push(folded.clone());
        }
        messages
    }

    pub(crate) fn live_status_label(&self, cx: &gpui_kit::App) -> Option<String> {
        self.conversation.live_status.clone().or_else(|| {
            if self
                .chat
                .conversation_id
                .is_some_and(|id| self.running.contains(&id))
                && !self.conversation.streaming
            {
                Some(self.t(cx, "agent.restored.title"))
            } else {
                None
            }
        })
    }

    pub(crate) fn skill_popup_open(&self) -> bool {
        self.force_skill_picker || (self.chat.draft.starts_with('/') && !self.slash_dismissed)
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn filtered_skills(&self) -> Vec<SkillSummary> {
        let query = if self.chat.draft.starts_with('/') {
            self.chat.draft[1..].trim().to_lowercase()
        } else {
            String::new()
        };
        self.effective_skills()
            .filter(|skill| {
                !self
                    .chat
                    .attached_skills
                    .iter()
                    .any(|attached| attached == &skill.name)
            })
            .filter(|skill| {
                query.is_empty()
                    || skill.name.to_lowercase().contains(&query)
                    || skill
                        .display_name
                        .as_deref()
                        .is_some_and(|dn| dn.to_lowercase().contains(&query))
                    || skill.description.to_lowercase().contains(&query)
            })
            .cloned()
            .collect()
    }

    pub(super) fn effective_skills(&self) -> impl Iterator<Item = &SkillSummary> {
        self.skills.iter().filter(|skill| {
            skill.enabled
                && !skill.overridden
                && (skill.source != rv_core::SkillSourceKind::Builtin
                    || !self.skills.iter().any(|other| {
                        other.source != rv_core::SkillSourceKind::Builtin
                            && other.name == skill.name
                    }))
        })
    }

    pub(crate) fn is_mcp_tool_read_only(&self, server_id: i64, raw_name: &str) -> bool {
        self.mcp_tools
            .iter()
            .find(|tool| tool.server_id == server_id && tool.raw_name == raw_name)
            .is_some_and(|tool| tool.is_read_only)
    }
}
