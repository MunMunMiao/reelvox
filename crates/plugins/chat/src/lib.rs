#![forbid(unsafe_code)]
//! AI chat tab.
//!
//! `ChatView` is the dock pane for one chat tab. It loads providers,
//! skills, conversations, and messages through [`rv_app::AppService`], and folds
//! live `AgentStreamWireEvent`s into the transcript.

mod code_block;
mod composer;
mod context_checkpoint;
mod conversation_view;
mod conversations;
mod empty_state;
#[cfg(any(test, feature = "test-support"))]
mod fixtures;
mod header;
mod history_menu;
mod input_events;
mod loading;
mod message_actions;
mod message_list;
mod message_parts;
mod model_effort;
mod runs;
mod settings;
mod stream_events;
mod tab_state;
mod thinking_trace;
mod tool_approval_card;
mod tool_card;
mod transcript_actions;
mod transcript_cache;
mod transcript_scroller;
mod view_model;
mod write_receipt;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod view;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use conversation_view::{
    CompactedContext, ContextMeterCheckpoint, ConversationView, checkpoint_context_tokens,
};
use futures::StreamExt;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Escape, InputEvent, InputState, TextareaState};
use gpui_kit::base::{ElementExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, AppContext, Context, Entity, EntityInputHandler, FocusHandle, Focusable,
    IntoElement, ParentElement, Pixels, Render, ScrollHandle, SharedString, Styled, Subscription,
    WeakEntity, Window, div, px, size,
};
use input_events::{Composition, skill_key};
#[cfg(feature = "test-support")]
use message_parts::plain_assistant_text;
use message_parts::{
    ChatMessage, EditReceiptInfo, MessagePart, RunOutcome, StreamReducer, ToolCallState,
    estimate_context_tokens,
};
use rv_app::AppService;

use runs::{LocalRun, StreamNote, friendly_code, reducer_error};
use rv_components::ToastTone;
#[cfg(feature = "test-support")]
use rv_core::McpConnectionState;
use rv_core::{
    AgentCompactResult, AgentMessageRow, AgentMessagesPage, AgentStreamStartParams,
    AgentStreamWireEvent, ConversationIdParams, ConversationSummary, ConversationsListParams,
    CreateConversationInput, EditBatchDiff, McpServerStatus, MessagesListParams, ProviderSummary,
    RenameConversationParams, SkillSummary, TabRecord, TrackWorklistsParams, UndoBatchParams,
};
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_plugin_api::{
    CommandContribution, EntryManifest, HostEvent, Invocation, LaunchPlan, LauncherContribution,
    PluginCategory, PluginEntry, PluginHost, PluginModule, ReopenAction, SelectionScope,
    SettingsPageContribution, SettingsSearchContribution, SurfaceKind, encode_state,
};
use rv_ui_kit::theme::{MonoTheme, metrics};
use tab_state::{CHAT_PLUGIN, ChatTabState};
use transcript_actions::move_trace_disclosure;
use view::{AttachedFile, ChatView, LocateTrack, QueuedPrompt};

/// Readable measure of the AI transcript, empty state and composer column.
pub(crate) const TRANSCRIPT_MAX_W: gpui_kit::Pixels = px(640.);
use transcript_cache::{
    dropped_tool, is_recovered_receipt, replay_matches, replay_tool_matches, tool_calls,
};

const PAGE_SIZE: i64 = 50;
const CONTEXT_BUDGET: i64 = 64_000;
const CONTEXT_METER_NAMESPACE: &str = "reelvox:context-meter";
const IME_COMMIT_WINDOW: Duration = Duration::from_millis(50);
const CHAT_MIN_WIDTH: Pixels = px(220.);
const CHAT_MIN_HEIGHT: Pixels = px(220.);

/// Run error shown above the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VisibleError {
    pub message: String,
    pub details: String,
    pub code: String,
}

/// Diff fetch for one edit batch.
#[derive(Clone, Debug)]
pub(crate) enum DiffFetch {
    Loading,
    Ready(EditBatchDiff),
    Failed(String),
}

type MarkdownImageSource = Arc<dyn Fn(&gpui_kit::SharedUri) -> gpui_kit::ImageSource + Send + Sync>;

impl ChatView {
    /// Bind the pane to its dock tab and start catalog loads.
    #[cfg_attr(
        not(feature = "test-support"),
        expect(
            unreachable_pub,
            reason = "The playground constructs an isolated chat pane"
        )
    )]
    pub fn new(host: PluginHost, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = host.t("agent.composer.placeholderGlobal", cx);
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder(placeholder)
        });
        let rename = cx.new(|cx| InputState::new(window, cx));
        let composer_sub = cx.subscribe(&composer, |this, input, event: &InputEvent, cx| {
            this.on_composer_event(&input, event, cx);
        });
        let rename_sub = cx.subscribe(&rename, |this, input, event: &InputEvent, cx| {
            this.on_rename_event(&input, event, cx);
        });
        let composer_ime_sub = cx.observe_in(&composer, window, |this, input, window, cx| {
            let marked = input.update(cx, |state, cx| {
                state.marked_text_range(window, cx).is_some()
            });
            this.composer_ime
                .update(marked, cx.background_executor().now());
        });
        let rename_ime_sub = cx.observe_in(&rename, window, |this, input, window, cx| {
            let marked = input.update(cx, |state, cx| {
                state.marked_text_range(window, cx).is_some()
            });
            this.rename_ime
                .update(marked, cx.background_executor().now());
        });
        let events = host.services().events(cx);
        let host_events = cx.subscribe(&events, |pane, _, event, cx| pane.on_host_event(event, cx));
        let pane = cx.weak_entity();
        let escape_keys = cx.intercept_keystrokes(move |event, window, cx| {
            if event.keystroke.key != "escape" || window.default_prevented() {
                return;
            }
            let Some(pane) = pane.upgrade() else { return };
            let pane = pane.read(cx);
            // Route Escape back through Chat when focus has moved to an ancestor.
            if (pane.history_open
                || pane.plus_open
                || pane.model_open
                || pane.rename_open
                || pane.skill_popup_open())
                && !pane.host.services().modal_open(cx)
                && window.focused(cx).is_some_and(|focus| {
                    focus != pane.chat_focus && focus.contains(&pane.chat_focus, window)
                })
            {
                pane.chat_focus.clone().dispatch_action(&Escape, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        let app = host.services().app(cx);
        let handle = host.services().tokio(cx);
        let mut broadcast = app.subscribe_agent_stream();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let forwarder = handle.spawn(async move {
            loop {
                match broadcast.recv().await {
                    Ok(event) => {
                        if tx.unbounded_send(event).is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let release = cx.on_release(move |this, cx| {
            forwarder.abort();
            this.cancel_local_runs(cx);
            if this.composer_focused {
                this.host.services().note_text_editing(false, cx);
            }
            if this.rename_focused {
                this.host.services().note_text_editing(false, cx);
            }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(event) = rx.next().await {
                let _ = this.update(cx, |pane, cx| pane.on_wire(event, true, cx));
            }
        })
        .detach();
        let mut pane = Self {
            tab_id: host.tab_id().cloned(),
            host,
            app,
            chat: ChatTabState::default(),
            tab_title: String::new(),
            providers: Vec::new(),
            skills: Vec::new(),
            mcp: Vec::new(),
            mcp_tools: Vec::new(),
            conversations: Vec::new(),
            conversation: ConversationView::default(),
            conversations_epoch: 0,
            catalog_loaded: false,
            #[cfg(any(test, feature = "test-support"))]
            render_count: 0,
            run_generation: 0,
            local_runs: HashMap::new(),
            observed_streams: HashMap::new(),
            retry_creation: None,
            #[cfg(any(test, feature = "test-support"))]
            start_gate: None,
            #[cfg(any(test, feature = "test-support"))]
            rename_gate: None,
            direct_streams: HashSet::new(),
            ended_streams: HashSet::new(),
            running: Vec::new(),
            error_copied: false,
            queue_seq: 0,
            attach_selected_tracks: false,
            attach_playing_track: false,
            attach_worklist_summary: false,
            attached_files: Vec::new(),
            busy_action: false,
            compacting: false,
            history_open: false,
            history_focus: cx.focus_handle(),
            chat_focus: cx.focus_handle(),
            history_menu_focus: cx.focus_handle().tab_stop(false),
            delete_cancel_focus: cx.focus_handle(),
            history_scroll: ScrollHandle::new(),
            rename_form_focus: cx.focus_handle().tab_stop(false),
            model_focus: cx.focus_handle(),
            model_menu_focus: cx.focus_handle().tab_stop(false),
            plus_focus: cx.focus_handle(),
            transcript_focus: cx.focus_handle().tab_stop(true),
            delete_armed: false,
            rename_open: false,
            plus_open: false,
            model_open: false,
            force_skill_picker: false,
            slash_dismissed: false,
            skill_cursor: 0,
            skill_scroll: ScrollHandle::new(),
            diff_state: HashMap::new(),
            diff_rev: 0,
            locating_track: None,
            undone_batches: HashSet::new(),
            undo_busy: HashSet::new(),
            composer,
            rename,
            composer_ime: Composition::default(),
            rename_ime: Composition::default(),
            composer_focused: false,
            rename_focused: false,
            suppress_draft: false,
            pending_composer: None,
            pending_rename: None,
            draft_dirty: false,
            draft_save_seq: 0,
            restore_history_focus: false,
            catalog_gen: 0,
            copied_reply: None,
            copied_user: None,
            copied_code: HashMap::new(),
            copy_generation: 0,
            pane_width: std::rc::Rc::new(std::cell::Cell::new(None)),
            markdown_image_source: None,
            _host_events: host_events,
            _composer_sub: composer_sub,
            _rename_sub: rename_sub,
            _composer_ime: composer_ime_sub,
            _rename_ime: rename_ime_sub,
            _escape_keys: escape_keys,
            _release: release,
        };
        pane.bootstrap(cx);
        pane
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.render_count += 1;
        }
        self.prepare_inputs(window, cx);
        let theme = self.theme(cx);
        let tab_id = self.tab_id.clone().unwrap_or_else(|| "chat".into());
        let missing = self.effective_provider().is_none();
        let hero = self.chat.conversation_id.is_none()
            && self.conversation.persisted.is_empty()
            && self.conversation.folded_live.is_none()
            && self.conversation.optimistic_user.is_none()
            && self.conversation.visible_error.is_none()
            && !self.conversation.streaming;
        let body = if !self.catalog_loaded {
            div()
                .id("chat-provider-checking")
                .test_support()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child(self.t(cx, "agent.provider.checking"))
                .into_any_element()
        } else if missing {
            empty_state::render_provider_missing(self, cx)
        } else if hero {
            empty_state::render_empty_hero(self, window, cx)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(message_list::render_message_list(self, window, cx))
                .child(
                    div()
                        .flex_shrink_0()
                        .w_full()
                        .max_w(TRANSCRIPT_MAX_W)
                        .mx_auto()
                        .px(metrics::SPACE_12)
                        .pb(metrics::SPACE_8)
                        .child(composer::render_composer(self, window, cx)),
                )
                .into_any_element()
        };
        let pane_width = self.pane_width.clone();
        div()
            .id(SharedString::from(format!("chat-tab-pane-{tab_id}")))
            .test_support()
            .size_full()
            .tab_group()
            .track_focus(&self.chat_focus)
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .on_prepaint(move |bounds, _, _| {
                pane_width.set(Some(bounds.size.width.as_f32()));
            })
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.dismiss_popovers(window, cx);
                }),
            )
            .capture_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.handle_escape(window, cx);
                    }
                }),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.handle_escape(window, cx);
            }))
            .child(header::render_header(self, window, cx))
            .child(body)
    }
}

struct ChatModule {
    entries: [Rc<dyn PluginEntry>; 1],
    settings_pages: [SettingsPageContribution; 3],
}

struct ChatEntry(EntryManifest);

pub fn session_run_id(conversation_id: i64) -> String {
    format!("session:{conversation_id}")
}

pub(crate) fn is_blank_run_id(run_id: &str) -> bool {
    run_id == "new" || run_id.starts_with("new:")
}

pub fn module() -> Rc<dyn PluginModule> {
    let entry: Rc<dyn PluginEntry> = Rc::new(ChatEntry(EntryManifest {
        id: CHAT_PLUGIN,
        module_id: CHAT_PLUGIN,
        name_key: "chat.name",
        icon: IconName::MessageSquare,
        category: PluginCategory::Ai,
        selection: SelectionScope::Any,
        launcher: Some(LauncherContribution {
            run_id: "new",
            command_label_key: "shell.dock.newChat",
            keywords: &["new AI session", "conversation"],
        }),
        surface: SurfaceKind::CanvasBlock {
            default_span: (16, 28),
        },
        min_size: size(CHAT_MIN_WIDTH, CHAT_MIN_HEIGHT),
        menu_items: vec![],
        commands: vec![
            CommandContribution {
                id: "open-session",
                label_key: "shell.dock.newChat",
                keywords: &[],
                shortcuts: &[],
                native_menu: None,
                selection: SelectionScope::Any,
                hidden: true,
            },
            CommandContribution {
                id: "ask-prompt",
                label_key: "shell.dock.newChat",
                keywords: &[],
                shortcuts: &[],
                native_menu: None,
                selection: SelectionScope::Any,
                hidden: true,
            },
        ],
    }));
    Rc::new(ChatModule {
        entries: [entry],
        settings_pages: [
            SettingsPageContribution {
                id: "providers",
                label_key: "providers.section",
                icon: IconName::Server,
            },
            SettingsPageContribution {
                id: "skills",
                label_key: "skills.section",
                icon: IconName::Zap,
            },
            SettingsPageContribution {
                id: "mcp",
                label_key: "mcp.section",
                icon: IconName::Plug,
            },
        ],
    })
}

impl PluginModule for ChatModule {
    fn id(&self) -> &'static str {
        CHAT_PLUGIN
    }

    fn name_key(&self) -> &'static str {
        "chat.name"
    }

    fn entries(&self) -> &[Rc<dyn PluginEntry>] {
        &self.entries
    }

    fn settings_pages(&self) -> &[SettingsPageContribution] {
        &self.settings_pages
    }

    fn settings_page(
        &self,
        page_id: &str,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyView> {
        settings::page(page_id, host, window, cx)
    }

    fn settings_search_entries(
        &self,
        host: &PluginHost,
        views: &[(&'static str, AnyView)],
        cx: &App,
    ) -> Vec<SettingsSearchContribution> {
        settings::search_entries(host, views, cx)
    }
}

impl PluginEntry for ChatEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        debug_assert_eq!(host.tab_id(), Some(&tab_id));
        cx.new(|cx| ChatView::new(host, window, cx)).into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        match command_id {
            "open-session" => {
                let id = invocation
                    .arg
                    .as_deref()
                    .and_then(|raw| raw.trim().parse::<i64>().ok())
                    .filter(|&id| id > 0)?;
                Some(LaunchPlan {
                    run_id: session_run_id(id),
                    state: encode_state(&ChatTabState {
                        conversation_id: Some(id),
                        ..ChatTabState::default()
                    }),
                    title: None,
                })
            }
            "ask-prompt" => Some(LaunchPlan {
                run_id: "new".to_owned(),
                state: encode_state(&ChatTabState {
                    draft: invocation.arg.map(Into::into).unwrap_or_default(),
                    ..ChatTabState::default()
                }),
                title: None,
            }),
            _ => None,
        }
    }

    fn on_reopen(
        &self,
        existing: &TabRecord,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        if command_id == Some("ask-prompt") {
            let mut updated = ChatTabState::from_record(existing).unwrap_or_default();
            updated.draft = invocation
                .and_then(|inv| inv.arg.as_deref())
                .unwrap_or_default()
                .to_owned();
            host.services()
                .set_tab_state(&existing.id, encode_state(&updated), cx);
        }
        ReopenAction::Focus
    }

    fn tab_subject_changed(&self, previous: &TabRecord, current: &TabRecord) -> bool {
        if is_blank_run_id(&previous.run_id) && current.run_id.starts_with("session:") {
            return false;
        }
        previous.run_id != current.run_id
    }
}
