//! Fixture injection for tests and the playground, plus test-only introspection.
#![cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        dead_code,
        reason = "Fixture helpers are exposed to external rv-ui plugin integration tests via test-support"
    )
)]

use super::*;
use rv_core::ReasoningEffort;

impl ChatView {
    pub fn locating_track_id(&self) -> Option<i64> {
        match self.locating_track? {
            LocateTrack::ResolvingWorklist(id) | LocateTrack::LocatingInLibrary(id) => Some(id),
        }
    }

    pub fn has_visible_error_for_test(&self) -> bool {
        self.conversation.visible_error.is_some()
    }

    pub fn render_count_for_test(&self) -> usize {
        self.render_count
    }

    /// Override how images resolve in a markdown layout fixture.
    pub fn set_markdown_image_source<F>(&mut self, resolver: F, cx: &mut Context<Self>)
    where
        F: Fn(&gpui_kit::SharedUri) -> gpui_kit::ImageSource + Send + Sync + 'static,
    {
        self.markdown_image_source = Some(Arc::new(resolver));
        self.sync_active_transcript_scroller(false, cx);
        cx.notify();
    }

    /// Feed one wire event directly (used by tests and standalone playground fixtures).
    pub fn inject_wire(&mut self, event: AgentStreamWireEvent, cx: &mut Context<Self>) {
        if let AgentStreamWireEvent::Chunk { stream_id, .. } = &event {
            self.direct_streams.insert(stream_id.clone());
        }
        if self.chat.conversation_id.is_none() {
            if let AgentStreamWireEvent::Chunk { stream_id, chunk } = &event
                && self.conversation.active_stream_id.is_none()
                && chunk["type"] == "RUN_STARTED"
            {
                self.conversation.active_stream_id = Some(stream_id.clone());
                self.conversation.streaming = true;
            }
            self.on_wire_for(event, None, cx);
        } else {
            self.on_wire(event, false, cx);
        }
    }

    /// Feed a broadcast copy. Direct streams drop these once they are registered.
    pub fn inject_broadcast_for_test(
        &mut self,
        event: AgentStreamWireEvent,
        cx: &mut Context<Self>,
    ) {
        self.on_wire(event, true, cx);
    }

    /// Synchronously seed provider/skill catalogs from the in-memory `AppService`.
    pub fn seed_catalog_sync(&mut self, cx: &mut Context<Self>) {
        // A pending bootstrap read must never overwrite the synchronous fixture.
        self.catalog_gen = self.catalog_gen.wrapping_add(1);
        self.conversations_epoch = self.conversations_epoch.wrapping_add(1);
        let app = self.app();
        if let Ok(providers) = app.providers_list() {
            self.providers = providers;
        }
        if let Ok(skills) = app.skills_list() {
            self.skills = skills;
        }
        if let Ok(mcp) = app.mcp_statuses() {
            self.mcp = mcp;
        }
        if let Ok(mcp_tools) = app.mcp_tools(&rv_core::McpToolsParams { id: None }) {
            self.mcp_tools = mcp_tools;
        }
        if let Ok(conversations) =
            app.agent_conversations_list(&ConversationsListParams { worklist_id: None })
        {
            self.conversations = conversations;
        }
        self.catalog_loaded = true;
        if self.chat.provider_id.is_none()
            && let Some(default_provider) = self
                .providers
                .iter()
                .find(|provider| {
                    provider.enabled
                        && provider
                            .models
                            .iter()
                            .any(|entry| entry.enabled && !entry.id.trim().is_empty())
                })
                .or_else(|| self.providers.iter().find(|provider| provider.enabled))
        {
            self.chat.provider_id = Some(default_provider.id);
            let model = crate::view_model::first_enabled_model_id(default_provider);
            if !model.is_empty() {
                self.chat.model = Some(model.to_owned());
            }
        }
        cx.notify();
    }

    /// Refresh catalogs after a test mutates the in-memory app service.
    pub fn reload_for_test(&mut self, cx: &mut Context<Self>) {
        self.reload_catalog(cx);
        self.reload_conversations(cx);
        self.reload_messages(false, cx);
    }

    /// Replace the composer draft and the dock-tab mirror.
    pub fn set_draft_for_test(&mut self, text: String, cx: &mut Context<Self>) {
        self.skill_scroll.set_offset(gpui_kit::Point::default());
        self.slash_dismissed = false;
        self.chat.draft = text.clone();
        self.pending_composer = Some(text);
        self.write_chat(cx);
        cx.notify();
    }

    pub fn test_conversation_id(&self) -> Option<i64> {
        self.chat.conversation_id
    }

    pub fn test_draft(&self) -> &str {
        &self.chat.draft
    }

    pub fn test_effort(&self) -> Option<ReasoningEffort> {
        self.chat.reasoning_effort
    }

    pub fn test_model(&self) -> Option<&str> {
        self.chat.model.as_deref()
    }

    pub fn show_history_top_for_test(&mut self, cx: &mut Context<Self>) {
        self.scroll_to_item_for_test(0, cx);
    }

    pub fn scroll_to_item_for_test(&mut self, index: usize, cx: &mut Context<Self>) {
        let scroller = self.ensure_transcript_scroller(cx);
        self.sync_active_transcript_scroller(false, cx);
        scroller.update(cx, |state, cx| {
            state.scroll_to_item(index, cx);
        });
        self.conversation.scroller_sync.last_scrolled_up = scroller.read(cx).is_scrolled_up();
        cx.notify();
    }

    pub fn scroller_is_scrolled_up(&self, cx: &gpui_kit::App) -> bool {
        self.conversation
            .scroller
            .as_ref()
            .is_some_and(|scroller| scroller.read(cx).is_scrolled_up())
    }

    pub fn scroller_is_following_tail(&self, cx: &gpui_kit::App) -> bool {
        self.conversation
            .scroller
            .as_ref()
            .is_none_or(|scroller| scroller.read(cx).is_following_tail())
    }

    pub fn scroller_logical_top(&self, cx: &gpui_kit::App) -> Option<gpui_kit::ListOffset> {
        self.conversation
            .scroller
            .as_ref()
            .map(|scroller| scroller.read(cx).logical_scroll_top())
    }

    pub fn scroller_item_count(&self, cx: &gpui_kit::App) -> usize {
        self.conversation
            .scroller
            .as_ref()
            .map_or(0, |scroller| scroller.read(cx).item_count())
    }

    pub fn test_skills(&self) -> &[String] {
        &self.chat.attached_skills
    }

    pub fn test_messages(&self) -> Vec<ChatMessage> {
        self.view_messages()
    }

    pub fn test_queued(&self) -> &[QueuedPrompt] {
        &self.conversation.queued
    }
}
