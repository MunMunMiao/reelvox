//! Popovers, skill picker, model choice, and composer/rename input events.

use super::*;

#[derive(Default)]
pub(super) struct Composition {
    pub(super) marked: bool,
    pub(super) ended_at: Option<Instant>,
}

impl Composition {
    pub(super) fn update(&mut self, marked: bool, now: Instant) {
        if self.marked && !marked {
            self.ended_at = Some(now);
        }
        self.marked = marked;
    }

    pub(super) fn intercept_enter(&self, now: Instant) -> bool {
        self.marked
            || self
                .ended_at
                .is_some_and(|end| now.saturating_duration_since(end) < IME_COMMIT_WINDOW)
    }
}

impl ChatView {
    pub(super) fn dismiss_popovers(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let trigger = if self.history_open {
            &self.history_focus
        } else if self.plus_open {
            &self.plus_focus
        } else if self.model_open {
            &self.model_focus
        } else {
            return false;
        };
        if !self.host.services().modal_open(cx) {
            trigger.focus(window, cx);
        }
        self.close_popovers_without_focus(cx);
        true
    }

    pub(super) fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer.update(cx, |state, cx| {
            if !state.focus_handle(cx).is_focused(window)
                || state.marked_text_range(window, cx).is_none()
            {
                return false;
            }
            state.unmark_text(window, cx);
            true
        });
        let rename = !composer
            && self.rename.update(cx, |state, cx| {
                if !state.focus_handle(cx).is_focused(window)
                    || state.marked_text_range(window, cx).is_none()
                {
                    return false;
                }
                state.unmark_text(window, cx);
                true
            });
        if composer || rename || self.dismiss_popovers(window, cx) {
            cx.stop_propagation();
        } else if self.skill_popup_open() {
            self.dismiss_skill_picker(cx);
            cx.stop_propagation();
        } else if self.rename_open {
            self.cancel_rename(cx);
            cx.stop_propagation();
        }
    }

    pub(crate) fn close_popovers_without_focus(&mut self, cx: &mut Context<Self>) {
        if self.history_open || self.plus_open || self.model_open || self.delete_armed {
            self.history_open = false;
            self.plus_open = false;
            self.model_open = false;
            self.delete_armed = false;
            cx.notify();
        }
    }

    pub(crate) fn toggle_plus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.plus_open;
        self.dismiss_popovers(window, cx);
        if !was_open {
            self.plus_focus.focus(window, cx);
            self.plus_open = true;
        }
        cx.notify();
    }

    pub(crate) fn toggle_attach_tracks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_track_count(cx) == 0 {
            return;
        }
        self.attach_selected_tracks = !self.attach_selected_tracks;
        self.dismiss_popovers(window, cx);
        cx.notify();
    }

    pub(crate) fn clear_track_attachment(&mut self, cx: &mut Context<Self>) {
        self.attach_selected_tracks = false;
        cx.notify();
    }

    pub(crate) fn open_skill_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.force_skill_picker = true;
        self.slash_dismissed = false;
        self.plus_open = false;
        self.skill_scroll.set_offset(gpui_kit::Point::default());
        self.skill_cursor = 0;
        self.composer
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn dismiss_skill_picker(&mut self, cx: &mut Context<Self>) {
        self.force_skill_picker = false;
        self.slash_dismissed = true;
        cx.notify();
    }

    pub(crate) fn move_skill_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.filtered_skills().len();
        if len == 0 {
            return;
        }
        let next = self.skill_cursor as isize + delta;
        self.skill_cursor = next.rem_euclid(len as isize) as usize;
        self.skill_scroll.scroll_to_item(self.skill_cursor);
        cx.notify();
    }

    pub(crate) fn pick_skill(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.chat.attached_skills.iter().any(|skill| skill == &name) {
            self.chat.attached_skills.push(name);
        }
        if self.chat.draft.starts_with('/') {
            self.chat.draft.clear();
            self.pending_composer = Some(String::new());
        }
        self.force_skill_picker = false;
        self.slash_dismissed = false;
        self.skill_cursor = 0;
        self.write_chat(cx);
        cx.notify();
    }

    pub(crate) fn remove_skill(&mut self, name: &str, cx: &mut Context<Self>) {
        self.chat.attached_skills.retain(|skill| skill != name);
        self.write_chat(cx);
        cx.notify();
    }

    pub(crate) fn open_settings_tab(&mut self, page: &'static str, cx: &mut Context<Self>) {
        self.history_open = false;
        self.plus_open = false;
        self.model_open = false;
        self.delete_armed = false;
        self.force_skill_picker = false;
        if self.chat.draft.starts_with('/') {
            self.slash_dismissed = true;
        }
        cx.notify();
        self.host
            .services()
            .open_settings_page(CHAT_PLUGIN, page, cx);
    }

    pub(crate) fn toggle_model_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_streaming() || self.busy_action || self.effective_provider().is_none() {
            return;
        }
        let was_open = self.model_open;
        self.dismiss_popovers(window, cx);
        if !was_open {
            self.model_open = true;
            self.model_scroll.set_offset(gpui_kit::Point::default());
            self.model_menu_focus.focus(window, cx);
        }
        cx.notify();
    }

    #[cfg(feature = "test-support")]
    pub fn choose_model(
        &mut self,
        provider_id: i64,
        kind: rv_core::ProviderKind,
        model: String,
        cx: &mut Context<Self>,
    ) {
        if self.is_streaming() || self.busy_action {
            return;
        }
        let changed =
            self.chat.provider_id != Some(provider_id) || self.chat.model.as_ref() != Some(&model);
        self.chat.provider_id = Some(provider_id);
        self.chat.reasoning_effort = rv_core::clamp_reasoning_effort(
            rv_core::resolve_supported_reasoning_efforts(kind, &model),
            self.chat.reasoning_effort,
        );
        self.chat.model = Some(model);
        self.write_chat(cx);
        if changed {
            self.conversation.context_override = None;
            self.conversation.persisted_context_tokens = 0;
            self.reload_messages(false, cx);
        }
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Exposed to chat integration tests")
    )]
    pub fn on_composer_event(
        &mut self,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                if !self.composer_focused {
                    self.composer_focused = true;
                    self.host.services().note_text_editing(true, cx);
                    cx.notify();
                }
            }
            InputEvent::Blur => {
                if self.draft_dirty {
                    self.write_chat(cx);
                }
                if self.composer_focused {
                    self.composer_focused = false;
                    self.host.services().note_text_editing(false, cx);
                    cx.notify();
                }
            }
            InputEvent::Change => {
                if self.suppress_draft {
                    return;
                }
                let text = input.read(cx).value().to_string();
                let prev_can_send = self.can_send();
                let prev_non_empty = !self.chat.draft.trim().is_empty();
                let prev_popup_open = self.skill_popup_open();
                let prev_slash_dismissed = self.slash_dismissed;
                self.slash_dismissed = false;
                if !text.is_empty() && !text.starts_with('/') {
                    self.force_skill_picker = false;
                }
                self.chat.draft = text;
                let next_popup_open = self.skill_popup_open();
                let chrome_changed = prev_can_send != self.can_send()
                    || prev_non_empty != !self.chat.draft.trim().is_empty()
                    || prev_popup_open
                    || next_popup_open
                    || prev_slash_dismissed != self.slash_dismissed;
                if next_popup_open {
                    self.skill_scroll.set_offset(gpui_kit::Point::default());
                    self.skill_cursor = 0;
                }
                if chrome_changed {
                    self.write_chat(cx);
                    cx.notify();
                } else {
                    if let Some(tab_id) = self.tab_id.as_deref()
                        && let Some(record) = self.host.services().tab(tab_id, cx)
                        && let Some(mut chat) = ChatTabState::from_record(&record)
                    {
                        chat.draft.clone_from(&self.chat.draft);
                        self.host
                            .services()
                            .set_tab_state_quiet(tab_id, encode_state(&chat), cx);
                    }
                    self.draft_dirty = true;
                    self.draft_save_seq = self.draft_save_seq.wrapping_add(1);
                    let seq = self.draft_save_seq;
                    cx.spawn(async move |pane, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(300))
                            .await;
                        let _ = pane.update(cx, |pane, cx| {
                            if pane.draft_dirty && pane.draft_save_seq == seq {
                                pane.write_chat(cx);
                            }
                        });
                    })
                    .detach();
                }
            }
            InputEvent::PressEnter { shift, .. } if !shift && composer::is_submit(event) => {
                if self.skill_popup_open() {
                    let skills = self.filtered_skills();
                    if !skills.is_empty() {
                        let index = self.skill_cursor.min(skills.len() - 1);
                        if let Some(skill) = skills.get(index).cloned() {
                            self.pick_skill(skill.name, cx);
                        }
                        return;
                    }
                }
                self.submit_composer(cx);
            }
            _ => {}
        }
    }

    pub(super) fn on_rename_event(
        &mut self,
        _input: &Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                if !self.rename_focused {
                    self.rename_focused = true;
                    self.host.services().note_text_editing(true, cx);
                }
            }
            InputEvent::Blur => {
                if self.rename_focused {
                    self.rename_focused = false;
                    self.host.services().note_text_editing(false, cx);
                }
            }
            InputEvent::PressEnter { shift: false, .. } => self.commit_rename(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        }
    }

    pub(super) fn prepare_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model_open
            && (self.is_streaming() || self.busy_action || self.effective_provider().is_none())
        {
            if self.model_menu_focus.contains_focused(window, cx) {
                let focus = if self.effective_provider().is_some() {
                    &self.model_focus
                } else {
                    &self.history_focus
                };
                focus.focus(window, cx);
            }
            self.model_open = false;
        }
        if self.rename_form_focus.contains_focused(window, cx)
            && self.host.services().modal_open(cx)
        {
            self.chat_focus.focus(window, cx);
        }
        if std::mem::take(&mut self.restore_history_focus)
            && !self.host.services().modal_open(cx)
            && self.chat_focus.contains_focused(window, cx)
        {
            self.history_focus.focus(window, cx);
        }
        let placeholder = SharedString::from(self.t(cx, "agent.composer.placeholderGlobal"));
        if self.composer.read(cx).presentation().placeholder() != &placeholder {
            self.composer.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
        if let Some(text) = self.pending_rename.take() {
            let can_focus = !self.host.services().modal_open(cx)
                && (window.focused(cx).is_none() || self.chat_focus.contains_focused(window, cx));
            self.rename.update(cx, |input, cx| {
                input.set_value(text, window, cx);
                input.select_all(window, cx);
                if can_focus {
                    input.focus(window, cx);
                }
            });
        }
        if let Some(text) = self.pending_composer.take() {
            let current = self.composer.read(cx).value().to_string();
            if current != text {
                self.suppress_draft = true;
                self.composer
                    .update(cx, |input, cx| input.set_value(text, window, cx));
                self.suppress_draft = false;
            }
        }
    }

    pub(super) fn toast(&self, cx: &mut Context<Self>, key: &str, tone: ToastTone) {
        let message = self.t(cx, key);
        self.host.services().push_toast(message, tone, cx);
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Exposed to chat integration tests")
)]
pub fn skill_key(skill: &SkillSummary) -> String {
    let source = match skill.source {
        rv_core::SkillSourceKind::Builtin => "builtin",
        rv_core::SkillSourceKind::User => "user",
    };
    format!("{source}-{}", skill.name)
}
