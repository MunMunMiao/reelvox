//! Conversation history: select, switch, create, rename, delete, and compact.

use super::*;

impl ChatView {
    pub(crate) fn toggle_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.history_open;
        self.dismiss_popovers(window, cx);
        if !was_open {
            self.history_focus.focus(window, cx);
            self.history_open = true;
            self.history_scroll.set_offset(gpui_kit::Point::default());
        }
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn select_conversation(&mut self, id: i64, cx: &mut Context<Self>) {
        self.history_open = false;
        if self.chat.conversation_id == Some(id) || self.busy_action {
            cx.notify();
            return;
        }
        let target = session_run_id(id);
        let invocation = Invocation {
            track_ids: vec![],
            worklist_id: None,
            arg: Some(id.to_string().into()),
        };
        if self
            .host
            .services()
            .has_running_tab(CHAT_PLUGIN, &target, cx)
        {
            self.host
                .services()
                .run_plugin_command(CHAT_PLUGIN, "open-session", invocation, cx);
            cx.notify();
            return;
        }
        if self.host.run_id(cx).as_deref() == Some("new")
            && !self.is_streaming()
            && self.host.rebind_run_id(target, cx)
        {
            if let Some(conversation) = self
                .conversations
                .iter()
                .find(|conversation| conversation.id == id)
                .cloned()
            {
                self.tab_title = self.resolve_session_title(conversation.title.as_deref(), cx);
                self.chat.provider_id = Some(conversation.provider_id);
                self.chat.model = Some(conversation.model);
                self.chat.reasoning_effort = None;
            } else {
                self.tab_title = self.t(cx, "agent.tab.defaultTitle");
            }
            self.set_conversation(Some(id), cx);
            return;
        }
        self.host
            .services()
            .run_plugin_command(CHAT_PLUGIN, "open-session", invocation, cx);
        cx.notify();
    }

    fn set_conversation(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        self.switch_conversation_view(id);
        self.write_chat(cx);
        self.sync_active_transcript_scroller(false, cx);
        self.reload_messages(false, cx);
        cx.notify();
    }

    /// Resets the single-session transcript view when binding this tab to conversation `id`.
    pub(super) fn switch_conversation_view(&mut self, id: Option<i64>) {
        self.conversation = ConversationView::default();
        self.chat.conversation_id = id;
        self.conversation.worklist = self.active_conversation().map(|item| item.worklist_id);
        self.retry_creation = None;
        self.busy_action = false;
        self.compacting = false;
        self.rename_open = false;
        self.pending_rename = None;
        self.delete_armed = false;
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        self.close_popovers_without_focus(cx);
        self.host.services().launch_default(CHAT_PLUGIN, cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn begin_rename(&mut self, cx: &mut Context<Self>) {
        if self.chat.conversation_id.is_none() || self.busy_action {
            return;
        }
        let seed = self.display_title(cx);
        self.rename_open = true;
        self.history_open = false;
        self.pending_rename = Some(seed);
        cx.notify();
    }

    pub(crate) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.rename_open = false;
        self.pending_rename = None;
        self.restore_history_focus = !self.host.services().modal_open(cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn commit_rename(&mut self, cx: &mut Context<Self>) {
        if !self.rename_open || self.busy_action {
            return;
        }
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        let title = self.rename.read(cx).value().trim().to_owned();
        if title.is_empty() {
            return;
        }
        if title.chars().count() > 200 {
            self.toast(cx, "agent.menu.renameError", ToastTone::Warn);
            return;
        }
        let app = self.app();
        self.busy_action = true;
        #[cfg(any(test, feature = "test-support"))]
        let gate = self.rename_gate.take();
        self.spawn_io(
            cx,
            async move {
                #[cfg(any(test, feature = "test-support"))]
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                app.agent_conversation_rename(&RenameConversationParams {
                    conversation_id,
                    title: title.clone(),
                })
                .map(|summary| (summary, title))
            },
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    return;
                }
                pane.busy_action = false;
                match result {
                    Ok((summary, title)) => {
                        pane.conversations_epoch = pane.conversations_epoch.wrapping_add(1);
                        let resolved = pane.resolve_session_title(
                            summary.title.as_deref().or(Some(title.as_str())),
                            cx,
                        );
                        if pane.tab_title != resolved {
                            pane.tab_title = resolved.clone();
                            pane.host.set_title(Some(resolved), cx);
                        }
                        pane.rename_open = false;
                        pane.restore_history_focus = !pane.host.services().modal_open(cx);
                        if let Some(slot) = pane
                            .conversations
                            .iter_mut()
                            .find(|conversation| conversation.id == summary.id)
                        {
                            *slot = summary;
                        }
                    }
                    Err(error) => {
                        let message =
                            friendly_code(pane.locale(cx), error.code.as_str(), &error.message);
                        pane.host.services().push_toast(message, ToastTone::Err, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn delete_active(&mut self, cx: &mut Context<Self>) {
        if self.busy_action {
            return;
        }
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        let app = self.app();
        self.busy_action = true;
        self.history_open = false;
        self.delete_armed = false;
        self.restore_history_focus = true;
        self.spawn_blocking_io(
            cx,
            move || app.agent_conversation_delete(&ConversationIdParams { conversation_id }),
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    pane.reload_conversations(cx);
                    return;
                }
                pane.busy_action = false;
                match result {
                    Ok(_) => {
                        pane.conversations_epoch = pane.conversations_epoch.wrapping_add(1);
                        pane.conversations.retain(|item| item.id != conversation_id);
                        if let Some(tab_id) = pane.tab_id.clone() {
                            pane.host.services().close_tab(&tab_id, cx);
                        } else {
                            pane.tab_title = String::new();
                            pane.set_conversation(None, cx);
                        }
                    }
                    Err(error) => {
                        let message =
                            friendly_code(pane.locale(cx), error.code.as_str(), &error.message);
                        pane.host.services().push_toast(message, ToastTone::Err, cx);
                    }
                }
                cx.notify();
            },
        );
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn compact_active(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.conversation_id else {
            return;
        };
        if self.is_streaming() || self.busy_action {
            return;
        }
        let app = self.app();
        self.busy_action = true;
        self.compacting = true;
        self.history_open = false;
        self.plus_open = false;
        self.sync_active_transcript_scroller(false, cx);
        self.spawn_io(
            cx,
            async move {
                app.agent_compact(&ConversationIdParams { conversation_id })
                    .await
            },
            move |pane, result, cx| {
                if pane.chat.conversation_id != Some(conversation_id) {
                    return;
                }
                pane.busy_action = false;
                pane.compacting = false;
                pane.sync_active_transcript_scroller(false, cx);
                match result {
                    Ok(AgentCompactResult {
                        compacted: true,
                        messages_before,
                        messages_after,
                        ..
                    }) => {
                        let count = messages_before.saturating_sub(messages_after).to_string();
                        let message =
                            pane.t_args(cx, "agent.compaction.completed", &[("count", &count)]);
                        pane.host.services().push_toast(message, ToastTone::Ok, cx);
                        pane.reload_messages(true, cx);
                    }
                    Ok(_) => pane.toast(cx, "agent.compaction.completedUnknown", ToastTone::Ok),
                    Err(_) => pane.toast(cx, "agent.compaction.failed", ToastTone::Err),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}
