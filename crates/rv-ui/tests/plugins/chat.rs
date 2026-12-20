//! Headless chat-pane tests. They use an in-memory app service.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{LayoutDirection, LogicalStyledExt, TestSupportExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::test::{ElementSnapshot, TestAppContextExt, TestInput, TestQueryExt, TestWindowExt};
use gpui_kit::{
    AppContext, ElementInputHandler, Entity, Focusable, InteractiveElement, ParentElement, Render,
    Role, ScrollDelta, Styled, TestAppContext, div, px, size,
};
use rv_ai::{StoredFunction, StoredMessage, StoredThinking, StoredToolCall};
use rv_app::{AppService, DesktopShellHooks, HeadlessDesktopShellHooks};
use rv_core::{
    AgentMessageRow, AgentStreamWireEvent, CanvasItem, ConversationIdParams,
    CreateConversationInput, CreateProviderInput, FieldAction, GridRect, Locale, ProviderKind,
    ReasoningEffort, RenameConversationParams, TrackEditPlan, UndoBatchParams, UpdateProviderInput,
    UpdateTagsInput,
};
use rv_db::NewTrack;
use serde_json::{Value, json};

use rv_components::ToastTone;
use rv_plugin_api::HostEvent;
use rv_plugin_chat::test_support::message_parts::{
    self, ChatMessage, MessagePart, StreamReducer, ToolStatus, format_context_budget,
    format_structured_write_summary, format_tokens_per_second, group_message_parts,
    parse_batch_write_output, resolve_tool_label, short_model_name, trace_summary,
};
use rv_plugin_chat::test_support::{
    self as chat_support, ChatTabState, ChatView, SLASH_EDITOR_ACCESSKIT, SLASH_LIST_ACCESSKIT,
    TranscriptPerfStats, clamped_effort, session_run_id,
};
use rv_ui::state::{SettingsTab, WorkbenchState};
use rv_ui::test_support::{
    Boot, BootOptions, UI_WAIT, boot_state, boot_with, create_plugin_pane, emit_host_event,
    open_pane, plugin_host, until, wait_for_element,
};

// The 6px resize handle, 6px outer inset and two 1px card borders sit outside the pane.
const DOCK_CHROME_WIDTH: f32 = 14.0;

pub(super) fn boot(
    cx: &mut TestAppContext,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<ChatView>,
    gpui_kit::Entity<WorkbenchState>,
    Arc<AppService>,
) {
    boot_layout(cx, false, false)
}

struct ChatTestHost {
    pane: Entity<ChatView>,
    dock_width: Option<gpui_kit::Pixels>,
    settings: Option<Entity<rv_ui::settings::SettingsDialogView>>,
    key_bubbles: Option<Rc<RefCell<Vec<&'static str>>>>,
}

fn chat_test_host(window: &gpui_kit::Window, cx: &gpui_kit::App) -> Entity<ChatTestHost> {
    window
        .root::<gpui_kit::base::Root>()
        .flatten()
        .and_then(|root| root.read(cx).view().clone().downcast::<ChatTestHost>().ok())
        .expect("chat test host")
}

impl Render for ChatTestHost {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let width = self.dock_width;
        div()
            .size_full()
            .flex_row_dir(cx)
            .justify_end()
            .when_some(self.key_bubbles.clone(), |host, phases| {
                host.on_key_down(move |event, _, _| {
                    if event.keystroke.key == "escape" {
                        phases.borrow_mut().push("bubble");
                    }
                })
            })
            .child(
                div()
                    .id("chat-test-dock")
                    .test_support()
                    .h_full()
                    .w_full()
                    .when_some(width, |dock, width| dock.w(width))
                    .child(self.pane.clone()),
            )
            .children(self.settings.clone())
    }
}

fn boot_layout(
    cx: &mut TestAppContext,
    docked: bool,
    settings: bool,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<ChatView>,
    Entity<WorkbenchState>,
    Arc<AppService>,
) {
    boot_with_shell(cx, docked, settings, None)
}

fn boot_with_shell(
    cx: &mut TestAppContext,
    docked: bool,
    settings: bool,
    shell: Option<Arc<dyn DesktopShellHooks>>,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<ChatView>,
    Entity<WorkbenchState>,
    Arc<AppService>,
) {
    let state = chat_state(cx, shell);
    let app = cx.read(|cx| state.read(cx).app().clone());
    let (window, pane) = mount_chat(cx, state.clone(), docked, settings);
    (window, pane, state, app)
}

fn chat_state(
    cx: &mut TestAppContext,
    shell: Option<Arc<dyn DesktopShellHooks>>,
) -> Entity<WorkbenchState> {
    let state = boot_state(cx, true, |config| {
        if let Some(shell) = shell {
            config.shell_hooks = Some(shell);
        }
    });
    cx.update(|cx| {
        assert!(state.read(cx).workspace().has_run_id("chat", "new"));
        state.update(cx, |state, cx| {
            state.activate_canvas_tab("tab-chat-new", cx)
        });
    });
    assert!(
        cx.read(|cx| cx.windows().is_empty()),
        "isolated chat fixture starts without a window"
    );
    state
}

fn mount_chat(
    cx: &mut TestAppContext,
    state: Entity<WorkbenchState>,
    docked: bool,
    settings: bool,
) -> (gpui_kit::AnyWindowHandle, Entity<ChatView>) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, host) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(1100.), px(800.))),
        move |window, cx| {
            let tab_id = state
                .read(cx)
                .active_canvas_tab_for_plugin("chat", cx)
                .expect("active chat tab")
                .id
                .clone();
            let pane = create_plugin_pane(&state, tab_id, window, cx)
                .downcast::<ChatView>()
                .expect("registered chat pane");
            let settings = settings.then(|| {
                cx.new(|cx| rv_ui::settings::SettingsDialogView::new(state.clone(), window, cx))
            });
            cx.new(|_| ChatTestHost {
                pane,
                dock_width: docked.then(|| px(380.0 - DOCK_CHROME_WIDTH)),
                settings,
                key_bubbles: None,
            })
        },
    );
    let pane = cx.read(|cx| host.read(cx).pane.clone());
    (window, pane)
}

fn tool_receipt_batch(parts: &[MessagePart], id: &str) -> Option<i64> {
    parts.iter().find_map(|part| match part {
        MessagePart::ToolCall(call) if call.id == id => {
            call.receipt.as_ref().and_then(|receipt| receipt.batch_id)
        }
        _ => None,
    })
}

fn queued_texts(pane: &gpui_kit::Entity<ChatView>, cx: &gpui_kit::App) -> Vec<String> {
    pane.read(cx)
        .test_queued()
        .iter()
        .map(|item| item.text.clone())
        .collect()
}

pub(super) fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .expect("render");
}

pub(super) fn interact(
    cx: &mut TestAppContext,
    window: gpui_kit::AnyWindowHandle,
    action: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App),
) {
    cx.update_window(window, |_, window, cx| action(window, cx))
        .expect("update chat window");
    render(cx, window);
}

pub(super) async fn until_loaded(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-provider-checking").is_none()
    })
    .await;
}

fn sample_track(path: &str, title: &str) -> NewTrack {
    NewTrack {
        path: path.to_owned(),
        track_key: format!("key-{title}"),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 128,
        mtime: 1,
        container: "flac".into(),
        codec: "flac".into(),
        duration_ms: 1_000,
        bitrate: Some(1000),
        sample_rate: Some(44_100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some(title.into()),
        artist: Some("Artist".into()),
        album: Some("Album".into()),
        album_artist: Some("Artist".into()),
        genre: None,
        year: None,
        track_no: Some(1),
        track_total: None,
        disc_no: None,
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

pub(super) fn stored(role: &str, text: &str, id: &str) -> StoredMessage {
    StoredMessage {
        role: role.to_owned(),
        content: Value::String(text.to_owned()),
        id: Some(id.to_owned()),
        name: None,
        tool_call_id: None,
        tool_calls: None,
        thinking: None,
        block_order: None,
        error: None,
        mid_conversation_change: None,
        metadata: None,
        structured_output: None,
        created_at: None,
    }
}

fn row(id: i64, message: &StoredMessage) -> AgentMessageRow {
    AgentMessageRow {
        id,
        conversation_id: 1,
        role: message.role.clone(),
        message: serde_json::to_value(message).expect("message"),
        created_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn message_parts_cover_grouping_usage_and_write_summaries() {
    let locale = rv_core::Locale::EnUs;
    assert_eq!(resolve_tool_label(locale, "update_tags"), "Edit tags");
    assert_eq!(resolve_tool_label(locale, "custom_tool"), "custom_tool");
    assert_eq!(format_context_budget(locale, 420), "~420 tok");
    assert_eq!(format_context_budget(locale, 1200), "Context · 1.2k");
    assert_eq!(
        trace_summary(locale, true, true, true, 2),
        "Step execution failed"
    );
    assert_eq!(
        trace_summary(locale, false, false, true, 2),
        "Thought · Called 2 tools"
    );

    let mut assistant = stored("assistant", "Hello **world**", "asst");
    assistant.thinking = Some(vec![StoredThinking {
        content: "planning".into(),
        signature: None,
        redacted: Some(false),
    }]);
    assistant.tool_calls = Some(vec![StoredToolCall {
        id: "call-1".into(),
        call_type: "function".into(),
        function: StoredFunction {
            name: "search_tracks".into(),
            arguments: "{\"q\":\"a\"}".into(),
        },
        metadata: None,
    }]);
    assistant.metadata = Some({
        let mut meta = serde_json::Map::new();
        meta.insert(
            "usage".into(),
            json!({"inputTokens": 3, "outputTokens": 4, "reasoningTokens": 1}),
        );
        meta
    });
    let mut tool = stored("tool", "{\"ok\":true}", "tool-1");
    tool.tool_call_id = Some("call-1".into());
    let compaction = stored(
        "user",
        "Summary of earlier conversation:\nKept the important part",
        "sum",
    );
    let user = stored("user", "Hi", "user-1");
    let (messages, usage) = message_parts::agent_message_rows_to_messages(&[
        row(1, &compaction),
        row(2, &user),
        row(3, &assistant),
        row(4, &tool),
    ]);
    assert!(matches!(messages[0], ChatMessage::CompactionDivider { .. }));
    assert!(matches!(messages[1], ChatMessage::User { .. }));
    let ChatMessage::Assistant { parts, .. } = &messages[2] else {
        panic!("assistant");
    };
    assert!(matches!(parts[0], MessagePart::Thinking { .. }));
    let MessagePart::ToolCall(call) = &parts[2] else {
        panic!("tool");
    };
    assert_eq!(call.status, ToolStatus::Complete);
    assert_eq!(usage.get("asst").unwrap().output_tokens, 4);

    assistant.content = json!("A🎵B");
    assistant.block_order = Some(vec![
        json!({"type": "text", "length": 3}),
        json!({"type": "tool-call", "id": "call-1"}),
        json!({"type": "thinking", "index": 0}),
        json!({"type": "text", "length": 1}),
    ]);
    let (ordered, _) =
        message_parts::agent_message_rows_to_messages(&[row(5, &assistant), row(6, &tool)]);
    let ChatMessage::Assistant { parts, .. } = &ordered[0] else {
        panic!("assistant")
    };
    assert!(matches!(parts.as_slice(), [
        MessagePart::Text(first), MessagePart::ToolCall(call), MessagePart::Thinking { content, .. }, MessagePart::Text(last),
    ] if first == "A🎵" && call.id == "call-1" && call.status == ToolStatus::Complete && content == "planning" && last == "B"));
    let segments = group_message_parts(parts);
    assert!(
        segments
            .iter()
            .any(|segment| matches!(segment, message_parts::MessageSegment::ActivityGroup { .. }))
    );

    let batch = parse_batch_write_output(&json!({"batchId": 7, "updatedTrackIds": [4]})).unwrap();
    assert_eq!(batch.batch_id, 7);
    let summary = format_structured_write_summary(
        locale,
        "import_paths",
        "",
        &json!({"added": 1, "updated": 0, "skipped": 2, "failed": 0, "failures": []}),
    )
    .unwrap();
    assert!(summary.summary.contains("1 added"));
    let removed =
        format_structured_write_summary(locale, "remove_from_worklist", "", &json!({"count": 1}))
            .unwrap();
    assert_eq!(removed.summary, "1 removed from worklist");
    let transcode = format_structured_write_summary(
        locale,
        "transcode_tracks",
        "{\"destDir\":\"/out\"}",
        &json!({"completed": 1, "failed": 0, "outcomes": [{"outputPath": "/out/a.flac"}]}),
    )
    .unwrap();
    assert_eq!(transcode.output_dir.as_deref(), Some("/out"));

    let mut reducer = message_parts::StreamReducer::new();
    reducer.apply_chunk(&json!({"type": "RUN_STARTED", "threadId": "1", "runId": "s"}));
    std::thread::sleep(Duration::from_millis(5));
    reducer.apply_chunk(&json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "think"}));
    reducer.apply_chunk(
        &json!({"type": "TOOL_CALL_START", "toolCallId": "t1", "toolCallName": "library_overview"}),
    );
    reducer.apply_chunk(&json!({"type": "TOOL_CALL_ARGS", "toolCallId": "t1", "delta": "{}"}));
    reducer.apply_chunk(
        &json!({"type": "TOOL_CALL_RESULT", "toolCallId": "t1", "content": "{\"tracks\":1}"}),
    );
    reducer
        .apply_chunk(&json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "m1", "delta": "Done"}));
    reducer.apply_chunk(
        &json!({"type": "TOOL_CALL_START", "toolCallId": "w1", "toolCallName": "update_tags"}),
    );
    reducer.apply_chunk(&json!({
        "type": "CUSTOM",
        "name": "edit_receipt",
        "value": {"tool": "update_tags", "batchId": 3, "trackIds": [9]}
    }));
    reducer.apply_chunk(
        &json!({"type": "TOOL_CALL_RESULT", "toolCallId": "w1", "content": {"batchId": 3}}),
    );
    reducer.apply_chunk(&json!({
        "type": "RUN_FINISHED",
        "usage": {"promptTokens": 10, "completionTokens": 2, "completionTokensDetails": {"reasoningTokens": 1}}
    }));
    reducer.apply_end(None);
    let live = reducer.live_message().unwrap();
    let ChatMessage::Assistant {
        usage,
        parts,
        streaming,
        latency_ms,
        ..
    } = live
    else {
        panic!("live");
    };
    assert!(!streaming);
    assert_eq!(usage.unwrap().input_tokens, 10);
    assert!(latency_ms.unwrap_or(0) > 0);
    assert!(
        parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text(text) if text == "Done"))
    );
    assert_eq!(tool_receipt_batch(&parts, "w1"), Some(3));

    let mut early = message_parts::StreamReducer::new();
    early.apply_chunk(&json!({"type": "RUN_STARTED", "threadId": "1", "runId": "early"}));
    early.apply_chunk(&json!({
        "type": "CUSTOM",
        "name": "edit_receipt",
        "value": {"tool": "update_tags", "batchId": 3, "trackIds": [9]}
    }));
    early.apply_chunk(
        &json!({"type": "TOOL_CALL_START", "toolCallId": "w1", "toolCallName": "update_tags"}),
    );
    early.apply_chunk(
        &json!({"type": "TOOL_CALL_START", "toolCallId": "w2", "toolCallName": "update_tags"}),
    );
    assert!(early.live_message().is_some_and(|message| matches!(message, ChatMessage::Assistant { parts, .. } if tool_receipt_batch(&parts, "w1").is_none() && tool_receipt_batch(&parts, "w2").is_none())));
    early.apply_chunk(
        &json!({"type": "TOOL_CALL_RESULT", "toolCallId": "w1", "content": {"batchId": 3}}),
    );
    early.apply_chunk(
        &json!({"type": "TOOL_CALL_RESULT", "toolCallId": "w2", "content": {"batchId": 4}}),
    );
    let early_live = early.live_message().unwrap();
    let ChatMessage::Assistant {
        parts: early_parts, ..
    } = early_live
    else {
        panic!("early receipt");
    };
    assert_eq!(tool_receipt_batch(&early_parts, "w1"), Some(3));
    assert_eq!(tool_receipt_batch(&early_parts, "w2"), None);
    assert_eq!(
        clamped_effort(
            ProviderKind::Openai,
            "gpt-4o-mini",
            Some(ReasoningEffort::High)
        ),
        None
    );
    assert!(
        clamped_effort(
            ProviderKind::Openai,
            "gpt-5.6-sol-pro",
            Some(ReasoningEffort::Minimal)
        )
        .is_some()
    );
}

#[gpui_kit::test]
async fn empty_state_switches_from_missing_provider_to_hero(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    until_loaded(cx, window).await;
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-open-provider-settings", cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert!(state.read(cx).settings_open());
        assert_eq!(
            state.read(cx).settings_tab(),
            SettingsTab::Plugin {
                plugin: "chat",
                page: "providers"
            }
        );
        state.update(cx, |state, cx| state.close_settings(cx));
    });
    app.providers_create(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "OpenAI".into(),
        api_url: None,
        models_url: None,
        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
        models: Some(
            (vec!["gpt-4o-mini".into(), "gpt-5.6-sol-pro".into()])
                .into_iter()
                .map(|m: String| crate::chat::test_model_entry(m))
                .collect(),
        ),
        options: None,
        enabled: Some(true),
        api_key: Some("test-key".into()),
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.reload_for_test(cx));
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-empty-state").is_some()
    })
    .await;
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("chat-composer-pill").is_some());
        assert_eq!(
            window.find("chat-empty-state").label(),
            Some("Music Library AI Agent")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn zero_enabled_providers_gate_an_existing_session(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Saved chat".into()),
            worklist_id: None,
        })
        .unwrap();
    app.persistence()
        .save_stored_messages(session.id, &[stored("user", "Saved prompt", "saved")])
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(session.id, cx);
            pane.reload_for_test(cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("agent-message-user-0").is_some()
    })
    .await;
    let set_enabled = |enabled| {
        app.providers_update(UpdateProviderInput {
            id: provider.id,
            name: None,
            api_url: None,
            models_url: None,
            openai_api_mode: None,
            options: None,
            enabled: Some(enabled),
        })
        .unwrap();
    };
    set_enabled(false);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-provider-missing").is_some()
    })
    .await;
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("chat-transcript").is_none());
        assert!(window.try_find("chat-composer-pill").is_none());
        assert!(window.find("chat-open-provider-settings").visible());
        assert_eq!(pane.read(cx).chat.conversation_id, Some(session.id));
    })
    .unwrap();
    set_enabled(true);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("agent-message-user-0").is_some()
            && window.try_find("chat-composer-pill").is_some()
    })
    .await;
}

#[gpui_kit::test]
async fn slash_picker_reopens_on_the_next_composer_edit(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    local_provider(&app);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-composer-pill").is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        let input = pane.read(cx).composer.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        window.input("/t", cx);
    });
    interact(cx, window, |window, cx| {
        let _ = &state;
        assert_eq!(pane.read(cx).test_draft(), "/t");
        assert_eq!(
            window.find("chat-skill-popover").role(),
            Some(Role::ListBox)
        );
        window.press("escape", cx);
    });
    interact(cx, window, |window, cx| {
        assert!(window.try_find("chat-skill-popover").is_none());
        window.input("ag", cx);
    });
    interact(cx, window, |window, cx| {
        assert_eq!(pane.read(cx).test_draft(), "/tag");
        assert!(window.find("chat-skill-popover").visible());
        assert!(
            window
                .find("chat-skill-item-builtin-tag-conventions")
                .visible()
        );
    });
}

#[gpui_kit::test]
async fn conversation_history_stays_global_across_worklist_switches(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let (first, second) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let first = state.active_worklist_id().unwrap();
            let second = state
                .create_worklist_now(Some("Jazz".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(first, cx);
            (first, second)
        })
    });
    let alpha = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Alpha".into()),
            worklist_id: Some(Some(first)),
        })
        .unwrap();
    let beta = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Beta".into()),
            worklist_id: Some(Some(second)),
        })
        .unwrap();
    let global = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Global".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-header-history").is_some()
            && window.try_find("chat-provider-checking").is_none()
    })
    .await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).conversations.len() == 3
    })
    .await;
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-header-history", cx)
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let first: ElementSnapshot = window.find_by_label("Alpha");
        assert_eq!(first.role(), Some(Role::MenuItemRadio));
        assert_eq!(first.checked(), Some(false));
        assert_eq!(first.selected(), None);
        assert!(
            window
                .try_find(format!("chat-history-item-{}", beta.id))
                .is_some()
        );
        assert!(
            window
                .try_find(format!("chat-history-item-{}", global.id))
                .is_some()
        );
        window.click(format!("chat-history-item-{}", alpha.id), cx);
    })
    .unwrap();
    cx.wait_for(window, Duration::from_secs(2), |window, _| {
        window
            .try_find("chat-header-history")
            .and_then(|item| item.label().map(|label| label.contains("Alpha")))
            .unwrap_or(false)
    })
    .await;
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_conversation_id(), Some(alpha.id));
        let titles: Vec<_> = pane
            .read(cx)
            .conversations
            .iter()
            .filter_map(|item| item.title.clone())
            .collect();
        assert!(titles.iter().any(|title| title == "Alpha"), "{titles:?}");
        assert!(titles.iter().any(|title| title == "Beta"), "{titles:?}");
        assert!(titles.iter().any(|title| title == "Global"), "{titles:?}");
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-header-history", cx);
        assert_eq!(window.find_by_label("Alpha").checked(), Some(true));
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-more-btn", cx);
        window.render_frame(cx);
        window.click("chat-menu-rename", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(window.find("chat-rename-input").focused(), Some(true));
        window.input("Abandoned", cx);
        window.click("composer-editor-slot", cx);
        assert_eq!(window.find("chat-rename-input").value(), Some("Abandoned"));
        window.click("chat-rename-input", cx);
        window.press("escape", cx);
        assert!(window.try_find("chat-rename-input").is_none());
        window.click("chat-more-btn", cx);
        window.render_frame(cx);
        window.click("chat-menu-rename", cx);
        window.render_frame(cx);
        window.input("  Renamed  ", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.wait_for(window, Duration::from_secs(2), |window, _| {
        window
            .try_find("chat-header-history")
            .and_then(|item| item.label().map(|label| label.contains("Renamed")))
            .unwrap_or(false)
    })
    .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("keep-draft".into(), cx)
        });
        state.update(cx, |state, cx| state.select_worklist(second, cx));
    });
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_conversation_id(), Some(alpha.id));
        assert_eq!(pane.read(cx).test_draft(), "keep-draft");
        assert!(!pane.read(cx).is_streaming());
    });
    cx.update_window(window, |_, window, cx| {
        window.click("chat-header-history", cx);
        assert!(
            window
                .try_find(format!("chat-history-item-{}", alpha.id))
                .is_some()
        );
        window.click(format!("chat-history-item-{}", beta.id), cx);
    })
    .unwrap();
    render(cx, window);
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(beta.id))
    })
    .await;
    // 1 Session = 1 Tab: picking Beta from Alpha opens Beta's ToolWindow without overwriting Alpha.
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_conversation_id(), Some(alpha.id));
        assert_eq!(pane.read(cx).test_draft(), "keep-draft");
    });
    cx.update_window(window, |_, window, cx| window.click("chat-new-btn", cx))
        .unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == "new")
    })
    .await;
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_conversation_id(), Some(alpha.id));
        assert_eq!(pane.read(cx).test_draft(), "keep-draft");
    });
    let _alpha_tab_id = cx.read(|cx| {
        state
            .read(cx)
            .workspace()
            .find_tab_by_run_id("chat", &session_run_id(alpha.id))
            .expect("alpha session tab")
            .id
            .clone()
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-more-btn", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-menu-delete", cx);
        window.render_frame(cx);
        assert!(window.find("chat-delete-confirmation").visible());
        window.click("chat-delete-cancel", cx);
        assert!(window.try_find("chat-delete-confirmation").is_none());
        window.click("chat-more-btn", cx);
        window.render_frame(cx);
        window.click("chat-menu-delete", cx);
        window.render_frame(cx);
        window.click("chat-delete-confirm", cx);
    })
    .unwrap();
    cx.wait_for(window, Duration::from_secs(2), |_, cx| {
        !state
            .read(cx)
            .workspace()
            .has_run_id("chat", &session_run_id(alpha.id))
            && pane.read(cx).test_conversation_id().is_none()
    })
    .await;
    assert!(
        app.agent_conversations_list(&rv_core::ConversationsListParams {
            worklist_id: Some(first),
        })
        .unwrap()
        .iter()
        .all(|conversation| conversation.id != alpha.id)
    );
    assert!(
        app.agent_conversations_list(&rv_core::ConversationsListParams {
            worklist_id: Some(second),
        })
        .unwrap()
        .iter()
        .any(|conversation| conversation.id == beta.id)
    );
}

#[gpui_kit::test]
async fn restored_chat_uses_its_persisted_scope_and_explicit_title(cx: &mut TestAppContext) {
    let state = chat_state(cx, None);
    let app = cx.read(|cx| state.read(cx).app().clone());
    let provider = local_provider(&app);
    let project = app.db().default_worklist_id();
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Catalog title".into()),
            worklist_id: Some(Some(project)),
        })
        .unwrap();
    app.persistence()
        .save_stored_messages(session.id, &[stored("user", "Restored prompt", "seed")])
        .unwrap();
    cx.update(|cx| {
        let id = state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .unwrap()
            .id
            .clone();
        let host = plugin_host(state.read(cx), Some(id.clone().into()));
        host.set_state(
            &ChatTabState {
                conversation_id: Some(session.id),
                draft: "Unsent restored draft".into(),
                provider_id: Some(provider.id),
                ..ChatTabState::default()
            },
            cx,
        );
        host.services()
            .set_tab_title(&id, Some("Saved draft title".into()), cx);
        state.update(cx, |state, cx| {
            assert!(state.rebind_tab_run_id(&id, session_run_id(session.id), cx));
            let other = state
                .create_worklist_now(Some("Other project".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(other, cx);
            state.select_tracks(vec![123], cx);
            assert_ne!(state.active_worklist_id(), Some(project));
            assert_eq!(state.selected_track_ids(), &[123]);
        });
    });
    let (window, pane) = mount_chat(cx, state.clone(), false, false);
    cx.update(|cx| {
        let initial_title = pane.update(cx, |view, cx| view.display_title(cx));
        assert_eq!(initial_title, "Saved draft title");
        let view = pane.read(cx);
        assert!(view.active_conversation().is_none());
        assert!(view.conversation.loading_latest);
        // The stored scope is read off the GPUI thread with the messages; until then prompts
        // queue behind the load, so none runs in the active (other) worklist.
        assert_ne!(view.session_worklist(), state.read(cx).active_worklist_id());
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let view = pane.read(cx);
        view.active_conversation().is_some() && !view.conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        let view = pane.read(cx);
        assert_eq!(
            view.conversation.worklist,
            Some(Some(project)),
            "the persisted scope arrives with the messages, before the history list is needed"
        );
        assert!(matches!(view.test_messages().as_slice(), [ChatMessage::User { content, .. }] if content == "Restored prompt"));
        assert_eq!(view.composer.read(cx).value().as_ref(), "Unsent restored draft");
        pane.update(cx, |view, cx| {
            assert_eq!(view.session_worklist(), Some(project));
            assert_eq!(view.selected_track_count(cx), 0);
            assert_eq!(view.display_title(cx), "Catalog title");
        });
        let tab_id = state
            .read(cx)
            .workspace()
            .find_tab_by_run_id("chat", &session_run_id(session.id))
            .expect("restored session tab")
            .id
            .clone();
        assert_eq!(
            state.read(cx).workspace().tabs[&tab_id].title.as_deref(),
            Some("Catalog title")
        );
    });
}

#[gpui_kit::test]
async fn starter_slash_and_composer_use_native_focus_and_ime(cx: &mut TestAppContext) {
    exercise_slash_composer(cx, |_, _, _| {}).await;
}

#[gpui_kit::test]
async fn slash_picker_keeps_native_accesskit_focus(cx: &mut TestAppContext) {
    SLASH_EDITOR_ACCESSKIT.replace(None);
    SLASH_LIST_ACCESSKIT.replace(None);
    exercise_slash_composer(cx, assert_slash_accesskit).await;
}

async fn exercise_slash_composer(
    cx: &mut TestAppContext,
    assert_active: impl Fn(&gpui_kit::Window, &rv_core::SkillSummary, &str),
) {
    let (window, pane, _state, app) = boot(cx);
    local_provider(&app);
    crate::chat::install_test_user_skill(
        &app,
        "custom-health-check",
        "Custom audit",
        "Custom instructions.",
    );
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx)
            .filtered_skills()
            .iter()
            .any(|skill| skill.name == "album-cleanup")
    })
    .await;
    let skills = cx.update(|cx| pane.read(cx).filtered_skills());
    assert!(skills.len() >= 3);
    let audit: Vec<_> = skills
        .iter()
        .filter(|item| item.name == "custom-health-check")
        .collect();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].source, rv_core::SkillSourceKind::User);
    interact(cx, window, |window, cx| {
        let starter = format!("chat-starter-skill-{}", chat_support::skill_key(&skills[0]));
        let hero = window.find("chat-empty-state").bounds();
        let pill = window.find(starter.clone()).bounds();
        let composer = window.find("chat-composer-pill").bounds();
        assert!(hero.contains(&pill.center()));
        assert!(composer.bottom() < pill.top());
        window.click(starter, cx);
        window.render_frame(cx);
        window.press("right", cx);
        window.render_frame(cx);

        assert!(
            pane.read(cx)
                .composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        let editor = window.within("composer-editor-slot").find("input-state");
        assert_eq!(editor.role(), Some(Role::MultilineTextInput));
        assert_eq!(editor.value(), Some(""));
        assert_eq!(editor.focused(), Some(true));
        window.input("/", cx);
    });
    interact(cx, window, |window, cx| {
        assert_eq!(pane.read(cx).test_draft(), "/");
        assert_eq!(
            window.find("chat-skill-popover").role(),
            Some(Role::ListBox)
        );
        assert!(window.find("chat-slash-cmd-compact").visible());
        let editor = window.find("chat-composer-editor");
        assert_eq!(editor.focused(), Some(true));
        assert_eq!(editor.role(), Some(Role::EditableComboBox));
        window.input(&skills[1].name, cx);
    });
    interact(cx, window, |window, cx| {
        let first = format!("chat-skill-item-{}", chat_support::skill_key(&skills[1]));
        let first_draft = format!("/{}", skills[1].name);
        assert_eq!(pane.read(cx).test_draft(), first_draft);
        assert_eq!(window.find(first).selected(), Some(true));
        assert_active(window, &skills[1], &first_draft);

        let second_draft = format!("/{}", skills[2].name);
        let composer_input = pane.read(cx).composer.clone();
        composer_input.update(cx, |input, cx| input.replace_all(second_draft, window, cx));
    });
    interact(cx, window, |window, cx| {
        let second = format!("chat-skill-item-{}", chat_support::skill_key(&skills[2]));
        let second_draft = format!("/{}", skills[2].name);
        assert_eq!(window.find(second).selected(), Some(true));
        assert!(
            pane.read(cx)
                .composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(window.find("chat-composer-editor").focused(), Some(true));
        assert_eq!(pane.read(cx).test_draft(), second_draft);
        assert_active(window, &skills[2], &second_draft);
        window.press("enter", cx);
    });
    interact(cx, window, |window, cx| {
        assert_eq!(
            pane.read(cx).test_skills(),
            [skills[0].name.as_str(), skills[2].name.as_str()]
        );
        assert!(window.try_find("chat-skill-popover").is_none());
        window.input("/", cx);
    });
    interact(cx, window, |window, cx| {
        let editor = pane.read(cx).composer.clone();
        let bounds = window.find("chat-composer-editor").bounds();
        TestInput::new(ElementInputHandler::new(bounds, editor.clone()), window).compose_text(
            None,
            "漢",
            Some(1..1),
            cx,
        );
        window.press("escape", cx);
        assert!(
            TestInput::new(ElementInputHandler::new(bounds, editor.clone()), window)
                .marked_text_range(cx)
                .is_none()
        );
        assert!(window.try_find("chat-skill-popover").is_some());
        pane.update(cx, |_, cx| {
            editor.update(cx, |input, cx| input.replace_all("/", window, cx))
        });
        window.press("escape", cx);
        assert!(window.try_find("chat-skill-popover").is_none());
        assert_eq!(pane.read(cx).test_draft(), "/");
        editor.update(cx, |input, cx| input.replace_all("", window, cx));
        window.input("First line", cx);
        window.press("shift-enter", cx);
        window.input("Second line", cx);
    });
    interact(cx, window, |window, cx| {
        assert_eq!(pane.read(cx).test_draft(), "First line\nSecond line");
        let editor = window.within("composer-editor-slot").find("input-state");
        assert_eq!(editor.role(), Some(Role::MultilineTextInput));
        assert_eq!(editor.value(), Some("First line\nSecond line"));
        let input = pane.read(cx).composer.clone();
        let bounds = editor.bounds();
        TestInput::new(ElementInputHandler::new(bounds, input.clone()), window).compose_text(
            None,
            "漢",
            Some(1..1),
            cx,
        );
        window.press("enter", cx);
        assert!(!pane.read(cx).is_streaming());
        let mut ime = TestInput::new(ElementInputHandler::new(bounds, input), window);
        assert!(ime.marked_text_range(cx).is_some());
        ime.unmark_text(cx);
    });
    interact(cx, window, |window, cx| {
        assert_eq!(pane.read(cx).test_draft(), "First line\nSecond line漢");
        window.press("enter", cx);
        assert!(
            !pane.read(cx).is_streaming(),
            "IME commit also submitted the draft"
        );
    });
    cx.background_executor
        .advance_clock(Duration::from_millis(60));
    interact(cx, window, |window, cx| window.press("enter", cx));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_conversation_id().is_some()
    })
    .await;
    let conversations = app
        .agent_conversations_list(&rv_core::ConversationsListParams { worklist_id: None })
        .expect("list fixture conversations");
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0].worklist_id, None);
    cx.update(|cx| assert!(pane.read(cx).test_draft().is_empty()));
}

fn assert_slash_accesskit(
    window: &gpui_kit::Window,
    skill: &rv_core::SkillSummary,
    expected_draft: &str,
) {
    SLASH_EDITOR_ACCESSKIT.with_borrow(|editor| {
        let node = editor.as_ref().expect("native composer AccessKit node");
        let snapshot = window.find("chat-composer-editor");
        assert_eq!(node.role(), Role::EditableComboBox);
        assert_eq!(node.author_id(), Some("chat-composer-editor"));
        assert_eq!(node.value(), Some(expected_draft));
        assert_eq!(node.is_expanded(), Some(true));
        assert_eq!(node.description(), Some(skill.name.as_str()));
        assert!(node.label().is_some_and(|label| !label.is_empty()));
        assert!(node.placeholder().is_some_and(|text| !text.is_empty()));
        assert!(node.supports_action(gpui_kit::accesskit::Action::Focus));
        assert!(node.supports_action(gpui_kit::accesskit::Action::SetValue));
        assert!(!node.is_disabled());
        assert_eq!(snapshot.role(), Some(node.role()));
        assert_eq!(snapshot.value(), node.value());
        assert_eq!(snapshot.label(), node.label());
        assert_eq!(snapshot.focused(), Some(true));
        SLASH_LIST_ACCESSKIT.with_borrow(|list| {
            let (list, names) = list.as_ref().expect("slash list AccessKit node");
            assert_eq!(list.role(), Role::ListBox);
            assert_eq!(window.find("chat-skill-popover").role(), Some(list.role()));
            let index = names
                .iter()
                .position(|name| name == &skill.name)
                .expect("skill is present in the slash picker");
            let id = list.children()[index];
            assert_ne!(id.0, 0);
            assert_eq!(node.active_descendant(), Some(id));
            let option = window.find(format!(
                "chat-skill-item-{}",
                chat_support::skill_key(skill)
            ));
            assert_eq!(option.role(), Some(Role::ListBoxOption));
            assert_eq!(option.selected(), Some(true));
            assert!(
                option
                    .label()
                    .expect("slash option label")
                    .starts_with(&skill.name)
            );
            assert_eq!(
                window
                    .find_all_by_role(Role::ListBoxOption)
                    .iter()
                    .filter(|option| option.selected() == Some(true))
                    .count(),
                1
            );
        });
    });
    if window.is_a11y_active() && std::env::var("GPUI_A11Y_ACTIVE").as_deref() == Ok("1") {
        assert_slash_accesskit_tree(window, skill, expected_draft);
    }
}

fn assert_slash_accesskit_tree(
    window: &gpui_kit::Window,
    skill: &rv_core::SkillSummary,
    expected_draft: &str,
) {
    let tree: Value = serde_json::from_str(&window.debug_a11y_tree_json().expect("AccessKit tree"))
        .expect("valid AccessKit tree JSON");
    let nodes = &tree["nodes"];
    let focus = &nodes[tree["gpui_focus"].as_str().expect("focused node ID")];
    assert!(
        focus["element_id"]
            .as_str()
            .expect("focused element ID")
            .contains("chat-composer-editor")
    );
    assert_eq!(focus["aria"]["role"], "EditableComboBox");
    assert_eq!(focus["aria"]["value"], expected_draft);
    assert_eq!(focus["aria"]["expanded"], true);
    assert!(
        focus["aria"]["on_action"]
            .as_array()
            .expect("editor action list")
            .contains(&json!("SetValue"))
    );
    let children = focus["children"]
        .as_array()
        .expect("focused editor children");
    assert!(children.iter().any(|id| {
        let node = &nodes[id.as_str().expect("child node ID")];
        node["aria"]["role"] == "TextRun" && node["aria"]["value"] == expected_draft
    }));
    let list = children
        .iter()
        .map(|id| &nodes[id.as_str().expect("child node ID")])
        .find(|node| node["aria"]["role"] == "ListBox")
        .expect("slash picker list box");
    let active = &tree["active_descendant_focus"];
    assert!(
        list["children"]
            .as_array()
            .expect("slash picker child IDs")
            .contains(active)
    );
    let active = &nodes[active.as_str().expect("active option node ID")];
    SLASH_EDITOR_ACCESSKIT.with_borrow(|editor| {
        let id = active["accesskit_id"]
            .as_str()
            .expect("active AccessKit ID")
            .parse()
            .expect("numeric AccessKit ID");
        assert_eq!(
            editor
                .as_ref()
                .expect("recorded slash editor node")
                .active_descendant(),
            Some(gpui_kit::accesskit::NodeId(id))
        );
    });
    assert_eq!(active["aria"]["role"], "ListBoxOption");
    assert_eq!(active["aria"]["selected"], true);
    assert!(
        active["aria"]["label"]
            .as_str()
            .expect("active option label")
            .starts_with(&skill.name)
    );
}

#[gpui_kit::test]
async fn transcript_renders_parts_stream_and_pagination(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Pages".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    let mut messages = Vec::new();
    for index in 0..55 {
        messages.push(stored(
            "user",
            &format!("older-{index}"),
            &format!("u-{index}"),
        ));
    }
    messages.push(stored(
        "user",
        "Summary of earlier conversation:\nfolded history",
        "sum",
    ));
    let mut assistant = stored(
        "assistant",
        "Hello **markdown**\n\n```rust\nlet x = 1;\n```",
        "asst-1",
    );
    assistant.thinking = Some(vec![StoredThinking {
        content: "looked it up".into(),
        signature: None,
        redacted: None,
    }]);
    assistant.tool_calls = Some(vec![StoredToolCall {
        id: "read-1".into(),
        call_type: "function".into(),
        function: StoredFunction {
            name: "library_overview".into(),
            arguments: "{\"limit\":1}".into(),
        },
        metadata: None,
    }]);
    messages.push(assistant);
    let mut tool = stored("tool", "{\"tracks\":2}", "tool-read");
    tool.tool_call_id = Some("read-1".into());
    messages.push(tool);
    app.persistence()
        .save_stored_messages(conversation.id, &messages)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(conversation.id, cx);
            pane.reload_for_test(cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let conv = &pane.read(cx).conversation;
        !conv.loading_latest && conv.has_older && !conv.rows.is_empty()
    })
    .await;
    cx.update(|cx| assert_eq!(pane.read(cx).conversation.rows.len(), 50));
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("chat-load-earlier").is_none());
    })
    .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.show_history_top_for_test(cx)));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-load-earlier", cx)
    })
    .unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_messages().len() > 50
    })
    .await;
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let earlier = window.find("agent-message-user-0");
        assert!(
            earlier
                .label()
                .is_some_and(|label| label.contains("older-0")),
            "earlier user row did not render"
        );
        assert!(window.try_find("agent-compaction-divider-55").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.jump_to_bottom(cx);
            pane.scroll_to_item_for_test(55, cx);
        })
    });
    render(cx, window);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("agent-compaction-divider-55").is_some());
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": conversation.id.to_string(), "runId": "live"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "step"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type":"RUN_FINISHED", "finishReason":"stop"}),
                },
                cx,
            );
            assert!(!pane.conversation.reducer.finished);
            assert!(pane.is_streaming());
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "live-tool", "toolCallName": "search_tracks"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TOOL_CALL_ARGS", "toolCallId": "live-tool", "delta": "{\"q\":\"jazz\"}"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "RUN_FINISHED", "finishReason": "tool_calls", "usage": {"promptTokens": 8, "completionTokens": 3, "completionTokensDetails": {"reasoningTokens": 1}}}),
                },
                cx,
            );
            assert!(pane.is_streaming());
            assert!(!pane.conversation.reducer.finished);
            assert_eq!(pane.conversation.reducer.outcome, None);
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type":"RUN_FINISHED", "finishReason":"stop"}),
                },
                cx,
            );
            assert!(matches!(pane.conversation.reducer.live_message(), Some(ChatMessage::Assistant { streaming: true, parts, .. })
                if parts.iter().any(|part| matches!(part, MessagePart::ToolCall(call) if call.status.is_active()))));
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TOOL_CALL_RESULT", "toolCallId": "live-tool", "content": "{\"count\":1}"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "live-text", "delta": "Found it"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "RUN_FINISHED", "finishReason": "stop", "usage": {"promptTokens": 7, "completionTokens": 2}}),
                },
                cx,
            );
            assert!(!pane.conversation.reducer.finished);
            assert_eq!(pane.conversation.reducer.outcome, None);
            pane.inject_wire(AgentStreamWireEvent::End { stream_id: "live".into(), error: None }, cx);
            assert_eq!(pane.conversation.outcome, Some(message_parts::RunOutcome::Success));
        });
    });
    cx.update(|cx| pane.update(cx, |pane, cx| pane.jump_to_bottom(cx)));
    cx.background_executor
        .advance_clock(Duration::from_millis(250));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("chat-context-usage-bar").is_none());
        let trace = window.find("thinking-trace-toggle-live-text-activity-0");
        let text = window.find("chat-markdown-live-text-text-2");
        assert!(trace.bounds().bottom() <= text.bounds().top());
        assert_eq!(trace.expanded(), Some(false));
        window.click("thinking-trace-toggle-live-text-activity-0", cx);
        assert_eq!(
            window
                .find("thinking-trace-toggle-live-text-activity-0")
                .expanded(),
            Some(true)
        );
        assert_eq!(
            window.find("tool-row-toggle-live-tool").expanded(),
            Some(false)
        );
        for expanded in [true, false, true] {
            window.click("tool-row-toggle-live-tool", cx);
            assert_eq!(
                window.find("tool-row-toggle-live-tool").expanded(),
                Some(expanded)
            );
            assert_eq!(
                window.try_find("tool-details-live-tool").is_some(),
                expanded
            );
        }
        assert!(window.find("tool-details-live-tool").visible());
        window.click("thinking-trace-toggle-live-text-activity-0", cx);
        assert_eq!(
            window
                .find("thinking-trace-toggle-live-text-activity-0")
                .expanded(),
            Some(false)
        );
        assert!(window.try_find("tool-details-live-tool").is_none());
    })
    .unwrap();
    render(cx, window);
    cx.update(|cx| {
        let messages = pane.read(cx).test_messages();
        let Some(ChatMessage::Assistant {
            id,
            usage: Some(usage),
            ..
        }) = messages.last()
        else {
            panic!("missing usage for the live reply");
        };
        assert_eq!(id, "live-text");
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.reasoning_tokens
            ),
            (15, 5, Some(1))
        );
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("chat-copy-reply-live-text").is_some());
        assert!(window.try_find("chat-retry-last").is_some());
        window.click("chat-copy-reply-live-text", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let copied = window.find("chat-copy-reply-live-text");
        let label = copied.label().unwrap_or_default();
        assert!(label.contains("Copied"), "copy reply label was {label}");
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.click("chat-retry-last", cx);
    })
    .unwrap();
    let _ = ConversationIdParams {
        conversation_id: conversation.id,
    };
}

#[gpui_kit::test]
async fn compaction_toggle_expands_and_collapses_summary(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let conversation_id = conversation(&app, provider.id, "Compaction toggle");
    let mut messages = (0..55)
        .map(|index| stored("user", &format!("older-{index}"), &format!("u-{index}")))
        .collect::<Vec<_>>();
    messages.push(stored(
        "user",
        "Summary of earlier conversation:\nfolded history",
        "sum",
    ));
    app.persistence()
        .save_stored_messages(conversation_id, &messages)
        .expect("save transcript");
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation_id, cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |window, cx| {
        window.try_find("chat-composer-pill").is_some() && pane.read(cx).test_messages().len() == 50
    })
    .await;
    cx.update(|cx| pane.update(cx, |pane, cx| pane.load_earlier(cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_messages().len() == messages.len()
    })
    .await;
    let toggle_id = cx.update(|cx| {
        let messages = pane.read(cx).test_messages();
        let ChatMessage::CompactionDivider { id, .. } = &messages[55] else {
            panic!("missing compaction divider");
        };
        format!("compaction-toggle-{id}")
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.jump_to_bottom(cx);
            pane.scroll_to_item_for_test(55, cx);
        })
    });
    render(cx, window);
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        if window.try_find("chat-jump-to-bottom").is_some() {
            window.click("chat-jump-to-bottom", cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
    for (step, expanded) in [false, true, false].into_iter().enumerate() {
        cx.update_window(window, |_, window, cx| {
            if step > 0 {
                window.click_at(toggle_id.clone(), gpui_kit::point(px(24.), px(14.)), cx);
            }
            window.render_frame(cx);
            assert!(window.find("agent-compaction-divider-55").visible());
            assert_eq!(window.find(toggle_id.clone()).expanded(), Some(expanded));
            if expanded {
                assert!(window.find("agent-compaction-summary-55").visible());
            } else {
                assert!(window.try_find("agent-compaction-summary-55").is_none());
            }
        })
        .expect("toggle compaction summary");
    }
}

#[gpui_kit::test]
async fn earlier_pages_reject_stale_responses_and_survive_stream_end(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let seed = |title: &str, count| {
        let session = app
            .agent_conversation_create(CreateConversationInput {
                provider_id: provider.id,
                model: None,
                title: Some(title.into()),
                worklist_id: None,
            })
            .unwrap();
        let messages: Vec<_> = (0..count)
            .map(|index| {
                let text = format!("{title} message {index}");
                stored("user", &text, &text)
            })
            .collect();
        app.persistence()
            .save_stored_messages(session.id, &messages)
            .unwrap();
        (session, messages)
    };
    let (alpha, mut messages) = seed("Alpha", 105);
    let (beta, _) = seed("Beta", 55);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(alpha.id, cx);
            pane.reload_for_test(cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let conv = &pane.read(cx).conversation;
        !conv.loading_latest && conv.has_older && !conv.rows.is_empty()
    })
    .await;
    let alpha_cursor = cx.update(|cx| pane.read(cx).conversation.rows[0].id);
    let alpha_chunk = |value| AgentStreamWireEvent::Chunk {
        stream_id: "alpha-wire".into(),
        chunk: value,
    };
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.conversation.optimistic_user = Some("New turn row 0".into());
            let before = pane.conversation.persisted_context_tokens;
            for value in [
                json!({"type":"RUN_STARTED","threadId":alpha.id.to_string()}),
                json!({"type":"TOOL_CALL_START","toolCallId":"wire-search","toolCallName":"search_tracks"}),
                json!({"type":"TOOL_CALL_ARGS","toolCallId":"wire-search","delta":"{}"}),
                json!({"type":"TEXT_MESSAGE_CONTENT","messageId":"wire-answer","delta":"Latest "}),
                json!({"type":"TOOL_CALL_RESULT","toolCallId":"wire-search","content":"found"}),
            ] {
                pane.inject_broadcast_for_test(alpha_chunk(value), cx);
            }
            assert_eq!(pane.context_tokens(), before + rv_ai::estimate_text_tokens_cjk("New turn row 0")
                + rv_ai::estimate_text_tokens_cjk("Latest "));
            pane.inject_broadcast_for_test(alpha_chunk(json!({
                "type":"CUSTOM","name":"context_compacted","value":{"tokensBefore":4096,"tokensAfter":127}
            })), cx);
            assert_eq!(pane.context_tokens(), 127);
            pane.toggle_trace("wire-answer", "activity-0", cx);
            pane.toggle_tool_row("wire-search", cx);
            pane.submit_text("Queued Alpha".into(), false, cx);
            pane.set_draft_for_test("Unsent Alpha".into(), cx);
            pane.load_earlier(cx);
            pane.reload_messages(false, cx);
            assert!(pane.conversation.loading_older && pane.conversation.loading_latest);
            // Selecting Beta from Alpha opens a separate Beta tab while keeping Alpha's queue/stream.
            pane.select_conversation(beta.id, cx);
            assert_eq!(pane.chat.conversation_id, Some(alpha.id));
            assert_eq!(
                pane.test_queued()
                    .iter()
                    .map(|item| item.text.as_str())
                    .collect::<Vec<_>>(),
                ["Queued Alpha"]
            );
            pane.inject_broadcast_for_test(alpha_chunk(json!({
                "type":"TEXT_MESSAGE_CONTENT","messageId":"wire-answer","delta":"persisted reply"
            })), cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let view = pane.read(cx);
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(beta.id))
            && !view.conversation.loading_older
            && !view.conversation.loading_latest
            && view.conversation.rows.len() == 100
    })
    .await;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let alpha_tab_id = state
                .workspace()
                .find_tab_by_run_id("chat", &session_run_id(alpha.id))
                .expect("alpha session tab")
                .id
                .clone();
            state.focus_existing_tab(alpha_tab_id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .is_some_and(|tab| tab.run_id == session_run_id(alpha.id))
    })
    .await;
    let cursor = cx.update(|cx| {
        let view = pane.read(cx);
        assert!(view.is_streaming());
        assert_eq!(assistant_plain(&pane, cx), "Latest persisted reply");
        assert_eq!(queued_texts(&pane, cx), ["Queued Alpha"]);
        assert!(view.conversation.trace_open["wire-answer"].contains("activity-0"));
        assert!(view.conversation.tool_open.contains("wire-search"));
        assert!(view.conversation.has_older);
        assert_eq!(
            view.context_tokens(),
            127 + rv_ai::estimate_text_tokens_cjk("persisted reply")
        );
        view.conversation.rows[0].id
    });
    assert!(cursor < alpha_cursor);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(beta.id, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(beta.id))
    })
    .await;

    messages.extend((0..51).map(|index| {
        let text = format!("New turn row {index}");
        stored("user", &text, &text)
    }));
    let mut replay = stored("assistant", "Latest persisted reply", "latest-reply");
    replay.tool_calls = Some(vec![StoredToolCall {
        id: "persisted-search".into(),
        call_type: "function".into(),
        function: StoredFunction {
            name: "search_tracks".into(),
            arguments: "{}".into(),
        },
        metadata: None,
    }]);
    replay.block_order = Some(vec![
        json!({"type":"tool-call","id":"persisted-search"}),
        json!({"type":"text","length":22}),
    ]);
    let mut result = stored("tool", "found", "tool-result");
    result.tool_call_id = Some("persisted-search".into());
    messages.extend([replay, result]);
    app.persistence()
        .save_stored_messages(alpha.id, &messages)
        .unwrap();
    let final_context = 127 + rv_ai::estimate_text_tokens_cjk("persisted reply");
    let (release, gate) = tokio::sync::oneshot::channel();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.start_gate = Some(gate);
            pane.inject_broadcast_for_test(alpha_chunk(json!({
                "type":"RUN_FINISHED","finishReason":"stop","usage":{"promptTokens":4,"completionTokens":6}
            })), cx);
            pane.inject_broadcast_for_test(AgentStreamWireEvent::End {
                stream_id: "alpha-wire".into(), error: None,
            }, cx);
            assert_eq!(pane.conversation.outcome, Some(message_parts::RunOutcome::Success));
            assert!(pane.conversation.loading_latest && !pane.conversation.queued.is_empty());
            assert!(pane.local_runs.is_empty());
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let view = pane.read(cx);
        !view.conversation.loading_latest && view.local_runs.contains_key(&Some(alpha.id))
    })
    .await;
    let last_row = cx.update(|cx| {
        let view = &pane.read(cx).conversation;
        assert_eq!(view.outcome, None);
        assert_eq!(view.persisted_context_tokens, final_context);
        assert_eq!(
            pane.read(cx).context_tokens(),
            final_context + rv_ai::estimate_text_tokens_cjk("Queued Alpha")
        );
        assert_eq!(view.rows[0].id, cursor);
        assert_eq!(view.rows.len(), 153);
        assert_eq!(view.message_total, 158);
        assert!(view.rows.windows(2).all(|rows| rows[0].id < rows[1].id));
        assert!(view.has_older);
        assert!(view.trace_open["latest-reply"].contains("activity-0"));
        assert!(view.tool_open.contains("persisted-search"));
        assert!(!view.tool_open.contains("wire-search"));
        assert!(matches!(view.persisted.last(), Some(ChatMessage::Assistant { latency_ms: Some(_), tps: Some(tps), .. }) if *tps > 0.));
        assert_eq!(
            pane.read(cx).conversation.optimistic_after_row,
            view.rows.last().unwrap().id
        );
        assert!(view.queued.is_empty());
        assert_eq!(pane.read(cx).test_draft(), "Unsent Alpha");
        view.rows.last().unwrap().id
    });
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let alpha_tab_id = state
                .workspace()
                .find_tab_by_run_id("chat", &session_run_id(alpha.id))
                .expect("alpha session tab")
                .id
                .clone();
            state.focus_existing_tab(alpha_tab_id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .is_some_and(|tab| tab.run_id == session_run_id(alpha.id))
    })
    .await;
    let (reopened_window, reopened) = mount_chat(cx, state.clone(), false, false);
    cx.wait_for(reopened_window, UI_WAIT, |_, cx| {
        !reopened.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        assert_eq!(reopened.read(cx).chat.conversation_id, Some(alpha.id));
        assert_eq!(reopened.read(cx).context_tokens(), final_context);
        pane.update(cx, |pane, cx| {
            assert_eq!(pane.conversation.optimistic_after_row, last_row);
            pane.stop_run(cx);
        });
    });
    release.send(()).unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| !pane.read(cx).is_streaming())
        .await;
}

#[gpui_kit::test]
async fn last_thinking_trace_stays_active_and_open_through_message_ids(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Trace".into()),
            worklist_id: None,
        })
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(session.id, cx);
            pane.reload_for_test(cx);
        })
    });
    until_loaded(cx, window).await;
    let chunk = |pane: &mut ChatView, chunk, cx: &mut gpui_kit::Context<ChatView>| {
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "trace".into(),
                chunk,
            },
            cx,
        );
    };
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            chunk(
                pane,
                json!({"type": "RUN_STARTED", "threadId": session.id.to_string()}),
                cx,
            );
            chunk(
                pane,
                json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "First thought"}),
                cx,
            );
        })
    });
    interact(cx, window, |window, cx| {
        assert!(
            window
                .find("thinking-trace-active-live-assistant-activity-0")
                .visible()
        );
        window.click("thinking-trace-toggle-live-assistant-activity-0", cx);
    });
    cx.update(|cx| pane.update(cx, |pane, cx| {
        chunk(pane, json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "First text"}), cx);
        chunk(pane, json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "Second thought"}), cx);
        chunk(pane, json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "Trailing text"}), cx);
        chunk(pane, json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "stream-reply", "delta": " continues"}), cx);
    }));
    interact(cx, window, |window, _| {
        assert_eq!(
            window
                .find("thinking-trace-toggle-stream-reply-activity-0")
                .expanded(),
            Some(true)
        );
        assert!(
            window
                .try_find("thinking-trace-active-stream-reply-activity-0")
                .is_none()
        );
        assert!(
            window
                .find("thinking-trace-active-stream-reply-activity-1")
                .visible()
        );
        assert!(window.find("chat-markdown-stream-reply-text-3").visible());
    });

    let mut reply = stored(
        "assistant",
        "First textTrailing text continues",
        "stored-reply",
    );
    reply.thinking = Some(
        ["First thought", "Second thought"]
            .map(|content| StoredThinking {
                content: content.into(),
                signature: None,
                redacted: None,
            })
            .to_vec(),
    );
    reply.block_order = Some(vec![
        json!({"type": "thinking", "index": 0}),
        json!({"type": "text", "length": 10}),
        json!({"type": "thinking", "index": 1}),
        json!({"type": "text", "length": 23}),
    ]);
    app.persistence()
        .save_stored_messages(session.id, &[reply])
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "trace".into(),
                    error: None,
                },
                cx,
            );
        })
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window
            .try_find("thinking-trace-toggle-stored-reply-activity-0")
            .is_some()
    })
    .await;
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            window
                .find("thinking-trace-toggle-stored-reply-activity-0")
                .expanded(),
            Some(true)
        );
        assert!(
            window
                .try_find("thinking-trace-active-stored-reply-activity-1")
                .is_none()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn write_receipt_multi_track_same_field_has_unique_element_ids(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("song.flac");
    let second_audio = dir.path().join("second.flac");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../taglib/tests/data/sinewave.flac");
    std::fs::copy(&source, &audio).unwrap();
    std::fs::copy(&source, &second_audio).unwrap();
    let report = app
        .repo()
        .upsert_tracks(&[
            sample_track(audio.to_str().unwrap(), "Before"),
            sample_track(second_audio.to_str().unwrap(), "Second"),
        ])
        .unwrap();
    let track_id = report.track_ids_by_key["key-Before"];
    let second_id = report.track_ids_by_key["key-Second"];
    app.repo()
        .add_tracks_to_worklist(worklist, &[track_id, second_id])
        .unwrap();
    let mut fields = BTreeMap::new();
    fields.insert(
        "title".into(),
        FieldAction::Set {
            values: vec!["After".into()],
        },
    );
    let handle = cx.update(|cx| state.read(cx).tokio_handle().clone());
    let edited = handle
        .block_on(
            app.update_tags(UpdateTagsInput {
                source: Some(rv_core::EditSource::Agent),
                summary: "retitle".into(),
                edits: [track_id, second_id]
                    .into_iter()
                    .map(|track_id| TrackEditPlan {
                        track_id,
                        fields: fields.clone(),
                        cover: None,
                    })
                    .collect(),
            }),
        )
        .unwrap();
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Edits".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| state.reload_library(cx));
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-composer-pill").is_some()
    })
    .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": conversation.id.to_string(), "runId": "edit"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "call-tags", "toolCallName": "update_tags"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "another-call", "toolCallName": "update_tags"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "CUSTOM", "name": "write_receipt", "value": {
                        "tool": "update_tags", "tool_call_id": "call-tags",
                        "batchId": edited.batch_id, "trackIds": [track_id, second_id]
                    }}),
                },
                cx,
            );
            let ChatMessage::Assistant { parts, .. } = pane.conversation.reducer.live_message().unwrap() else {
                panic!("expected live reply");
            };
            assert_eq!(tool_receipt_batch(&parts, "call-tags"), Some(edited.batch_id));
            assert_eq!(tool_receipt_batch(&parts, "another-call"), None);
        });
    });
    render(cx, window);
    interact(cx, window, |window, _| {
        assert!(window.try_find("write-undo-call-tags").is_none());
        assert!(window.try_find("write-undo-another-call").is_none());
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "TOOL_CALL_RESULT", "toolCallId": "call-tags", "content": json!({"batchId": edited.batch_id, "updatedTrackIds": [track_id, second_id]}).to_string()}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type": "CUSTOM", "name": "edit_receipt", "value": {"tool": "update_tags", "batchId": edited.batch_id, "trackIds": [track_id, second_id]}}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "edit".into(),
                    chunk: json!({"type":"TEXT_MESSAGE_CONTENT","messageId":"live-edits","delta":"Tags updated"}),
                }, cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let streaming_status = window.find("chat-streaming-status");
        assert!(streaming_status.visible());
        assert_eq!(streaming_status.role(), Some(Role::Status));
        assert!(window.find("write-badge-call-tags").visible());
        assert!(window.find("write-undo-call-tags").visible());
        assert_eq!(
            window.find("write-diff-toggle-call-tags").label(),
            Some("Diff")
        );
        assert!(window.try_find("write-undo-another-call").is_none());
        assert_eq!(
            window.find("write-diff-toggle-call-tags").expanded(),
            Some(false)
        );
        window.click("write-diff-toggle-call-tags", cx);
    })
    .unwrap();
    let diff = app
        .batch_diff(&UndoBatchParams {
            batch_id: edited.batch_id,
        })
        .unwrap();
    let key = diff.items[0].diffs[0].key.clone();
    let title_before = diff
        .items
        .iter()
        .find(|item| item.track_id == track_id)
        .unwrap()
        .diffs
        .iter()
        .find(|field| field.key == key)
        .unwrap()
        .before
        .first()
        .cloned();
    cx.wait_for(window, UI_WAIT, move |window, _| {
        window
            .try_find(format!("write-track-call-tags-{track_id}"))
            .is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        assert_eq!(
            window.find("write-diff-toggle-call-tags").expanded(),
            Some(true)
        );
        for id in [track_id, second_id] {
            assert!(
                window
                    .find(format!("write-field-call-tags-{id}-{key}"))
                    .visible()
            );
        }

        for expanded in [false, true] {
            assert_eq!(
                window.find("write-diff-toggle-call-tags").label(),
                Some("Diff")
            );
            window.click("write-diff-toggle-call-tags", cx);
            assert_eq!(
                window.find("write-diff-toggle-call-tags").expanded(),
                Some(expanded)
            );
        }
    });
    for (locale, expected) in [
        (rv_core::Locale::ZhHans, "差异"),
        (rv_core::Locale::Ja, "差分"),
        (rv_core::Locale::EnUs, "Diff"),
    ] {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            assert_eq!(
                window.find("write-diff-toggle-call-tags").label(),
                Some(expected),
                "write-diff-toggle label must be localized for {locale:?}"
            );
        })
        .unwrap();
    }
    let mut replay = stored("assistant", "Tags updated", "replayed-edits");
    replay.tool_calls = Some(
        ["replayed-tags", "replayed-pending"]
            .into_iter()
            .map(|id| StoredToolCall {
                id: id.into(),
                call_type: "function".into(),
                function: StoredFunction {
                    name: "update_tags".into(),
                    arguments: String::new(),
                },
                metadata: None,
            })
            .collect(),
    );
    let mut result = stored(
        "tool",
        &json!({"batchId": edited.batch_id, "updatedTrackIds": [track_id, second_id]}).to_string(),
        "stored-tool-result",
    );
    result.tool_call_id = Some("replayed-tags".into());
    app.persistence()
        .save_stored_messages(
            conversation.id,
            &[
                stored("user", "Edit the tracks", "edit-prompt"),
                replay,
                result,
            ],
        )
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "edit".into(),
                    error: Some(rv_core::RpcErrorPayload::new(
                        rv_core::RpcErrorCode::Cancelled,
                        "cancelled",
                        None,
                    )),
                },
                cx,
            )
        });
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window
            .try_find(format!("write-track-replayed-tags-{track_id}"))
            .is_some()
    })
    .await;
    cx.update_window(window, |_, window, cx| {
        assert!(window.try_find("write-diff-toggle-call-tags").is_none());
        for id in [track_id, second_id] {
            let field = window
                .within(format!("write-track-replayed-tags-{id}"))
                .find(format!("write-field-replayed-tags-{id}-{key}"));
            let field_label = field.label().unwrap();
            assert!(field_label.ends_with(" → After"), "{field_label}");
        }
        window.click(format!("write-locate-replayed-tags-{track_id}"), cx);
    })
    .unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state.read(cx).active_track_id() == Some(track_id)
    })
    .await;
    cx.update(|cx| {
        assert_eq!(state.read(cx).selected_track_ids(), &[track_id]);
        assert_eq!(state.read(cx).active_track_id(), Some(track_id));
    });
    let edited_title = app
        .get_tracks(&rv_core::TrackIdsParams {
            ids: vec![track_id],
        })
        .unwrap()[0]
        .row
        .title
        .clone();
    assert_eq!(edited_title.as_deref(), Some("After"));
    assert_eq!(
        app.repo()
            .remove_tracks_from_worklist(worklist, &[second_id])
            .unwrap(),
        1
    );
    cx.update_window(window, |_, window, cx| {
        window.click(format!("write-locate-replayed-tags-{second_id}"), cx)
    })
    .unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let workbench = state.read(cx);
        workbench.toasts().iter().any(|toast| {
            toast.tone == ToastTone::Warn
                && toast.message == workbench.t("agent.write.locateMissing")
        })
    })
    .await;
    cx.update(|cx| assert_eq!(state.read(cx).active_track_id(), Some(track_id)));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("write-undo-replayed-tags", cx)
    })
    .unwrap();
    cx.wait_for(window, UI_WAIT, |window, _| {
        window
            .find("write-undo-replayed-tags")
            .label()
            .unwrap()
            .contains("undone")
    })
    .await;
    let restored = app
        .get_tracks(&rv_core::TrackIdsParams {
            ids: vec![track_id],
        })
        .unwrap();
    assert_eq!(restored[0].row.title, title_before);
}

#[::core::prelude::v1::test]
fn stream_snapshots_and_terminal_outcomes_reconcile_without_exposing_ciphertext() {
    use message_parts::RunOutcome;

    let mut reducer = StreamReducer::new();
    for chunk in [
        json!({"type":"MESSAGES_SNAPSHOT", "messages":[
            {"id":"old-user","role":"user","content":"Earlier question"},
            {"id":"old-answer","role":"assistant","content":"Earlier answer"},
            {"id":"system","role":"system","content":"Follow system rules"},
            {"id":"developer","role":"developer","content":"Follow developer rules"},
            {"id":"user","role":"user","content":"Latest question"},
            {"id":"thought","role":"reasoning","content":"private","encryptedValue":"opaque"},
            {"id":"activity","role":"activity","activityType":"search","content":{"items":[]}},
            {"id":"assistant","role":"assistant","content":"Recovered"}
        ]}),
        json!({"type":"STATE_SNAPSHOT","snapshot":{"list":[1,2],"a/b":{"~key":"v"}}}),
        json!({"type":"STATE_DELTA","delta":[
            {"op":"test","path":"/list/0","value":1},
            {"op":"copy","from":"/a~1b/~0key","path":"/label"},
            {"op":"move","from":"/list/0","path":"/list/-"},
            {"op":"replace","path":"/list/0","value":3},
            {"op":"remove","path":"/a~1b"}
        ]}),
        json!({"type":"STATE_DELTA","delta":[
            {"op":"add","path":"/list/-","value":4},
            {"op":"remove","path":"/missing"}
        ]}),
        json!({"type":"ACTIVITY_SNAPSHOT","messageId":"activity","activityType":"search","content":{"items":[]},"replace":true}),
        json!({"type":"ACTIVITY_DELTA","messageId":"activity","activityType":"search","patch":[{"op":"add","path":"/items/-","value":"match"}]}),
        json!({"type":"RUN_STARTED","runId":"same"}),
        json!({"type":"TEXT_MESSAGE_CONTENT","messageId":"assistant","delta":" next"}),
        json!({"type":"REASONING_ENCRYPTED_VALUE","subtype":"message","entityId":"new-reason","encryptedValue":"opaque"}),
        json!({"type":"RUN_STARTED","runId":"same"}),
    ] {
        assert!(reducer.apply_chunk(&chunk));
    }
    assert_eq!(reducer.state, json!({"list":[3,1],"label":"v"}));
    assert!(matches!(reducer.snapshot_prefix.as_slice(), [
            ChatMessage::User { content: old, .. },
            ChatMessage::Assistant { parts: answer, .. },
            ChatMessage::User { content: latest, .. },
        ] if old == "Earlier question" && message_parts::plain_assistant_text(answer) == "Earlier answer" && latest == "Latest question"));
    let mut partial = reducer.snapshot_prefix[1].clone();
    let ChatMessage::Assistant {
        parts,
        usage,
        latency_ms,
        tps,
        ..
    } = &mut partial
    else {
        panic!("assistant")
    };
    *parts = vec![MessagePart::Text("Earlier".into())];
    let expected_usage = rv_core::ChatTurnUsage {
        input_tokens: 13,
        output_tokens: 7,
        reasoning_tokens: None,
    };
    *usage = Some(expected_usage);
    *latency_ms = Some(120);
    *tps = Some(10.);
    let mut paged = vec![partial];
    chat_support::append_snapshot(&mut paged, &reducer.snapshot_prefix);
    let mut expected = reducer.snapshot_prefix.clone();
    let ChatMessage::Assistant {
        usage,
        latency_ms,
        tps,
        ..
    } = &mut expected[1]
    else {
        panic!("assistant")
    };
    *usage = Some(expected_usage);
    *latency_ms = Some(120);
    *tps = Some(10.);
    assert_eq!(paged, expected);
    let ChatMessage::Assistant { id, parts, .. } = reducer.live_message().unwrap() else {
        panic!("assistant snapshot")
    };
    assert_eq!(id, "assistant");
    assert!(parts.iter().any(|part| matches!(part, MessagePart::Activity { content, .. } if content == &json!({"items":["match"]}))));
    assert_eq!(
        parts
            .iter()
            .filter(|part| matches!(part, MessagePart::Thinking { redacted: true, .. }))
            .count(),
        2
    );
    assert!(!format!("{parts:?}").contains("opaque"));
    assert_eq!(
        message_parts::plain_assistant_text(&parts),
        "Recovered next"
    );
    assert_eq!(
        parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        ["Recovered next"]
    );

    for (finish, end, expected) in [
        (
            json!({"outcome":{"type":"interrupt","interrupts":[]}}),
            None,
            RunOutcome::Failed,
        ),
        (json!({"finishReason":"length"}), None, RunOutcome::Failed),
        (
            json!({"finishReason":"tool_calls"}),
            None,
            RunOutcome::Failed,
        ),
        (
            json!({"outcome":{"type":"success","pendingToolCallIds":["unseen"]}}),
            None,
            RunOutcome::Failed,
        ),
        (
            json!({"finishReason":"stop"}),
            Some(rv_core::RpcErrorCode::NetworkError),
            RunOutcome::Failed,
        ),
        (
            json!({"finishReason":"stop"}),
            Some(rv_core::RpcErrorCode::Cancelled),
            RunOutcome::Cancelled,
        ),
    ] {
        let mut run = StreamReducer::new();
        let mut chunk = finish;
        chunk["type"] = json!("RUN_FINISHED");
        run.apply_chunk(&chunk);
        run.apply_end(
            end.map(|code| rv_core::RpcErrorPayload::new(code, "subscription cancelled", None))
                .as_ref(),
        );
        assert!(run.finished);
        assert_eq!(run.outcome, Some(expected));
    }

    let mut run = StreamReducer::new();
    run.apply_chunk(&json!({
        "type":"RUN_FINISHED", "finishReason":"stop",
        "outcome":{"type":"success", "pendingToolCallIds":["future"]},
    }));
    run.apply_chunk(&json!({
        "type":"TOOL_CALL_START", "toolCallId":"future", "toolCallName":"library_overview",
    }));
    assert!(!run.finished);
    run.apply_chunk(&json!({
        "type":"TOOL_CALL_RESULT", "toolCallId":"future", "content":"done",
    }));
    run.apply_end(None);
    assert_eq!(run.outcome, Some(RunOutcome::Success));
}

#[::core::prelude::v1::test]
fn cancelled_write_receipts_survive_missing_tool_results_without_guessing() {
    for tool_count in [1, 2] {
        let mut reducer = StreamReducer::new();
        for index in 0..tool_count {
            reducer.apply_chunk(&json!({
                "type":"TOOL_CALL_START", "toolCallId":format!("write-{index}"), "toolCallName":"update_tags",
            }));
        }
        reducer.apply_chunk(&json!({"type":"CUSTOM", "name":"edit_receipt", "value":{
            "tool":"update_tags", "batchId":42, "trackIds":[7],
        }}));
        let ChatMessage::Assistant { parts, .. } = reducer.live_message().unwrap() else {
            panic!("missing live tool call");
        };
        assert_eq!(tool_receipt_batch(&parts, "write-0"), None);
        reducer.apply_end(Some(&rv_core::RpcErrorPayload::new(
            rv_core::RpcErrorCode::Cancelled,
            "cancelled",
            None,
        )));
        let ChatMessage::Assistant { parts, .. } = reducer.live_message().unwrap() else {
            panic!("missing completed receipt");
        };
        let writes: Vec<_> = parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::ToolCall(call) => message_parts::result_batch(call)
                    .map(|batch| (call.id.as_str(), batch.batch_id)),
                _ => None,
            })
            .collect();
        assert_eq!(
            writes,
            [(
                if tool_count == 1 {
                    "write-0"
                } else {
                    "receipt-batch-42"
                },
                42
            )]
        );
    }
}

#[::core::prelude::v1::test]
fn cancelled_tool_replay_discards_only_unpersisted_streaming_calls() {
    let mut reducer = StreamReducer::new();
    for chunk in [
        json!({"type":"TEXT_MESSAGE_START","messageId":"live-tool-turn"}),
        json!({"type":"TOOL_CALL_START","toolCallId":"done","toolCallName":"search_tracks"}),
        json!({"type":"TOOL_CALL_END","toolCallId":"done"}),
        json!({"type":"TOOL_CALL_RESULT","toolCallId":"done","content":"found"}),
        json!({"type":"TOOL_CALL_START","toolCallId":"partial","toolCallName":"search_tracks"}),
        json!({"type":"TOOL_CALL_ARGS","toolCallId":"partial","delta":"{"}),
    ] {
        reducer.apply_chunk(&chunk);
    }
    reducer.apply_end(Some(&rv_core::RpcErrorPayload::new(
        rv_core::RpcErrorCode::Cancelled,
        "cancelled",
        None,
    )));
    let mut assistant = stored("assistant", "", "saved-tool-turn");
    assistant.tool_calls = Some(vec![StoredToolCall {
        id: "done".into(),
        call_type: "function".into(),
        function: StoredFunction {
            name: "search_tracks".into(),
            arguments: "{}".into(),
        },
        metadata: None,
    }]);
    let mut result = stored("tool", "found", "tool-result");
    result.tool_call_id = Some("done".into());
    let rows = [
        stored("user", "Run both tools", "prompt"),
        assistant,
        result,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, message)| AgentMessageRow {
        id: index as i64 + 1,
        conversation_id: 1,
        role: message.role.clone(),
        message: json!(message),
        created_at: String::new(),
    })
    .collect();
    let mut view = chat_support::ConversationView::default();
    view.rows = rows;
    view.folded_live = reducer.live_message();
    view.outcome = Some(message_parts::RunOutcome::Cancelled);
    view.refresh_persisted_messages();
    assert!(view.folded_live.is_none());
    assert_eq!(view.persisted.len(), 2);
    let calls = chat_support::tool_calls(&view.persisted[1]);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "done");
}

#[gpui_kit::test]
async fn late_background_history_and_reasoning_only_replay_are_deduplicated(
    cx: &mut TestAppContext,
) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Late history");
    let wire = |chunk| AgentStreamWireEvent::Chunk {
        stream_id: "background".into(),
        chunk,
    };
    let mut checkpoint = stored("assistant", "", "msg-background-0");
    checkpoint.tool_calls = Some(vec![StoredToolCall {
        id: "read-persisted".into(),
        call_type: "function".into(),
        function: StoredFunction {
            name: "library_overview".into(),
            arguments: String::new(),
        },
        metadata: None,
    }]);
    let mut result = stored("tool", "found", "result");
    result.tool_call_id = Some("read-persisted".into());
    let mut history = vec![
        stored("user", "Earlier prompt", "old-user"),
        stored("assistant", "Earlier reply", "old-reply"),
        stored("user", "Current prompt", "current-user"),
        checkpoint,
        result,
    ];
    app.persistence()
        .save_stored_messages(id, &history)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(id, cx);
            pane.inject_broadcast_for_test(
                wire(json!({"type":"RUN_STARTED", "threadId":id.to_string()})),
                cx,
            );
            pane.inject_broadcast_for_test(wire(json!({
            "type":"TOOL_CALL_START", "toolCallId":"read-live", "toolCallName":"library_overview",
        })), cx);
            pane.inject_broadcast_for_test(
                wire(json!({
                    "type":"TOOL_CALL_RESULT", "toolCallId":"read-live", "content":"found",
                })),
                cx,
            );
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        let view = pane.read(cx);
        assert!(view.is_streaming());
        assert_eq!(view.conversation.optimistic_after_row, 0);
        assert!(
            view.test_messages()
                .iter()
                .any(|message| message.id() == "old-reply")
        );
        assert_eq!(
            view.test_messages()
                .iter()
                .flat_map(chat_support::tool_calls)
                .count(),
            1
        );
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_broadcast_for_test(
                AgentStreamWireEvent::End {
                    stream_id: "background".into(),
                    error: None,
                },
                cx,
            );
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| pane.update(cx, |pane, cx| {
        for chunk in [
            json!({"type":"RUN_STARTED","threadId":id.to_string()}),
            json!({"type":"REASONING_MESSAGE_CONTENT", "messageId":"wire-reason", "delta":"Thinking"}),
        ] {
            pane.inject_broadcast_for_test(AgentStreamWireEvent::Chunk {stream_id:"reasoning".into(), chunk}, cx);
        }
    }));
    let mut reasoning = stored("assistant", "", "stored-reason");
    reasoning.thinking = Some(vec![StoredThinking {
        content: "Thinking".into(),
        signature: None,
        redacted: None,
    }]);
    history.extend([stored("user", "Thinking prompt", "reason-user"), reasoning]);
    app.persistence()
        .save_stored_messages(id, &history)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_broadcast_for_test(
                AgentStreamWireEvent::End {
                    stream_id: "reasoning".into(),
                    error: Some(rv_core::RpcErrorPayload::new(
                        rv_core::RpcErrorCode::Cancelled,
                        "cancelled",
                        None,
                    )),
                },
                cx,
            );
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        let view = pane.read(cx);
        assert!(view.conversation.folded_live.is_none());
        assert_eq!(view.test_messages().last().unwrap().id(), "stored-reason");
        assert_eq!(
            view.test_messages()
                .iter()
                .filter(|message| matches!(message, ChatMessage::Assistant { .. }))
                .count(),
            3
        );
    });
}

#[::core::prelude::v1::test]
fn tool_metadata_errors_and_unfinished_calls_have_terminal_status() {
    let mut reducer = StreamReducer::new();
    reducer.apply_chunk(&json!({"type":"RUN_STARTED","threadId":"1"}));
    reducer.apply_chunk(
        &json!({"type":"TOOL_CALL_START","toolCallId":"failed-cover","toolCallName":"set_cover"}),
    );
    reducer.apply_chunk(&json!({"type":"TOOL_CALL_RESULT","toolCallId":"failed-cover","error":"Cover rejected","content":{"batchId": 64}}));
    for id in ["metadata", "flag", "error-text", "unfinished"] {
        reducer.apply_chunk(
            &json!({"type":"TOOL_CALL_START","toolCallId":id,"toolCallName":"library_overview"}),
        );
    }
    reducer.apply_chunk(&json!({
        "type":"TOOL_CALL_RESULT", "toolCallId":"metadata",
        "content": {"error":"db busy"}, "metadata":{"tanstack":{"state":"output-error"}}
    }));
    reducer.apply_chunk(
        &json!({"type":"TOOL_CALL_RESULT","toolCallId":"flag","content":"rejected","isError":true}),
    );
    reducer.apply_chunk(&json!({"type":"TOOL_CALL_RESULT","toolCallId":"error-text","errorText":"tool unavailable"}));
    reducer.apply_end(Some(&rv_core::RpcErrorPayload::new(
        rv_core::RpcErrorCode::Cancelled,
        "Stopped",
        None,
    )));
    let ChatMessage::Assistant {
        parts, streaming, ..
    } = reducer.live_message().unwrap()
    else {
        panic!("expected live reply");
    };
    assert!(!streaming);
    assert!(
        matches!(&parts[0], MessagePart::ToolCall(call) if call.name == "set_cover"
        && call.status == ToolStatus::Error && message_parts::result_batch(call).is_none())
    );

    let statuses = parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::ToolCall(call) if call.name != "set_cover" => Some((
                call.id.as_str(),
                call.status,
                message_parts::extract_tool_error_text(call),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            ("metadata", ToolStatus::Error, Some("db busy".into())),
            ("flag", ToolStatus::Error, Some("rejected".into())),
            (
                "error-text",
                ToolStatus::Error,
                Some("tool unavailable".into())
            ),
            ("unfinished", ToolStatus::Stopped, None),
        ]
    );
}

#[gpui_kit::test]
async fn queue_skills_and_model_effort(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(
                (vec!["gpt-4o-mini".into(), "gpt-5.6-sol-pro".into()])
                    .into_iter()
                    .map(|m: String| crate::chat::test_model_entry(m))
                    .collect(),
            ),
            options: None,
            enabled: Some(true),
            api_key: Some("test-key".into()),
        })
        .unwrap();
    crate::chat::install_test_user_skill(&app, "tagging", "Edit album tags", "Tag carefully.");
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-4o-mini".into()),
            title: Some("Queue".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    cx.update(|cx| {
        state.update(cx, |state, cx| state.select_tracks(vec![1], cx));
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "run".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": conversation.id.to_string(), "runId": "run"}),
                },
                cx,
            );
            pane.set_draft_for_test("follow up".into(), cx);
        });
    });
    render(cx, window);
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-stop-btn").is_some() && window.try_find("chat-send-btn").is_none()
    })
    .await;
    render(cx, window);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.submit_composer(cx));
    });
    cx.update(|cx| {
        assert_eq!(queued_texts(&pane, cx), vec!["follow up".to_owned()]);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let id = 1_u64;
        window.click(format!("chat-queue-edit-{id}"), cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_draft(), "follow up");
        pane.update(cx, |pane, cx| pane.set_draft_for_test("second".into(), cx));
    });
    render(cx, window);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.submit_composer(cx));
        assert_eq!(queued_texts(&pane, cx), vec!["second".to_owned()]);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-queue-cancel-2", cx)
    })
    .unwrap();
    cx.update(|cx| assert!(pane.read(cx).test_queued().is_empty()));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.set_draft_for_test("later".into(), cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("chat-send-btn").is_none());
        assert!(window.try_find("chat-stop-btn").is_some());
    })
    .unwrap();
    let (release, gate) = tokio::sync::oneshot::channel();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.submit_composer(cx));
        assert_eq!(queued_texts(&pane, cx), vec!["later".to_owned()]);
        pane.update(cx, |pane, cx| {
            pane.start_gate = Some(gate);
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "run".into(),
                    chunk: json!({"type": "RUN_FINISHED", "usage": {"promptTokens": 1, "completionTokens": 1}}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End { stream_id: "run".into(), error: None },
                cx,
            );
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_queued().is_empty() && pane.read(cx).is_streaming()
    })
    .await;
    render(cx, window);
    interact(cx, window, |window, cx| window.click("chat-stop-btn", cx));
    release.send(()).unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| !pane.read(cx).is_streaming())
        .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.set_draft_for_test("/tag".into(), cx));
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-skill-item-user-tagging").is_some()
    })
    .await;
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-skill-item-user-tagging", cx)
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_skills(), &["tagging".to_owned()]);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-skill-remove-tagging", cx)
    })
    .unwrap();
    cx.update(|cx| assert!(pane.read(cx).test_skills().is_empty()));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-plus-trigger", cx)
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window
                .find("Name(\"chat-plus-trigger\"):dropdown-surface")
                .role(),
            Some(Role::Menu)
        );
        let tracks = window.find("chat-plus-tracks");
        assert_eq!(tracks.checked(), Some(false));
        assert_eq!(tracks.selected(), None);
        window.click("chat-plus-tracks", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("chat-tracks-chip").is_some());
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-plus-trigger", cx)
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            window
                .try_find("Name(\"chat-plus-trigger\"):dropdown-popover")
                .is_some()
        );
        let tracks = window.find("chat-plus-tracks");
        assert_eq!(tracks.checked(), Some(true));
        assert_eq!(tracks.selected(), None);
        for id in ["chat-plus-playing", "chat-plus-worklist", "chat-plus-file"] {
            assert!(window.find(id).visible(), "missing {id}");
        }
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window
                .try_find("Name(\"chat-plus-trigger\"):dropdown-popover")
                .is_none()
        );
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.click("chat-model-effort-trigger", cx)
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(
            window
                .find("Name(\"chat-model-effort-trigger\"):dropdown-surface")
                .role(),
            Some(Role::Menu)
        );
        let provider_row = window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .find_by_label("OpenAI");
        let provider_row_id = provider_row.path().last().unwrap().clone();
        window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .click(provider_row_id, cx);
        window.render_frame(cx);
        let active = window.find(format!("chat-model-item-{}-gpt-4o-mini", provider.id));
        assert_eq!(active.checked(), Some(true));
        let reasoning_row = window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .find_by_label("gpt-5.6-sol-pro");
        let reasoning_id = reasoning_row.path().last().unwrap().clone();
        window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .click(reasoning_id, cx);
    })
    .unwrap();
    cx.update(|cx| {
        // Opening Level-2/3 submenus does not switch model or effort prematurely.
        assert_eq!(pane.read(cx).test_model(), None);
        assert_eq!(pane.read(cx).test_effort(), None);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(window.find("submenu").visible());
        assert!(
            window
                .find(format!(
                    "chat-model-effort-header-{}-gpt-5.6-sol-pro",
                    provider.id
                ))
                .visible()
        );
        window.click(
            format!(
                "chat-model-effort-item-{}-gpt-5.6-sol-pro-high",
                provider.id
            ),
            cx,
        );
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_model(), Some("gpt-5.6-sol-pro"));
        assert_eq!(pane.read(cx).test_effort(), Some(ReasoningEffort::High));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            window
                .try_find("Name(\"chat-model-effort-trigger\"):dropdown-popover")
                .is_none()
        );
        window.click("chat-model-effort-trigger", cx);
        window.render_frame(cx);
        let provider_row = window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .find_by_label("OpenAI");
        let provider_row_id = provider_row.path().last().unwrap().clone();
        window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .click(provider_row_id, cx);
        window.render_frame(cx);
        let reasoning_row = window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .find_by_label("gpt-5.6-sol-pro");
        let reasoning_id = reasoning_row.path().last().unwrap().clone();
        window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .click(reasoning_id, cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!(
                    "chat-model-effort-item-{}-gpt-5.6-sol-pro-high",
                    provider.id
                ))
                .checked(),
            Some(true)
        );
        assert_eq!(
            window
                .find(format!(
                    "chat-model-effort-item-{}-gpt-5.6-sol-pro-low",
                    provider.id
                ))
                .checked(),
            Some(false)
        );
        assert_eq!(
            window
                .find(format!("chat-model-item-{}-gpt-4o-mini", provider.id))
                .checked(),
            Some(false)
        );
        window.click(format!("chat-model-item-{}-gpt-4o-mini", provider.id), cx);
    })
    .unwrap();
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_model(), Some("gpt-4o-mini"));
        assert_eq!(pane.read(cx).test_effort(), None);
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert!(
            window
                .try_find("Name(\"chat-model-effort-trigger\"):dropdown-popover")
                .is_none()
        );
        window.click("chat-model-effort-trigger", cx);
        window.render_frame(cx);
        let provider_row = window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .find_by_label("OpenAI");
        let provider_row_id = provider_row.path().last().unwrap().clone();
        window
            .within("Name(\"chat-model-effort-trigger\"):dropdown-popover")
            .click(provider_row_id, cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!("chat-model-item-{}-gpt-4o-mini", provider.id))
                .checked(),
            Some(true)
        );
        let settings = window.find("chat-model-open-settings");
        assert!(settings.visible());
        window.click("chat-model-open-settings", cx)
    })
    .unwrap();
    cx.update(|cx| {
        assert!(state.read(cx).settings_open());
        assert_eq!(
            state.read(cx).settings_tab(),
            SettingsTab::Plugin {
                plugin: "chat",
                page: "providers"
            }
        );
    });
}

fn dock_chat(
    state: &WorkbenchState,
    cx: &gpui_kit::App,
) -> (String, Option<i64>, Option<String>, Option<ReasoningEffort>) {
    let tab = state
        .active_canvas_tab_for_plugin("chat", cx)
        .expect("chat tab");
    let chat = ChatTabState::from_record(tab).expect("chat state");
    (
        tab.title.clone().unwrap_or_default(),
        chat.provider_id,
        chat.model,
        chat.reasoning_effort,
    )
}

#[gpui_kit::test]
async fn model_fallback_stays_live_until_a_choice_is_saved(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let create_provider = |kind, name: &str, model: &str, _is_default| {
        app.providers_create(CreateProviderInput {
            kind,
            name: name.into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry(model.into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local-test".into()),
        })
        .unwrap()
    };
    let first = create_provider(ProviderKind::Openai, "First", "gpt-4o-mini", true);
    let second = create_provider(
        ProviderKind::Anthropic,
        "Second",
        "claude-sonnet-4-6",
        false,
    );
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    let has_model = |window: &gpui_kit::Window, expected: &str| {
        window
            .try_find("chat-model-effort-trigger")
            .is_some_and(|trigger| trigger.label() == Some(expected))
    };
    cx.wait_for(window, UI_WAIT, |window, _| {
        has_model(window, "Model: gpt-4o-mini")
    })
    .await;
    app.providers_update(UpdateProviderInput {
        id: first.id,
        name: None,
        api_url: None,
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: Some(false),
    })
    .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window
            .try_find("chat-model-effort-trigger")
            .and_then(|trigger| trigger.label().map(str::to_owned))
            .is_some_and(|label| label.contains("claude-sonnet-4-6"))
    })
    .await;
    cx.update(|cx| {
        let (_, provider, model, effort) = dock_chat(state.read(cx), cx);
        assert_eq!((provider, model, effort), (None, None, None));
    });

    let hidden = "claude-sonnet-4-5";
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.chat.provider_id = Some(second.id);
            pane.chat.model = Some(hidden.into());
            pane.chat.reasoning_effort = Some(ReasoningEffort::Max);
            pane.write_chat(cx);
            pane.reload_catalog(cx);
        })
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        assert!(
            window
                .find("chat-model-effort-trigger")
                .label()
                .is_some_and(|label| label.contains(hidden))
        );
        window.click("chat-model-effort-trigger", cx);
        window.render_frame(cx);
        let popover = "Name(\"chat-model-effort-trigger\"):dropdown-popover";
        assert!(window.find(popover).visible());
        let second_row = window.within(popover).find_by_label("Second");
        let second_row_id = second_row.path().last().unwrap().clone();
        window.within(popover).click(second_row_id, cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(format!("chat-model-item-{}-{hidden}", second.id))
                .is_none()
        );
        assert!(window.within(popover).try_find_by_label(hidden).is_none());
    });
    cx.update(|cx| {
        let (_, provider, model, effort) = dock_chat(state.read(cx), cx);
        assert_eq!(provider, Some(second.id));
        assert_eq!(model.as_deref(), Some(hidden));
        assert_eq!(effort, Some(ReasoningEffort::Max));
    });

    app.providers_update(UpdateProviderInput {
        id: first.id,
        name: None,
        api_url: None,
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: Some(true),
    })
    .unwrap();
    app.providers_update(UpdateProviderInput {
        id: second.id,
        name: None,
        api_url: None,
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: Some(false),
    })
    .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        has_model(window, "Model: gpt-4o-mini")
    })
    .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.submit_text("Use enabled fallback".into(), false, cx)
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).chat.conversation_id.is_some()
    })
    .await;
    let id = cx.update(|cx| pane.read(cx).chat.conversation_id.unwrap());
    let conversation = app.persistence().get_conversation(id).unwrap();
    assert_eq!(conversation.provider_id, first.id);
    assert_eq!(conversation.model, "gpt-4o-mini");
}

struct SummaryServer {
    url: String,
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SummaryServer {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve_summary() -> SummaryServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking fixture listener");
    let (stop, shutdown) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let body = r#"{"id":"c1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"short summary"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
        while shutdown.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty) {
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if shutdown.recv_timeout(Duration::from_millis(10))
                        != Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                    continue;
                }
                Err(_) => break,
            };
            stream
                .set_nonblocking(false)
                .expect("blocking fixture stream");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("fixture read timeout");
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("fixture write timeout");
            let mut buf = Vec::new();
            let mut tmp = [0_u8; 4096];
            let header_end = loop {
                let n = std::io::Read::read(&mut stream, &mut tmp).unwrap_or(0);
                if n == 0 {
                    break 0;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            if header_end == 0 {
                continue;
            }
            let head = String::from_utf8_lossy(&buf[..header_end]);
            let length = head.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|value| value.trim().parse::<usize>().ok())
            });
            if let Some(length) = length {
                while buf.len() < header_end + length {
                    let n = std::io::Read::read(&mut stream, &mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    SummaryServer {
        url: format!("http://127.0.0.1:{port}/v1"),
        stop,
        worker: Some(worker),
    }
}

fn assert_popover_clamped(window: &mut gpui_kit::Window, id: &'static str, cx: &mut gpui_kit::App) {
    let viewport = window.viewport_size();
    let bounds = window.find(id).bounds();
    assert!(
        bounds.left() >= px(-0.5),
        "{id} starts outside viewport at {:?}",
        bounds
    );
    assert!(
        bounds.right() <= viewport.width + px(0.5),
        "{id} ends outside viewport {:?} at {:?}",
        viewport,
        bounds
    );
    assert!(
        bounds.top() >= px(-0.5) && bounds.bottom() <= viewport.height + px(0.5),
        "{id} vertically outside viewport {:?} at {:?}",
        viewport,
        bounds
    );
    assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
}

#[gpui_kit::test]
async fn foreign_stream_cannot_close_or_hijack_the_active_run(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Live".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    until_loaded(cx, window).await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "mine".into(),
                    chunk: json!({
                        "type": "RUN_STARTED",
                        "threadId": conversation.id.to_string(),
                        "runId": "mine"
                    }),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "foreign-end".into(),
                    error: None,
                },
                cx,
            );
            assert!(pane.conversation.streaming);
            assert_eq!(pane.conversation.active_stream_id.as_deref(), Some("mine"));
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "foreign".into(),
                    chunk: json!({
                        "type": "RUN_STARTED",
                        "threadId": "999999",
                        "runId": "foreign"
                    }),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "foreign".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "hijacked"}),
                },
                cx,
            );
            assert_eq!(pane.conversation.active_stream_id.as_deref(), Some("mine"));
            assert!(pane.conversation.streaming);
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "mine".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "keep", "delta": "kept"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "mine".into(),
                    chunk: json!({
                        "type": "TOOL_CALL_START",
                        "toolCallId": "bad-import",
                        "toolCallName": "import_paths"
                    }),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "mine".into(),
                    chunk: json!({
                        "type": "TOOL_CALL_RESULT",
                        "toolCallId": "bad-import",
                        "content": "not json",
                        "error": "failed"
                    }),
                },
                cx,
            );
        });
    });
    let kept = cx.update(|cx| {
        pane.read(cx)
            .test_messages()
            .iter()
            .any(|message| match message {
                ChatMessage::Assistant { parts, .. } => parts.iter().any(|part| match part {
                    MessagePart::Text(content) => content.contains("kept"),
                    _ => false,
                }),
                _ => false,
            })
    });
    assert!(kept);
    let hijacked = cx.update(|cx| {
        pane.read(cx)
            .test_messages()
            .iter()
            .any(|message| format!("{message:?}").contains("hijacked"))
    });
    assert!(!hijacked);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("write-details-bad-import").is_some());
    })
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let added = dir.path().join("fresh.flac");
    let report = app
        .repo()
        .upsert_tracks(&[sample_track(added.to_str().unwrap(), "FreshTitle")])
        .unwrap();
    let track_id = report.track_ids_by_key["key-FreshTitle"];
    app.repo()
        .add_tracks_to_worklist(worklist, &[track_id])
        .unwrap();
    cx.update(|cx| {
        assert!(
            !state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.title.as_deref() == Some("FreshTitle"))
        );
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "mine".into(),
                    chunk: json!({"type": "RUN_FINISHED"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "mine".into(),
                    error: None,
                },
                cx,
            );
            assert!(!pane.conversation.streaming);
        });
    });
    until(cx, |cx| {
        cx.read(|cx| {
            state
                .read(cx)
                .tracks_page()
                .rows
                .iter()
                .any(|row| row.title.as_deref() == Some("FreshTitle"))
        })
    });
}

#[gpui_kit::test]
async fn switching_conversations_syncs_model_and_server_title(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot_with(cx, BootOptions::default());
    let app = cx.read(|cx| state.read(cx).app().clone());
    let local = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let remote = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(
                (vec!["gpt-4o-mini".into()])
                    .into_iter()
                    .map(|m: String| crate::chat::test_model_entry(m))
                    .collect(),
            ),
            options: None,
            enabled: Some(true),
            api_key: Some("test-key".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let alpha = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: local.id,
            model: Some("llama3.2".into()),
            title: Some("Alpha".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    let beta = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: remote.id,
            model: Some("gpt-5.6-sol-pro".into()),
            title: None,
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let mut ws = state.workspace().clone();
            ws.items
                .retain(|item| item.id() != "preset-classic-library");
            ws.tabs.remove("tab-library-main");
            for item in &mut ws.items {
                if let CanvasItem::Group {
                    id,
                    active_tab_id,
                    rect,
                    ..
                } = item
                    && id == "preset-classic-right"
                {
                    *active_tab_id = "tab-chat-new".to_owned();
                    *rect = GridRect::new(28, 0, 20, 28);
                }
            }
            state.apply_synced_workspace(ws, "test", cx);
            state.set_editing_layout(false, cx);
        });
    });
    render(cx, window);
    let alpha_tab_id = cx.read(|cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("initial chat tab")
            .id
            .clone()
    });
    let alpha_pane = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&alpha_tab_id)
            .expect("mounted chat pane")
            .downcast::<ChatView>()
            .expect("chat view")
    });
    cx.update(|cx| alpha_pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        alpha_pane
            .read(cx)
            .conversations
            .iter()
            .any(|conversation| conversation.id == beta.id)
    })
    .await;

    cx.update(|cx| {
        alpha_pane.update(cx, |pane, cx| pane.select_conversation(alpha.id, cx));
        let (title, provider_id, model, effort) = dock_chat(state.read(cx), cx);
        assert_eq!(title, "Alpha");
        assert_eq!(provider_id, Some(local.id));
        assert_eq!(model.as_deref(), Some("llama3.2"));
        assert_eq!(effort, None);
        alpha_pane.update(cx, |pane, cx| pane.select_conversation(beta.id, cx));
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(beta.id))
    })
    .await;
    render(cx, window);
    let beta_tab_id = cx.read(|cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(beta.id))
            .expect("beta tool window tab")
            .tab
            .id
            .clone()
    });
    let (beta_win, beta_pane) = open_pane::<ChatView>(cx, &state, &beta_tab_id);
    cx.wait_for(beta_win, UI_WAIT, |_, cx| {
        let pane = beta_pane.read(cx);
        pane.catalog_loaded
            && pane
                .conversations
                .iter()
                .any(|conversation| conversation.id == beta.id)
    })
    .await;
    cx.update(|cx| {
        let pane_view = beta_pane.read(cx);
        let provider = pane_view.effective_provider().unwrap();
        assert_eq!(provider.id, remote.id);
        assert_eq!(pane_view.effective_model(provider), "gpt-5.6-sol-pro");
        assert_eq!(pane_view.test_effort(), None);
        assert_eq!(alpha_pane.read(cx).test_conversation_id(), Some(alpha.id));
        beta_pane.update(cx, |pane, cx| pane.new_chat(cx));
    });
    cx.wait_for(beta_win, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == "new")
    })
    .await;
    let new_tab_id = cx.read(|cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.entry_id == "chat" && tw.tab.run_id == "new")
            .expect("new chat tool window tab")
            .tab
            .id
            .clone()
    });
    let (_new_win, new_pane) = open_pane::<ChatView>(cx, &state, &new_tab_id);
    cx.update(|cx| {
        assert_eq!(
            state
                .read(cx)
                .tool_windows()
                .values()
                .find(|tw| tw.tab.id == new_tab_id)
                .and_then(|tw| tw.tab.title.clone()),
            None
        );
        new_pane.update(cx, |pane, cx| {
            assert_eq!(pane.chat.conversation_id, None);
            assert_eq!(pane.display_title(cx), pane.t(cx, "agent.tab.defaultTitle"));
        });
        assert_eq!(beta_pane.read(cx).test_conversation_id(), Some(beta.id));
    });
    app.agent_conversation_rename(&RenameConversationParams {
        conversation_id: beta.id,
        title: "Server title".into(),
    })
    .unwrap();
    cx.update(|cx| {
        alpha_pane.update(cx, |pane, cx| pane.select_conversation(beta.id, cx));
        beta_pane.update(cx, |pane, cx| pane.reload_for_test(cx));
    });
    cx.wait_for(beta_win, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .find(|tw| tw.tab.id == beta_tab_id)
            .and_then(|tw| tw.tab.title.as_deref())
            == Some("Server title")
    })
    .await;
    cx.update(|cx| {
        beta_pane.update(cx, |pane, cx| {
            assert_eq!(pane.tab_title, "Server title");
            assert_eq!(pane.display_title(cx), "Server title");
        });
    });
}

#[gpui_kit::test]
async fn compaction_toast_reports_removed_messages(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let server = serve_summary();
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Proxy".into(),
            api_url: Some(server.url.clone()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("summarizer".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("summarizer".into()),
            title: Some("Compact".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    let blob = "album metadata ".repeat(80);
    let messages = (0..8)
        .map(|index| {
            stored(
                if index % 2 == 0 { "user" } else { "assistant" },
                &format!("turn {index} {blob}"),
                &format!("m-{index}"),
            )
        })
        .collect::<Vec<_>>();
    app.persistence()
        .save_stored_messages(conversation.id, &messages)
        .unwrap();
    let before = messages.len() as i64;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    until_loaded(cx, window).await;
    cx.update(|cx| pane.update(cx, |pane, cx| pane.compact_active(cx)));
    cx.wait_for(window, Duration::from_secs(8), |_, cx| {
        state
            .read(cx)
            .toasts()
            .iter()
            .any(|toast| toast.message.contains("summarized"))
    })
    .await;
    let after = app
        .persistence()
        .load_stored_messages(conversation.id)
        .unwrap()
        .len() as i64;
    let count = before.saturating_sub(after);
    cx.update(|cx| {
        let message = state
            .read(cx)
            .toasts()
            .iter()
            .find(|toast| toast.message.contains("summarized"))
            .map(|toast| toast.message.clone())
            .unwrap();
        assert!(
            message.contains(&count.to_string()),
            "toast {message} did not include removed count {count} ({before}->{after})"
        );
        assert!(count > 0, "compaction removed nothing");
    });
}

#[gpui_kit::test]
async fn chat_message_list_shows_scroll_to_bottom_button_when_scrolled_up(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Local".into(),
            api_url: Some("http://127.0.0.1:9".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("local".into()),
        })
        .unwrap();
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Scroll".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    let mut messages = Vec::new();
    for index in 0..30 {
        messages.push(stored(
            "user",
            &format!("line {index}"),
            &format!("u-{index}"),
        ));
    }
    let mut assistant = stored("assistant", "older reply", "old-asst");
    assistant.thinking = Some(vec![StoredThinking {
        content: "already thought".into(),
        signature: None,
        redacted: None,
    }]);
    messages.push(assistant);
    app.persistence()
        .save_stored_messages(conversation.id, &messages)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_messages().len() > 20
    })
    .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "next".into(),
                    chunk: json!({
                        "type": "RUN_STARTED",
                        "threadId": conversation.id.to_string(),
                        "runId": "next"
                    }),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "next".into(),
                    chunk: json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "new step"}),
                },
                cx,
            );
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1100.), px(420.)));
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(window, |_, window, _| {
        let older = window.find("thinking-trace-toggle-old-asst-activity-0");
        let label = older.label().unwrap_or_default();
        assert!(
            !label.contains("Thinking"),
            "older trace stayed active: {label}"
        );
    })
    .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.show_history_top_for_test(cx)));
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        window.scroll(
            "chat-transcript",
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-24.))),
            cx,
        );
    })
    .unwrap();
    render(cx, window);
    cx.update(|cx| {
        let view = pane.read(cx);
        let top = view.scroller_logical_top(cx).unwrap();
        assert!(top.item_ix < 10, "expected scroll near top, got {top:?}");
        assert!(view.scroller_is_scrolled_up(cx));
        assert!(!view.scroller_is_following_tail(cx));
    });
    cx.update_window(window, |_, window, cx| {
        let before = window.find("agent-message-user-2").bounds().origin.y;
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "next".into(),
                    chunk: json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "\nMore analysis"}),
                },
                cx,
            );
            pane.toggle_trace("live-assistant", "activity-0", cx);
        });
        window.render_frame(cx);
        assert_eq!(
            window.find("agent-message-user-2").bounds().origin.y,
            before
        );
        window.click("chat-jump-to-bottom", cx);
        assert!(window.try_find("chat-jump-to-bottom").is_none());
        assert_eq!(window.find("chat-transcript").focused(), Some(true));
    })
    .unwrap();
    render(cx, window);
    interact(cx, window, |window, cx| {
        let view = pane.read(cx);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        assert!(window.try_find("chat-jump-to-bottom").is_none());
        window.press("pageup", cx);
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        assert!(pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(window.find("chat-jump-to-bottom").visible());
        window.click("chat-jump-to-bottom", cx);
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        window.scroll(
            "chat-transcript",
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(40.))),
            cx,
        );
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        assert!(pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(window.find("chat-jump-to-bottom").visible());
        window.click("chat-jump-to-bottom", cx);
    });
    cx.update(|cx| pane.update(cx, |pane, cx| {
        pane.inject_wire(AgentStreamWireEvent::Chunk {
            stream_id: "next".into(),
            chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "New transcript content during jump"}),
        }, cx);
    }));
    render(cx, window);
    interact(cx, window, |window, cx| {
        assert!(pane.read(cx).scroller_is_following_tail(cx));
        assert!(!pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(window.try_find("chat-jump-to-bottom").is_none());
        window.resize(size(px(900.), px(340.)));
    });
    render(cx, window);
    let bottom = cx.update(|cx| {
        let view = pane.read(cx);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        view.scroller_logical_top(cx).unwrap()
    });
    for _ in 0..5 {
        interact(cx, window, |window, cx| {
            window.scroll(
                "chat-transcript",
                ScrollDelta::Pixels(gpui_kit::point(px(0.), px(24.))),
                cx,
            );
        });
    }
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        let top = view.scroller_logical_top(cx).unwrap();
        assert!(view.scroller_is_scrolled_up(cx));
        assert!(!view.scroller_is_following_tail(cx));
        assert_ne!(top, bottom);
        assert!(window.find("chat-jump-to-bottom").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn chat_escape_consumes_inner_controls_before_bubbling_to_the_shell(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot_layout(cx, true, false);
    let phases = Rc::new(RefCell::new(Vec::new()));
    let block_capture = Rc::new(Cell::new(false));
    let _capture = cx.update(|cx| {
        let phases = phases.clone();
        let block_capture = block_capture.clone();
        cx.intercept_keystrokes(move |event, target, cx| {
            if target.window_handle() == window && event.keystroke.key == "escape" {
                phases.borrow_mut().push("capture");
                if block_capture.get() {
                    cx.stop_propagation();
                }
            }
        })
    });
    let press_escape =
        |window: &mut gpui_kit::Window, cx: &mut gpui_kit::App, expected: &[&str]| {
            phases.borrow_mut().clear();
            window.press("escape", cx);
            assert_eq!(phases.borrow().as_slice(), expected);
        };
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Overlay chat");
    interact(cx, window, |window, cx| {
        let host = chat_test_host(window, cx);
        host.update(cx, |host, cx| {
            host.key_bubbles = Some(phases.clone());
            host.dock_width = Some(px(340.0 - DOCK_CHROME_WIDTH));
            cx.notify();
        });
        window.resize(size(px(850.), px(700.)));
        window.bounds_changed(cx);
        state.update(cx, |state, _| {
            state.note_viewport(850., 700.);
        });
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(id, cx);
        });
    });
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).active_conversation().is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        let dock = window.find("chat-test-dock").bounds();
        assert_eq!(dock.size.width, px(340.0 - DOCK_CHROME_WIDTH));
        assert_eq!(dock.right(), px(850.));
        for (trigger, menu) in [
            ("chat-header-history", "chat-history-menu"),
            (
                "chat-model-effort-trigger",
                "Name(\"chat-model-effort-trigger\"):dropdown-popover",
            ),
            (
                "chat-plus-trigger",
                "Name(\"chat-plus-trigger\"):dropdown-popover",
            ),
            ("chat-more-btn", "Name(\"chat-more-btn\"):dropdown-popover"),
        ] {
            window.click(trigger, cx);
            window.render_frame(cx);
            assert!(window.find(menu).visible());
            if trigger == "chat-header-history" {
                pane.read(cx).transcript_focus.clone().focus(window, cx);
            }
            block_capture.set(true);
            press_escape(window, cx, &["capture"]);
            assert!(window.find(menu).visible());
            block_capture.set(false);
            press_escape(window, cx, &["capture"]);
            window.render_frame(cx);
            assert!(window.try_find(menu).is_none());
            assert!(window.find("chat-test-dock").visible());
        }

        let editor = pane.read(cx).composer.clone();
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("/".into(), cx);
            editor.update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
        assert!(window.find("chat-skill-popover").visible());
        let bounds = window
            .within("composer-editor-slot")
            .find("chat-composer-editor")
            .bounds();
        TestInput::new(ElementInputHandler::new(bounds, editor.clone()), window).compose_text(
            None,
            "漢",
            Some(1..1),
            cx,
        );
        press_escape(window, cx, &["capture"]);
        assert!(
            TestInput::new(ElementInputHandler::new(bounds, editor), window)
                .marked_text_range(cx)
                .is_none()
        );
        assert!(window.try_find("chat-skill-popover").is_some());
        assert!(window.find("chat-test-dock").visible());
        press_escape(window, cx, &["capture"]);
        assert!(window.try_find("chat-skill-popover").is_none());
        assert!(window.find("chat-test-dock").visible());

        pane.update(cx, |pane, cx| pane.begin_rename(cx));
        window.render_frame(cx);
        assert!(
            pane.read(cx)
                .rename
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        press_escape(window, cx, &["capture"]);
        assert!(window.try_find("chat-rename-input").is_none());
        assert!(window.find("chat-test-dock").visible());

        pane.update(cx, |pane, cx| pane.begin_rename(cx));
        window.render_frame(cx);
        pane.read(cx).chat_focus.clone().focus(window, cx);
        press_escape(window, cx, &["capture"]);
        assert!(window.try_find("chat-rename-input").is_none());
        assert!(window.find("chat-test-dock").visible());
        pane.read(cx).transcript_focus.clone().focus(window, cx);
        press_escape(window, cx, &["capture", "bubble"]);
    });
}

#[gpui_kit::test]
async fn narrow_rtl_popovers_stay_inside_the_dock(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot_layout(cx, true, false);
    app.providers_create(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "OpenAI".into(),
        api_url: None,
        models_url: None,
        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
        models: Some(
            (vec!["gpt-4o-mini".into()])
                .into_iter()
                .map(|m: String| crate::chat::test_model_entry(m))
                .collect(),
        ),
        options: None,
        enabled: Some(true),
        api_key: Some("test-key".into()),
    })
    .unwrap();
    crate::chat::install_test_user_skill(&app, "tagging", "Edit album tags", "Tag carefully.");
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    for (viewport, dock) in [(800.0_f32, 220.0_f32), (1200.0_f32, 380.0_f32)] {
        cx.update_window(window, |_, window, cx| {
            window.resize(size(px(viewport), px(700.)));
            window.bounds_changed(cx);
            state.update(cx, |state, cx| {
                state.set_locale(Locale::Ar, cx);
                state.note_viewport(viewport as f64, 700.0);
            });
            let host = chat_test_host(window, cx);
            host.update(cx, |host, cx| {
                host.dock_width = Some(px(dock - DOCK_CHROME_WIDTH));
                cx.notify();
            });
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let pane_w = window.find("chat-test-dock").bounds().size.width;
            assert_eq!(pane_w, px(dock - DOCK_CHROME_WIDTH));
            assert_eq!(LayoutDirection::global(cx), LayoutDirection::Rtl);
            window.click("chat-header-history", cx);
            window.render_frame(cx);
            assert_popover_clamped(window, "chat-history-menu", cx);
            window.press("escape", cx);
            window.render_frame(cx);

            window.click("chat-plus-trigger", cx);
            window.render_frame(cx);
            assert_popover_clamped(window, "Name(\"chat-plus-trigger\"):dropdown-popover", cx);
            window.press("escape", cx);
            window.render_frame(cx);

            pane.update(cx, |pane, cx| pane.set_draft_for_test("/".into(), cx));
            window.render_frame(cx);
            assert_popover_clamped(window, "chat-skill-popover", cx);
            pane.update(cx, |pane, cx| {
                pane.dismiss_skill_picker(cx);
                pane.set_draft_for_test(String::new(), cx);
            });
            window.render_frame(cx);

            window.click("chat-model-effort-trigger", cx);
            window.render_frame(cx);
            assert_popover_clamped(
                window,
                "Name(\"chat-model-effort-trigger\"):dropdown-popover",
                cx,
            );
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn short_chat_popovers_keep_focus_and_scroll_to_the_last_action(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot_layout(cx, true, false);
    let models = (0..20)
        .map(|index| format!("model-{index:02}"))
        .collect::<Vec<_>>();
    let mut provider = None;
    for p_idx in 0..15 {
        let created = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: format!("Models {p_idx:02}"),
                api_url: Some("https://example.test/v1".into()),
                models_url: None,
                openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                models: Some(
                    models
                        .iter()
                        .cloned()
                        .map(crate::chat::test_model_entry)
                        .collect(),
                ),
                options: None,
                enabled: Some(true),
                api_key: Some("fixture-key".into()),
            })
            .unwrap();
        if provider.is_none() {
            provider = Some(created);
        }
    }
    let provider = provider.unwrap();
    let ids = (0..20)
        .map(|index| conversation(&app, provider.id, &format!("Chat {index}")))
        .collect::<Vec<_>>();
    interact(cx, window, |window, cx| {
        window.resize(size(px(850.), px(280.)));
        window.bounds_changed(cx);
        state.update(cx, |state, cx| {
            state.note_viewport(850., 280.);
            state.select_tracks(vec![1], cx);
        });
        let host = chat_test_host(window, cx);
        host.update(cx, |host, cx| {
            host.dock_width = Some(px(380.0 - DOCK_CHROME_WIDTH));
            cx.notify();
        });
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(ids[0], cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let pane = pane.read(cx);
        pane.catalog_loaded && pane.conversations.len() == ids.len()
    })
    .await;

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            let template = pane.skills[0].clone();
            pane.skills.extend((0..20).map(|index| {
                let mut skill = template.clone();
                skill.source = rv_core::SkillSourceKind::User;
                skill.name = format!("fixture-{index:02}");
                skill
            }));
            cx.notify();
        })
    });
    let last_history_id = gpui_kit::SharedString::from(cx.update(|cx| {
        format!(
            "chat-history-item-{}",
            pane.read(cx)
                .conversations
                .last()
                .expect("last conversation")
                .id
        )
    }));
    for (trigger, popover, scroll_target, last) in [
        (
            "chat-header-history",
            "chat-history-menu",
            "chat-history-menu",
            last_history_id.clone(),
        ),
        (
            "chat-model-effort-trigger",
            "Name(\"chat-model-effort-trigger\"):dropdown-popover",
            "Name(\"chat-model-effort-trigger\"):dropdown-surface",
            gpui_kit::SharedString::from("chat-model-open-settings"),
        ),
    ] {
        interact(cx, window, |window, cx| {
            window.click(trigger, cx);
            window.render_frame(cx);
            let bounds = window.find(popover).bounds();
            assert_eq!(window.viewport_size().height, px(280.));
            assert!(
                bounds.top() >= px(0.) && bounds.bottom() <= px(280.),
                "{bounds:?}"
            );
            assert!(!window.find(last.clone()).visible());
            window.scroll(
                scroll_target,
                ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-4000.))),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window.find(last.clone()).visible(),
                "{last} remained clipped after wheel scrolling"
            );
            window.scroll(
                scroll_target,
                ScrollDelta::Pixels(gpui_kit::point(px(0.), px(4000.))),
                cx,
            );
            window.render_frame(cx);
            assert!(!window.find(last.clone()).visible());
            if popover == "chat-history-menu" {
                assert_eq!(
                    window.find("chat-history-sessions").role(),
                    Some(Role::Group)
                );
                let selected = window.find(format!("chat-history-item-{}", ids[0]));
                assert_eq!(selected.role(), Some(Role::MenuItemRadio));
                assert_eq!(selected.checked(), Some(true));
                assert_eq!(selected.selected(), None);
                let inactive = window.find(format!("chat-history-item-{}", ids[19]));
                assert_eq!(inactive.role(), Some(Role::MenuItemRadio));
                assert_eq!(inactive.checked(), Some(false));
                assert_eq!(inactive.selected(), None);
                window.press("down", cx);
                assert_eq!(
                    window
                        .find(format!("chat-history-item-{}", ids[19]))
                        .focused(),
                    Some(true)
                );
                let scope = gpui_kit::base::active_focus_trap(window, cx).expect("popover trap");
                let first = window.focused(cx).unwrap();
                assert_ne!(first, scope);
                assert!(scope.contains_focused(window, cx));
                window.press("shift-tab", cx);
                let last_focus = window.focused(cx).unwrap();
                assert_ne!(last_focus, first);
                assert!(scope.contains_focused(window, cx));
                assert_eq!(
                    window.find(last.clone()).focused(),
                    Some(true),
                    "{popover} did not wrap to {last}"
                );
                window.render_frame(cx);
                window.render_frame(cx);
                assert!(
                    window.find(last.clone()).visible(),
                    "focus did not reveal {last}"
                );
                window.press("tab", cx);
                assert_eq!(window.focused(cx).as_ref(), Some(&first));
            } else {
                assert!(window.focused(cx).is_some());
            }
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find(popover).is_none());
        });
    }
    interact(cx, window, |window, cx| {
        window.click("chat-plus-trigger", cx);
        window.render_frame(cx);
        let bounds = window
            .find("Name(\"chat-plus-trigger\"):dropdown-popover")
            .bounds();
        assert!(bounds.top() >= px(0.) && bounds.bottom() <= px(280.));
        window.press("escape", cx);
        window.render_frame(cx);

        let editor = pane.read(cx).composer.clone();
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("/".into(), cx);
            editor.update(cx, |input, cx| input.focus(window, cx));
        });
        window.render_frame(cx);
        assert!(window.find("chat-skill-popover").visible());
        assert!(
            pane.read(cx)
                .composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        let last = "chat-skill-item-user-fixture-19";
        assert!(!window.find(last).visible());
        window.scroll(
            "chat-skill-popover",
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-4000.))),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find(last).visible());
        window.scroll(
            "chat-skill-popover",
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(4000.))),
            cx,
        );
        window.render_frame(cx);
        assert!(!window.find(last).visible());
        assert!(
            pane.read(cx)
                .composer
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
}

#[gpui_kit::test]
async fn rename_completion_keeps_focus_in_the_settings_dialog(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot_layout(cx, false, true);
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Before");
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(id, cx);
            pane.begin_rename(cx);
        })
    });
    render(cx, window);
    let (release, gate) = tokio::sync::oneshot::channel();
    interact(cx, window, |window, cx| {
        pane.update(cx, |pane, cx| {
            assert!(pane.rename.read(cx).focus_handle(cx).is_focused(window));
            pane.rename_gate = Some(gate);
            pane.rename
                .update(cx, |input, cx| input.set_value("After", window, cx));
            pane.commit_rename(cx);
        });
        state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::Appearance, cx)
        });
    });
    interact(cx, window, |window, cx| {
        assert!(pane.read(cx).rename_open);
        assert_eq!(window.find("settings-tab-appearance").focused(), Some(true));
    });
    release.send(()).unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| !pane.read(cx).rename_open)
        .await;
    assert_eq!(
        app.persistence()
            .get_conversation(id)
            .unwrap()
            .title
            .as_deref(),
        Some("After")
    );
    interact(cx, window, |window, cx| {
        assert_eq!(window.find("settings-tab-appearance").focused(), Some(true));
        assert_ne!(window.find("chat-header-history").focused(), Some(true));
        assert!(gpui_kit::base::active_focus_trap(window, cx).is_some());
        window.press("escape", cx);
    });
    interact(cx, window, |window, cx| {
        assert!(!state.read(cx).settings_open());
        let view = pane.read(cx);
        assert!(!view.rename.read(cx).focus_handle(cx).is_focused(window));
        assert!(view.chat_focus.contains_focused(window, cx));
    });
}

#[gpui_kit::test]
async fn markdown_code_copy_and_resolved_links_have_keyboard_targets(cx: &mut TestAppContext) {
    let shell = Arc::new(HeadlessDesktopShellHooks::default());
    let (window, pane, _state, app) = boot_with_shell(cx, false, false, Some(shell.clone()));
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Docs");
    let first = "Read [Documentation][docs].\n\n[docs]: https://example.test/docs\n\n```text\ncopy me\n```\n\n[Other **reference**](https://example.test/other).";
    let second = "```text\ncopy me\n```";
    let mut assistant = stored("assistant", &format!("{first}{second}"), "keyboard");
    assistant.thinking = Some(vec![StoredThinking {
        content: "interleaved".into(),
        signature: None,
        redacted: None,
    }]);
    assistant.block_order = Some(vec![
        json!({"type":"text","length": first.encode_utf16().count()}),
        json!({"type":"thinking","index": 0}),
        json!({"type":"text","length": second.encode_utf16().count()}),
    ]);
    app.persistence()
        .save_stored_messages(id, &[assistant])
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(id, cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |window, cx| {
        let view = pane.read(cx);
        view.catalog_loaded
            && !view.conversation.loading_latest
            && window.try_find("chat-code-copy-keyboard-0").is_some()
            && window.try_find("chat-code-copy-keyboard-1").is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        let links = window.find_all_by_role(Role::Link);
        assert_eq!(
            links
                .iter()
                .map(|link| link.label().unwrap())
                .collect::<Vec<_>>(),
            ["Documentation", "Other reference"]
        );
        pane.read(cx).transcript_focus.clone().focus(window, cx);
        for _ in 0..16 {
            if window.find_by_label("Documentation").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find_by_label("Documentation").focused(), Some(true));
        assert!(window.find_by_label("Documentation").visible());
        window.press("enter", cx);
        window.press("tab", cx);
        assert_eq!(
            window.find("chat-code-copy-keyboard-0").focused(),
            Some(true)
        );
        window.press("enter", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("copy me")
        );
        assert_eq!(
            window.find("chat-code-copy-keyboard-0").label(),
            Some(rv_i18n::t(Locale::EnUs, "agent.code.copied"))
        );
        assert_eq!(
            window.find("chat-code-copy-keyboard-1").label(),
            Some(rv_i18n::t(Locale::EnUs, "agent.code.copy"))
        );
        window.press("tab", cx);
        assert_eq!(
            window.find_by_label("Other reference").focused(),
            Some(true)
        );
        window.press("space", cx);
        assert_eq!(
            shell.log().opened_external_urls,
            ["https://example.test/docs"]
        );
        window.press("enter", cx);
        assert_eq!(
            shell.log().opened_external_urls,
            ["https://example.test/docs", "https://example.test/other"]
        );
        for _ in 0..16 {
            window.press("tab", cx);
            if window.find("chat-code-copy-keyboard-1").focused() == Some(true) {
                break;
            }
            assert_ne!(window.find_by_label("Documentation").focused(), Some(true));
        }
        assert_eq!(
            window.find("chat-code-copy-keyboard-1").focused(),
            Some(true)
        );
        window.press("enter", cx);
        for id in ["chat-code-copy-keyboard-0", "chat-code-copy-keyboard-1"] {
            assert_eq!(
                window.find(id).label(),
                Some(rv_i18n::t(Locale::EnUs, "agent.code.copied"))
            );
        }
    });
}

#[gpui_kit::test]
async fn streamed_markdown_wraps_links_and_keeps_code_copy_ids(cx: &mut TestAppContext) {
    let shell = Arc::new(HeadlessDesktopShellHooks::default());
    let (window, pane, _state, app) = boot_with_shell(cx, false, false, Some(shell.clone()));
    local_provider(&app);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    let send = |cx: &mut TestAppContext, chunk| {
        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "markdown-wire".into(),
                        chunk,
                    },
                    cx,
                )
            });
        })
    };
    interact(cx, window, |window, cx| {
        window.resize(size(px(365.), px(795.)));
        window.bounds_changed(cx);
    });
    let url = "https://example.test/wrapped";
    send(cx, json!({"type":"RUN_STARTED"}));
    send(
        cx,
        json!({"type":"TEXT_MESSAGE_CONTENT", "messageId":"wrapped", "delta": format!(
            "Prefix before [an **emphasized part** followed by enough words to wrap through several visual lines in a narrow chat pane]({url}) and then the paragraph continues.\n\n```text\nfirst\n```\n\nText after the first code block.\n\n"
        )}),
    );
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-code-copy-wrapped-0").is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        let markdown = window.find("chat-markdown-wrapped-text-0").bounds();
        let scale = window.scale_factor();
        let mut underlines: Vec<_> = window
            .painted_underlines()
            .iter()
            .map(|line| {
                let center = line.bounds.center();
                gpui_kit::point(px(center.x.0 / scale), px(center.y.0 / scale - 2.))
            })
            .filter(|point| markdown.contains(point))
            .collect();
        underlines.sort_by(|left, right| left.y.partial_cmp(&right.y).unwrap());
        let first = *underlines.first().expect("native link underline");
        let last = *underlines.last().unwrap();
        assert!(last.y > first.y + px(10.));
        for position in [first, last] {
            window.click_at(
                "chat-markdown-wrapped-text-0",
                position - markdown.origin,
                cx,
            );
        }
        assert_eq!(shell.log().opened_external_urls, [url, url]);
    });
    send(
        cx,
        json!({"type":"TEXT_MESSAGE_CONTENT", "messageId":"wrapped", "delta":"```text\nsecond\n```\n\n"}),
    );
    cx.update(|cx| assert!(assistant_plain(&pane, cx).ends_with("```text\nsecond\n```\n\n")));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-code-copy-wrapped-1").is_some()
    })
    .await;
    send(
        cx,
        json!({"type":"TEXT_MESSAGE_CONTENT", "messageId":"wrapped", "delta":"```text\nthird\n```\n\n"}),
    );
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-code-copy-wrapped-2").is_some()
    })
    .await;
    interact(cx, window, |window, cx| {
        for (index, code) in ["first", "second", "third"].into_iter().enumerate() {
            window.click(format!("chat-code-copy-wrapped-{index}"), cx);
            assert_eq!(
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .as_deref(),
                Some(code)
            );
        }
    });
}

#[gpui_kit::test]
async fn open_chat_refreshes_when_settings_change_provider_skill_and_mcp(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    crate::chat::install_test_user_skill(&app, "custom-cleanup", "Cleanup tags", "Instructions.");
    until_loaded(cx, window).await;
    render(cx, window);
    cx.update_window(window, |_, window, _cx| {
        assert!(window.try_find("chat-provider-checking").is_none());
        assert!(window.try_find("chat-provider-missing").is_some());
    })
    .unwrap();

    let tab = cx.read(|cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .unwrap()
            .id
            .clone()
    });
    cx.update(|cx| {
        cx.set_reduce_motion(true);
        state.update(cx, |state, cx| {
            state.open_settings(
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "providers",
                },
                cx,
            )
        });
    });
    let state_for_settings = state.clone();
    let (settings_window, settings_view) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(1280.), px(820.))),
        move |window, cx| {
            cx.new(|cx| rv_ui::settings::SettingsDialogView::new(state_for_settings, window, cx))
        },
    );
    render(cx, settings_window);
    cx.wait_for(settings_window, Duration::from_secs(5), |window, _| {
        window.try_find("providers-loading").is_none()
    })
    .await;
    cx.update_window(settings_window, |_, window, cx| {
        window.render_frame(cx);
        window.click("providers-primary-add", cx);
        window.render_frame(cx);
        window.click("provider-kind-options", cx);
        window.render_frame(cx);
        window.click("provider-kind-anthropic", cx);
        window.render_frame(cx);
        window.click("provider-add-name", cx);
        window.input("Studio Anthropic", cx);
        window.render_frame(cx);
        window.click("provider-add-save", cx);
    })
    .unwrap();
    cx.wait_for(settings_window, Duration::from_secs(5), |_, cx| {
        settings_view.read(cx).settings_read_for_test() == Some(Ok(()))
            && !app.providers_list().unwrap_or_default().is_empty()
    })
    .await;
    // Ensure at least one enabled model if the modal created a blank model list.
    let providers = app.providers_list().unwrap();
    assert_eq!(providers.len(), 1);
    if providers[0].models.is_empty() {
        app.providers_create(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "Studio Anthropic Seeded".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: None,
            models: Some(vec![crate::chat::test_model_entry(
                "claude-sonnet-4-6".into(),
            )]),
            options: None,
            enabled: Some(true),
            api_key: Some("sk-ant".into()),
        })
        .unwrap();
        cx.update(|cx| emit_host_event(&state, HostEvent::AiCatalogChanged, cx));
    }
    assert!(
        cx.read(|cx| state.read(cx).workspace().tabs.contains_key(&tab)),
        "settings recovery must preserve the newly opened Chat tab"
    );
    cx.wait_for(window, Duration::from_secs(5), |_, cx| {
        let pane = pane.read(cx);
        pane.effective_provider().is_some()
    })
    .await;
    interact(cx, window, |window, _| {
        assert!(window.try_find("chat-provider-missing").is_none());
        assert!(window.find("chat-model-effort-trigger").visible());
    });

    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.set_draft_for_test("/".into(), cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window
                .try_find("chat-skill-item-user-custom-cleanup")
                .is_some()
        );
        assert!(
            window
                .try_find("chat-skill-item-builtin-tag-conventions")
                .is_some()
        );
    })
    .unwrap();

    cx.update(|cx| {
        state.update(cx, |state, cx| {
            state.open_settings(
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "skills",
                },
                cx,
            )
        });
    });
    render(cx, settings_window);
    app.skills().set_enabled("custom-cleanup", false).unwrap();
    cx.update(|cx| emit_host_event(&state, HostEvent::AiCatalogChanged, cx));
    cx.wait_for(window, Duration::from_secs(5), |_, cx| {
        let pane = pane.read(cx);
        pane.skills
            .iter()
            .any(|skill| skill.name == "custom-cleanup" && !skill.enabled)
    })
    .await;
    render(cx, window);
    interact(cx, window, |window, _| {
        assert!(
            window
                .try_find("chat-skill-item-user-custom-cleanup")
                .is_none()
        );
        assert!(
            window
                .try_find("chat-skill-item-builtin-tag-conventions")
                .is_some()
        );
    });

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.dismiss_skill_picker(cx);
            pane.set_draft_for_test(String::new(), cx);
        });
        state.update(cx, |state, cx| {
            state.open_settings(
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "mcp",
                },
                cx,
            )
        });
    });
    render(cx, settings_window);
    cx.update_window(settings_window, |_, window, _| {
        assert!(window.find("mcp-primary-add").visible());
        assert!(window.try_find("mcp-import-json-btn").is_none());
    })
    .unwrap();
    app.mcp_create(rv_core::CreateMcpServerInput {
        name: "demo".into(),
        url: "https://example.com/mcp".into(),
        enabled: Some(true),
        tool_policy: None,
        auth_kind: Some(rv_core::McpAuthKind::Auto),
        client_id: None,
        allow_insecure_http: Some(false),
        proxy_override: None,
        secret: None,
    })
    .unwrap();
    cx.update(|cx| {
        emit_host_event(&state, HostEvent::McpStatusChanged, cx);
        emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
    });
    cx.wait_for(window, Duration::from_secs(5), |_, cx| {
        let pane = pane.read(cx);
        pane.mcp.iter().any(|status| {
            status.name == "demo" && status.state == rv_core::McpConnectionState::Disconnected
        })
    })
    .await;
}

pub(crate) fn test_model_entry(id: String) -> rv_core::ProviderModelEntry {
    let efforts = if id == "claude-sonnet-4-6" || id.contains("gpt-5") {
        vec![
            rv_core::ReasoningEffort::Low,
            rv_core::ReasoningEffort::Medium,
            rv_core::ReasoningEffort::High,
            rv_core::ReasoningEffort::Max,
        ]
    } else if id.starts_with("claude-sonnet-4") {
        vec![
            rv_core::ReasoningEffort::Low,
            rv_core::ReasoningEffort::Medium,
            rv_core::ReasoningEffort::High,
        ]
    } else {
        Vec::new()
    };
    rv_core::ProviderModelEntry {
        id,
        display_name: None,
        source: rv_core::ModelSource::Manual,
        supported_reasoning_efforts: efforts,
        enabled: true,
    }
}

pub(crate) fn install_test_user_skill(
    app: &rv_app::AppService,
    name: &str,
    description: &str,
    markdown_body: &str,
) {
    app.skills()
        .save_user_skill(rv_core::SaveUserSkillInput {
            original_name: None,
            name: name.to_owned(),
            display_name: None,
            description: description.to_owned(),
            allowed_tools: Vec::new(),
            markdown_body: markdown_body.to_owned(),
            enabled: true,
        })
        .expect("save user skill");
}

fn local_provider(app: &AppService) -> rv_core::ProviderSummary {
    app.providers_create(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "Local".into(),
        api_url: Some("http://127.0.0.1:9".into()),
        models_url: None,
        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
        models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
        options: None,
        enabled: Some(true),
        api_key: Some("local".into()),
    })
    .expect("create fixture provider")
}

fn conversation(app: &AppService, provider_id: i64, title: &str) -> i64 {
    app.agent_conversation_create(CreateConversationInput {
        provider_id,
        model: None,
        title: Some(title.into()),
        worklist_id: Some(None),
    })
    .expect("create fixture conversation")
    .id
}

#[gpui_kit::test]
async fn switching_chat_keeps_the_starting_run_and_stop_cancels_its_late_id(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    app.providers_update(UpdateProviderInput {
        id: provider.id,
        name: None,
        api_url: Some(Some(format!(
            "http://{}/v1",
            endpoint.local_addr().unwrap()
        ))),
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: None,
    })
    .unwrap();
    let a = conversation(&app, provider.id, "A");
    let b = conversation(&app, provider.id, "B");
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(a, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    let (release, gate) = tokio::sync::oneshot::channel();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.start_gate = Some(gate);
            pane.submit_text("A original prompt".into(), false, cx);
            assert!(pane.local_runs[&Some(a)].stream_id.is_none());
            // Opening B from A leaves A's starting run alive on its own tab.
            pane.select_conversation(b, cx);
            assert!(pane.is_streaming());
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .tool_windows()
            .values()
            .any(|tw| tw.entry_id == "chat" && tw.tab.run_id == session_run_id(b))
    })
    .await;
    cx.update(|cx| {
        state.update(cx, |state, cx| {
            let a_tab_id = state
                .workspace()
                .find_tab_by_run_id("chat", &session_run_id(a))
                .expect("a session tab")
                .id
                .clone();
            state.focus_existing_tab(a_tab_id, cx);
        });
        pane.update(cx, |pane, cx| {
            assert!(pane.is_streaming());
            pane.submit_text("A follow-up".into(), false, cx);
            assert_eq!(pane.local_runs.len(), 1);
            assert_eq!(pane.local_runs[&Some(a)].prompt, "A original prompt");
            assert_eq!(pane.test_queued()[0].text, "A follow-up");
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let host = plugin_host(state.read(cx), None);
        host.services()
            .has_running_tab("chat", &session_run_id(b), cx)
            && state
                .read(cx)
                .active_canvas_tab_for_plugin("chat", cx)
                .is_some_and(|tab| tab.run_id == session_run_id(a))
    })
    .await;
    render(cx, window);
    interact(cx, window, |window, cx| {
        window.click("chat-stop-btn", cx);
        assert!(pane.read(cx).local_runs[&Some(a)].stream_id.is_none());
    });
    release.send(()).unwrap();
    cx.wait_for(window, Duration::from_secs(5), |_, cx| {
        let pane = pane.read(cx);
        !pane.is_streaming() && !pane.conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        let pane = pane.read(cx);
        assert!(pane.local_runs.is_empty());
        assert_eq!(
            pane.conversation.live_status.as_deref(),
            Some(rv_i18n::t(Locale::EnUs, "agent.status.cancelled"))
        );
        assert_eq!(pane.test_queued()[0].text, "A follow-up");
    });
    assert_eq!(app.agent_status().active_streams, 0);
    let stored = app.persistence().load_stored_messages(a).unwrap();
    // Cancellation can reach AppService before its task enters the agent at all.
    assert!(stored.len() <= 1);
    if let Some(message) = stored.first() {
        assert_eq!(rv_ai::message_text(message), "A original prompt");
    }
}

#[gpui_kit::test]
async fn watcher_reconciles_persisted_turns_on_stopped_status_and_external_end(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Watched");
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(id, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    let broadcast = |cx: &mut TestAppContext, event| {
        cx.update(|cx| pane.update(cx, |pane, cx| pane.inject_broadcast_for_test(event, cx)));
    };
    let status = |cx: &mut TestAppContext, running: Vec<i64>| {
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.apply_backend_event_for_test(
                    rv_core::BackendEvent::AgentStatus(rv_core::AgentStatusPayload {
                        active_streams: running.len() as i64,
                        running_conversation_ids: running,
                    }),
                    cx,
                );
            })
        });
    };
    let mut messages = Vec::new();
    for (stream, prompt, reply) in [
        ("status-first", "first prompt", "first reply"),
        ("end-only", "second prompt", "second reply"),
    ] {
        broadcast(
            cx,
            AgentStreamWireEvent::Chunk {
                stream_id: stream.into(),
                chunk: json!({"type":"RUN_STARTED","threadId":id.to_string(),"runId":stream}),
            },
        );
        broadcast(
            cx,
            AgentStreamWireEvent::Chunk {
                stream_id: stream.into(),
                chunk: json!({"type":"TEXT_MESSAGE_CONTENT","messageId":stream,"delta":reply}),
            },
        );
        messages.extend([
            stored("user", prompt, prompt),
            stored("assistant", reply, stream),
        ]);
        app.persistence()
            .save_stored_messages(id, &messages)
            .unwrap();
        let persisted_prompt = |cx: &gpui_kit::App| {
            pane.read(cx).conversation.persisted.iter().any(
                |message| matches!(message, ChatMessage::User { content, .. } if content == prompt),
            )
        };
        if stream == "status-first" {
            status(cx, vec![id]);
            status(cx, Vec::new());
            cx.wait_for(window, UI_WAIT, |_, cx| {
                let pane = pane.read(cx);
                !pane.conversation.loading_latest && pane.conversation.rows.len() == 2
            })
            .await;
            cx.update(|cx| {
                let view = pane.read(cx);
                assert!(view.conversation.streaming);
                assert!(!persisted_prompt(cx));
                assert_eq!(
                    view.test_messages()
                        .iter()
                        .filter(|message| matches!(message, ChatMessage::Assistant { .. }))
                        .count(),
                    1
                );
            });
        }
        broadcast(
            cx,
            AgentStreamWireEvent::End {
                stream_id: stream.into(),
                error: None,
            },
        );
        cx.wait_for(window, UI_WAIT, |_, cx| {
            !pane.read(cx).conversation.loading_latest && persisted_prompt(cx)
        })
        .await;
        cx.update(|cx| {
            assert!(!pane.read(cx).conversation.streaming);
            assert!(pane.read(cx).conversation.folded_live.is_none());
            assert_eq!(assistant_plain(&pane, cx), reply);
        });
    }
}

#[gpui_kit::test]
async fn retry_resubmits_the_original_prompt_after_creation_fails(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    app.db().with_conn(|db| {
        db.execute_batch("CREATE TEMP TRIGGER refuse_conversation BEFORE INSERT ON conversations BEGIN SELECT RAISE(ABORT, 'fixture'); END")?;
        Ok(())
    }).unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    until_loaded(cx, window).await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("  Retry this prompt  ".into(), cx);
            pane.submit_text(pane.chat.draft.clone(), true, cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).has_visible_error_for_test()
    })
    .await;
    cx.update(|cx| {
        assert!(pane.read(cx).chat.conversation_id.is_none());
        assert_eq!(pane.read(cx).chat.draft, "  Retry this prompt  ");
    });
    interact(cx, window, |window, _| {
        assert_eq!(window.find("chat-error-banner").role(), Some(Role::Alert));
        assert!(
            window
                .within("chat-error-banner")
                .try_find("chat-error-details-toggle")
                .is_some()
        );
        assert_eq!(
            window.find("chat-error-details-toggle").expanded(),
            Some(false)
        );
    });
    for expanded in [true, false] {
        interact(cx, window, |window, cx| {
            window.click("chat-error-details-toggle", cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("chat-error-details-toggle").expanded(),
                Some(expanded)
            );
            assert_eq!(window.try_find("chat-error-details").is_some(), expanded);
            assert_eq!(pane.read(cx).conversation.error_details_open, expanded);
        });
    }
    app.db()
        .with_conn(|db| {
            db.execute_batch("DROP TRIGGER refuse_conversation")?;
            Ok(())
        })
        .unwrap();
    let (release, gate) = tokio::sync::oneshot::channel();
    cx.update(|cx| pane.update(cx, |pane, _| pane.start_gate = Some(gate)));
    interact(cx, window, |window, cx| {
        window.click("chat-error-retry", cx)
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).chat.conversation_id.is_some()
    })
    .await;
    cx.update(|cx| {
        let pane = pane.read(cx);
        let row = app
            .persistence()
            .get_conversation(pane.chat.conversation_id.unwrap())
            .unwrap();
        assert_eq!(row.provider_id, provider.id);
        assert!(pane.chat.draft.is_empty());
        assert_eq!(
            pane.conversation.optimistic_user.as_deref(),
            Some("Retry this prompt")
        );
    });
    release.send(()).unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| !pane.read(cx).is_streaming())
        .await;
}

#[gpui_kit::test]
async fn a_failed_latest_page_releases_checkpoint_pending_for_retry(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Retry history");
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(id, cx);
            pane.reload_for_test(cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).catalog_loaded && !pane.read(cx).conversation.loading_latest
    })
    .await;
    let rename = |sql| {
        app.db()
            .with_conn(|db| {
                db.execute_batch(sql)?;
                Ok(())
            })
            .unwrap()
    };
    let stream_id = "latest-page-retry";
    let chunk = |chunk| AgentStreamWireEvent::Chunk {
        stream_id: stream_id.into(),
        chunk,
    };
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                chunk(json!({"type":"RUN_STARTED","threadId":id.to_string()})),
                cx,
            );
            pane.submit_text("Queued after the run".into(), false, cx);
            assert_eq!(pane.conversation.queued.len(), 1);
        })
    });
    rename("ALTER TABLE messages RENAME TO history_retry_fixture");
    assert!(
        app.agent_messages_list(&rv_core::MessagesListParams {
            conversation_id: id,
            limit: Some(50),
            before_id: None
        })
        .is_err()
    );
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                chunk(json!({"type":"RUN_FINISHED","finishReason":"stop"})),
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: stream_id.into(),
                    error: None,
                },
                cx,
            );
            assert!(pane.conversation.checkpoint_pending && pane.conversation.loading_latest);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        assert!(!pane.read(cx).conversation.checkpoint_pending);
        assert_eq!(queued_texts(&pane, cx), ["Queued after the run"]);
    });
    rename("ALTER TABLE history_retry_fixture RENAME TO messages");
    app.persistence()
        .save_stored_messages(id, &[stored("user", "Recovered history", "recovered-user")])
        .unwrap();
    let (release, gate) = tokio::sync::oneshot::channel();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.start_gate = Some(gate);
            pane.reload_messages(false, cx);
        })
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let view = pane.read(cx);
        view.conversation.queued.is_empty() && matches!(view.test_messages().as_slice(), [
            ChatMessage::User { content: recovered, .. }, ChatMessage::User { content: submitted, .. }, ..
        ] if recovered == "Recovered history" && submitted == "Queued after the run")
    }).await;
    release.send(()).unwrap();
    cx.wait_for(window, UI_WAIT, |_, cx| !pane.read(cx).is_streaming())
        .await;
}

#[test]
fn completed_context_excludes_tool_rounds_covered_by_compaction() {
    let messages = [
        stored("user", "Prompt", "u"),
        stored("assistant", "Pre-compaction reply", "a"),
        stored("tool", "Pre-compaction result", "pre-tool"),
        stored("assistant", "Post-compaction reply", "b"),
        stored("tool", "Post-compaction result", "post-tool"),
    ];
    let context = chat_support::CompactedContext {
        tokens: 127,
        history_count: Some(0),
        stream_id: "compacted".into(),
        tool_result_id: Some("pre-tool".into()),
        reply_tokens: rv_ai::estimate_text_tokens_cjk("Post-compaction reply"),
    };
    assert_eq!(
        context.completed_tokens(&messages, None),
        127 + message_parts::estimate_context_tokens(&messages[3..])
    );
}

#[gpui_kit::test]
async fn context_meter_validates_portable_checkpoint_and_model_selection(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "Context fixture".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry(
                "claude-sonnet-4-5".into(),
            )]),
            options: None,
            enabled: Some(true),
            api_key: None,
        })
        .unwrap();
    let id = conversation(&app, provider.id, "Portable context");
    let key = id.to_string();
    let messages = [
        stored("user", &"Uncompacted question ".repeat(50), "q"),
        stored("assistant", "Latest reply", "a"),
    ];
    let persistence = app.persistence();
    persistence.save_stored_messages(id, &messages).unwrap();
    let transcript = persistence.load_stored_messages(id).unwrap();
    let raw = message_parts::estimate_context_tokens(&transcript);
    let source_hash = chat_support::context_checkpoint::source_hash(&transcript).unwrap();
    let (strategy, meter_key) =
        chat_support::context_checkpoint::resolve_strategy(&app, id, None).unwrap();
    let portable = json!({
        "schemaVersion": 1,
        "sourceMessageCount": transcript.len(),
        "sourceHash": source_hash,
        "strategyKey": strategy,
        "compactedMessages": [stored("user", "Compacted", "short")]
    });
    persistence
        .meta_set("@tanstack/ai-compaction", &key, &portable)
        .unwrap();
    persistence
        .meta_set(
            chat_support::CONTEXT_METER_NAMESPACE,
            &key,
            &json!({
                "tokens": 127,
                "source_count": transcript.len(),
                "source_hash": source_hash,
                "strategy_key": meter_key,
            }),
        )
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(id, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| assert_eq!(pane.read(cx).context_tokens(), 127));

    let mut invalid = portable.clone();
    invalid["sourceHash"] = json!("wrong hash");
    persistence
        .meta_set("@tanstack/ai-compaction", &key, &invalid)
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_messages(false, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| assert_eq!(pane.read(cx).context_tokens(), raw));

    persistence
        .meta_set("@tanstack/ai-compaction", &key, &portable)
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_messages(false, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| {
        assert_eq!(pane.read(cx).context_tokens(), 127);
        pane.update(cx, |pane, cx| {
            pane.choose_model(provider.id, provider.kind, "claude-opus-4-5".into(), cx)
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    cx.update(|cx| assert_eq!(pane.read(cx).context_tokens(), raw));
}

#[gpui_kit::test]
async fn context_usage_does_not_change_when_pre_compaction_history_loads(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let id = conversation(&app, provider.id, "Compacted");
    let mut messages = (0..60)
        .map(|index| stored("user", "Old history", &format!("old-{index}")))
        .collect::<Vec<_>>();
    let summary = messages.len();
    messages.push(stored(
        "user",
        "Summary of earlier conversation:\nA short summary.",
        "compact",
    ));
    messages
        .extend((0..55).map(|index| stored("user", "Current context", &format!("new-{index}"))));
    let expected = messages[summary..]
        .iter()
        .map(rv_ai::estimate_message_tokens_cjk)
        .sum::<i64>();
    app.persistence()
        .save_stored_messages(id, &messages)
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(id, cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_latest
    })
    .await;
    for loaded in [50, 100, 116] {
        cx.update(|cx| {
            let view = pane.read(cx);
            assert_eq!(view.conversation.rows.len(), loaded);
            assert_eq!(view.context_tokens(), expected);
        });
        if loaded < messages.len() {
            cx.update(|cx| pane.update(cx, |pane, cx| pane.load_earlier(cx)));
            cx.wait_for(window, UI_WAIT, |_, cx| {
                !pane.read(cx).conversation.loading_older
            })
            .await;
        }
    }
}

fn assistant_plain(pane: &gpui_kit::Entity<ChatView>, cx: &gpui_kit::App) -> String {
    pane.read(cx)
        .test_messages()
        .iter()
        .rev()
        .find_map(|message| match message {
            ChatMessage::Assistant { parts, .. } => {
                Some(message_parts::plain_assistant_text(parts))
            }
            _ => None,
        })
        .unwrap_or_default()
}

#[gpui_kit::test]
async fn repeated_tokens_survive_broadcast_and_direct_delivery(cx: &mut TestAppContext) {
    let (window, pane, _state, app) = boot(cx);
    let provider = local_provider(&app);
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Stream".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(conversation.id, cx)));
    until_loaded(cx, window).await;
    let tokens = [" ", "\n", ".", "**", "```", "- ", " the"];
    let thread = conversation.id.to_string();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_broadcast_for_test(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": thread, "runId": "live", "seq": 1}),
                },
                cx,
            );
            pane.inject_broadcast_for_test(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_START", "messageId": "live-text", "seq": 2}),
                },
                cx,
            );
            for (index, token) in tokens.iter().enumerate() {
                pane.inject_broadcast_for_test(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "live".into(),
                        chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": token, "seq": index as u64 + 3}),
                    },
                    cx,
                );
            }
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": thread, "runId": "live", "seq": 1}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_START", "messageId": "live-text", "seq": 2}),
                },
                cx,
            );
            for (index, token) in tokens.iter().enumerate() {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "live".into(),
                        chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": token, "seq": index as u64 + 3}),
                    },
                    cx,
                );
            }
            pane.inject_broadcast_for_test(
                AgentStreamWireEvent::Chunk {
                    stream_id: "live".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "NOPE", "seq": 99}),
                },
                cx,
            );
        });
    });
    cx.update(|cx| assert_eq!(assistant_plain(&pane, cx), tokens.concat()));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "live".into(),
                    error: None,
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "plain".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": thread, "runId": "plain"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "plain".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": " "}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "plain".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": " "}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "plain".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "."}),
                },
                cx,
            );
        });
    });
    cx.update(|cx| assert_eq!(assistant_plain(&pane, cx), "  ."));
    render(cx, window);
}

#[gpui_kit::test]
async fn slash_queue_copy_scroll_and_delete_keep_the_draft(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Queue fixture".into(),
            api_url: Some("http://127.0.0.1:9/v1".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("fixture-key".into()),
        })
        .unwrap();
    for name in ["custom-tags", "covers"] {
        crate::chat::install_test_user_skill(&app, name, &format!("{name} help"), "Body.");
    }
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Draft".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    let mut messages = Vec::new();
    for index in 0..60 {
        messages.push(stored(
            "user",
            &format!("older-{index}"),
            &format!("u-{index}"),
        ));
    }
    messages.push(stored(
        "assistant",
        "```plaintext\nlet x = 1;\n```\n\n```\nraw\n```",
        "asst-code",
    ));
    app.persistence()
        .save_stored_messages(conversation.id, &messages)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx)
            .skills
            .iter()
            .any(|skill| skill.name == "covers")
    })
    .await;
    cx.update(|cx| pane.update(cx, |pane, cx| pane.show_history_top_for_test(cx)));
    render(cx, window);
    interact(cx, window, |window, cx| {
        window.click("chat-copy-user-0", cx)
    });
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("older-11")
    );
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            assert_eq!(pane.conversation.rows.len(), 50);
            pane.load_earlier(cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        !pane.read(cx).conversation.loading_older
    })
    .await;
    interact(cx, window, |window, cx| {
        pane.read(cx).transcript_focus.clone().focus(window, cx);
        window.press("home", cx);
        let top = pane.read(cx).scroller_logical_top(cx).unwrap();
        assert_eq!(top.item_ix, 0);
        assert_eq!(top.offset_in_item, px(0.));
        assert!(pane.read(cx).scroller_is_scrolled_up(cx));
        window.press("end", cx);
        assert!(!pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(pane.read(cx).scroller_is_following_tail(cx));
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("/custom-tags".into(), cx);
            let input = pane.composer.clone();
            pane.on_composer_event(
                &input,
                &gpui_kit::base::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                },
                cx,
            );
            assert_eq!(pane.test_skills(), &["custom-tags".to_owned()]);
            pane.set_draft_for_test("/covers".into(), cx);
            let input = pane.composer.clone();
            pane.on_composer_event(
                &input,
                &gpui_kit::base::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                },
                cx,
            );
            assert_eq!(
                pane.test_skills(),
                &["custom-tags".to_owned(), "covers".to_owned()]
            );
            pane.set_draft_for_test("/nomatch".into(), cx);
        });
    });
    render(cx, window);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            let input = pane.composer.clone();
            pane.on_composer_event(
                &input,
                &gpui_kit::base::input::InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                },
                cx,
            );
            assert!(!pane.test_draft().starts_with('/'), "{}", pane.test_draft());
        });
    });
    cx.update(|cx| pane.update(cx, |pane, cx| pane.stop_run(cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let pane = pane.read(cx);
        !pane.is_streaming() && !pane.conversation.loading_latest
    })
    .await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    app.providers_update(UpdateProviderInput {
        id: provider.id,
        name: None,
        api_url: Some(Some(format!(
            "http://{}/v1",
            listener.local_addr().unwrap()
        ))),
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: None,
    })
    .unwrap();
    let (request_tx, mut request_rx) = futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Read, Write};
        let (mut connection, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&mut connection);
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut request = vec![0; length];
        reader.read_exact(&mut request).unwrap();
        request_tx
            .send(serde_json::from_slice::<Value>(&request).unwrap())
            .unwrap();
        let response = [
            r#"{"id":"queued","object":"chat.completion.chunk","model":"gpt-4o-mini","created":1,"choices":[{"index":0,"delta":{"role":"assistant","content":"Queue delivered"},"finish_reason":null}]}"#,
            r#"{"id":"queued","object":"chat.completion.chunk","model":"gpt-4o-mini","created":1,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
            "[DONE]",
        ].map(|chunk| format!("data: {chunk}\n\n")).concat();
        write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("Unsent composer draft".into(), cx);
            pane.conversation.queued.push(chat_support::QueuedPrompt {
                id: 7,
                text: "flush me".into(),
            });
        });
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        window.click("chat-queue-send-7", cx);
        assert!(pane.read(cx).test_queued().is_empty());
        assert_eq!(pane.read(cx).test_draft(), "Unsent composer draft");
    });
    cx.wait_for(window, Duration::from_secs(5), |_, cx| {
        let view = pane.read(cx);
        !view.is_streaming()
            && !view.conversation.loading_latest
            && assistant_plain(&pane, cx) == "Queue delivered"
    })
    .await;
    let request = request_rx.try_recv().unwrap().unwrap();
    let content = &request["messages"].as_array().unwrap().last().unwrap()["content"];
    assert_eq!(
        content.as_array().unwrap().last().unwrap()["text"],
        "flush me"
    );
    assert!(!request.to_string().contains("Unsent composer draft"));
    cx.update(|cx| {
        let view = pane.read(cx);
        assert_eq!(view.conversation.outcome, Some(message_parts::RunOutcome::Success));
        assert_eq!(view.composer.read(cx).value().as_ref(), "Unsent composer draft");
        assert!(matches!(&view.test_messages()[view.test_messages().len() - 2], ChatMessage::User { content, .. } if content == "flush me"));
    });
    let saved = app
        .persistence()
        .load_stored_messages(conversation.id)
        .unwrap();
    assert_eq!(rv_ai::message_text(&saved[saved.len() - 2]), "flush me");
    assert_eq!(
        rv_ai::message_text(saved.last().unwrap()),
        "Queue delivered"
    );
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let first = window.find("chat-code-lang-asst-code-0");
        let lang = first.label().unwrap_or_default().to_string();
        assert_eq!(lang, "Code");
        let second_node = window.find("chat-code-lang-asst-code-1");
        let second = second_node.label().unwrap_or_default().to_string();
        assert_eq!(second, "Code");
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.begin_rename(cx);
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("chat-context-budget").is_none());
        assert!(window.try_find("chat-new-btn").is_none());
        assert!(window.try_find("chat-rename-save").is_some());
    })
    .unwrap();
    cx.update_window(window, |_, window, cx| {
        window.click("chat-rename-cancel", cx);
    })
    .unwrap();
    render(cx, window);
    let missing = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Gone".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    app.agent_conversation_delete(&ConversationIdParams {
        conversation_id: missing.id,
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.chat.conversation_id = Some(missing.id);
            pane.delete_active(cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .toasts()
            .iter()
            .any(|toast| toast.tone == ToastTone::Err)
    })
    .await;
    let tab_id = cx.read(|cx| {
        state
            .read(cx)
            .workspace()
            .find_tab_by_run_id("chat", &session_run_id(conversation.id))
            .expect("session tab")
            .id
            .clone()
    });
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.chat.conversation_id = Some(conversation.id);
            pane.delete_active(cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .workspace()
            .tabs
            .get(&tab_id)
            .is_some_and(|t| t.run_id == "new")
            && pane.read(cx).test_conversation_id().is_none()
    })
    .await;
    assert!(
        app.agent_conversation(&ConversationIdParams {
            conversation_id: conversation.id,
        })
        .is_err()
    );
}

#[gpui_kit::test]
async fn cross_worklist_locate_keeps_the_live_chat(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let (first, second) = cx.update(|cx| {
        state.update(cx, |state, cx| {
            let first = state.active_worklist_id().unwrap();
            let second = state
                .create_worklist_now(Some("Jazz".into()), None, cx)
                .unwrap()
                .id;
            state.select_worklist(first, cx);
            (first, second)
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let audio = dir.path().join("song.flac");
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../taglib/tests/data/sinewave.flac");
    std::fs::copy(&source, &audio).unwrap();
    let report = app
        .repo()
        .upsert_tracks(&[sample_track(audio.to_str().unwrap(), "Locate")])
        .unwrap();
    let track_id = report.track_ids_by_key["key-Locate"];
    app.repo()
        .add_tracks_to_worklist(second, &[track_id])
        .unwrap();
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Locate".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    let mut assistant = stored("assistant", "done", "metrics-asst");
    let usage = rv_core::ChatTurnUsage {
        input_tokens: 4,
        output_tokens: 8,
        reasoning_tokens: None,
    };
    assistant.metadata = Some({
        let mut map = serde_json::Map::new();
        map.insert("usage".into(), serde_json::to_value(usage).unwrap());
        map
    });
    app.persistence()
        .save_stored_messages(conversation.id, &[assistant])
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    until_loaded(cx, window).await;
    let thread = conversation.id.to_string();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "loc".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": thread, "runId": "loc"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "loc".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_START", "messageId": "metrics-asst"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "loc".into(),
                    chunk: json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "kept"}),
                },
                cx,
            );
        });
    });
    std::thread::sleep(Duration::from_millis(30));
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "loc".into(),
                    chunk: json!({"type": "RUN_FINISHED", "usage": {"promptTokens": 4, "completionTokens": 8}}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End { stream_id: "loc".into(), error: None },
                cx,
            );
        });
    });
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).test_messages().iter().any(|message| {
            matches!(
                message,
                ChatMessage::Assistant {
                    id,
                    latency_ms: Some(_),
                    tps: Some(_),
                    ..
                } if id == "metrics-asst"
            )
        })
    })
    .await;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "still".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": thread, "runId": "still"}),
                },
                cx,
            );
            pane.locate_written_track(track_id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state.read(cx).active_worklist_id() == Some(second)
            && state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.tone == ToastTone::Ok && toast.message.contains("worklist"))
    })
    .await;
    cx.update(|cx| {
        let pane = pane.read(cx);
        assert_eq!(pane.test_conversation_id(), Some(conversation.id));
        assert!(pane.is_streaming());
        assert_eq!(pane.conversation.active_stream_id.as_deref(), Some("still"));
        assert_ne!(state.read(cx).active_worklist_id(), Some(first));
    });
    render(cx, window);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "still".into(),
                    chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "running-tags", "toolCallName": "update_tags"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "still".into(),
                    chunk: json!({"type": "TOOL_CALL_START", "toolCallId": "failed-cover", "toolCallName": "set_cover"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "still".into(),
                    chunk: json!({"type": "TOOL_CALL_RESULT", "toolCallId": "failed-cover", "content": "{\"errorMessage\":\"cover failed\"}", "error": "cover failed"}),
                },
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("write-details-running-tags").is_some());
        assert_eq!(
            window.find("write-details-running-tags").expanded(),
            Some(false)
        );
        assert!(window.try_find("write-undo-running-tags").is_none());
        assert!(window.try_find("write-diff-toggle-running-tags").is_none());
        assert!(
            window
                .try_find("tool-card-set_cover-failed-cover")
                .is_some()
        );
        assert!(window.try_find("write-details-failed-cover").is_some());
        assert!(window.try_find("write-undo-failed-cover").is_none());
    })
    .unwrap();
    for expanded in [true, false] {
        interact(cx, window, |window, cx| {
            window.click("write-details-running-tags", cx);
            assert_eq!(
                window.find("write-details-running-tags").expanded(),
                Some(expanded)
            );
            assert_eq!(
                window.try_find("tool-details-running-tags").is_some(),
                expanded
            );
        });
    }
}

#[gpui_kit::test]
async fn compaction_under_the_token_floor_has_no_count(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Tiny".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    let messages = (0..3)
        .map(|index| stored("user", &format!("hi {index}"), &format!("t-{index}")))
        .collect::<Vec<_>>();
    app.persistence()
        .save_stored_messages(conversation.id, &messages)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(conversation.id, cx);
        });
    });
    until_loaded(cx, window).await;
    cx.update(|cx| pane.update(cx, |pane, cx| pane.compact_active(cx)));
    cx.wait_for(window, Duration::from_secs(4), |_, cx| {
        state
            .read(cx)
            .toasts()
            .iter()
            .any(|toast| toast.message == "Earlier messages summarized")
    })
    .await;
    let after = app
        .persistence()
        .load_stored_messages(conversation.id)
        .unwrap()
        .len();
    assert_eq!(after, messages.len());
}

#[test]
fn stream_reducer_keeps_repeated_tokens_and_short_model_names() {
    let repeated = [" ", "\n", ".", "**", "```", "- ", " the"];
    let mut reducer = StreamReducer::new();
    assert!(reducer.apply_chunk(&json!({
        "type": "RUN_STARTED",
        "seq": 1
    })));
    assert!(reducer.apply_chunk(&json!({
        "type": "TEXT_MESSAGE_START",
        "messageId": "m",
        "seq": 2
    })));
    for (index, token) in repeated.iter().enumerate() {
        let seq = index as u64 + 3;
        let chunk = json!({"type": "TEXT_MESSAGE_CONTENT", "delta": token, "seq": seq});
        assert!(reducer.apply_chunk(&chunk));
        assert!(!reducer.apply_chunk(&chunk));
    }
    let text = match reducer.live_message() {
        Some(ChatMessage::Assistant { parts, .. }) => message_parts::plain_assistant_text(&parts),
        other => panic!("missing live text: {other:?}"),
    };
    assert_eq!(text, repeated.concat());

    reducer.reset();
    assert!(reducer.apply_chunk(&json!({"type": "TEXT_MESSAGE_START", "messageId": "plain"})));
    assert!(reducer.apply_chunk(&json!({"type": "TEXT_MESSAGE_CONTENT", "delta": " "})));
    assert!(reducer.apply_chunk(&json!({"type": "TEXT_MESSAGE_CONTENT", "delta": " "})));
    assert!(reducer.apply_chunk(&json!({"type": "TEXT_MESSAGE_CONTENT", "delta": "\n"})));
    let plain = match reducer.live_message() {
        Some(ChatMessage::Assistant { parts, .. }) => parts.iter().find_map(|part| match part {
            MessagePart::Text(content) => Some(content.clone()),
            _ => None,
        }),
        _ => None,
    };
    assert_eq!(plain.as_deref(), Some("  \n"));

    assert_eq!(short_model_name("qwen2.5:7b"), "qwen2.5:7b");
    assert_eq!(short_model_name("org/qwen2.5:7b"), "qwen2.5:7b");
    assert_eq!(short_model_name("a/b/c"), "c");
    assert_eq!(short_model_name("plain"), "plain");
    for locale in [
        Locale::EnUs,
        Locale::ZhHans,
        Locale::ZhHantHk,
        Locale::ZhHantTw,
        Locale::Ja,
        Locale::Ko,
        Locale::Ar,
        Locale::Es,
        Locale::Fr,
        Locale::Ru,
    ] {
        let label = format_tokens_per_second(locale, 3.5);
        assert!(label.starts_with("3.5 "), "{locale:?} {label}");
        assert_ne!(label, "3.5");
    }

    let parts = vec![
        MessagePart::Thinking {
            content: " \n".into(),
            redacted: false,
        },
        MessagePart::Text("kept".into()),
    ];
    assert!(group_message_parts(&parts).iter().all(|segment| {
        !matches!(segment, message_parts::MessageSegment::ActivityGroup { .. })
    }));
    let failed = message_parts::ToolCallState {
        id: "cover".into(),
        name: "set_cover".into(),
        arguments: String::new(),
        result_content: Some("{\"errorMessage\":\"cover failed\"}".into()),
        error: None,
        status: ToolStatus::Error,
        receipt: None,
    };
    assert_eq!(
        message_parts::extract_tool_error_text(&failed).as_deref(),
        Some("cover failed")
    );
    let running = message_parts::ToolCallState {
        status: ToolStatus::Running,
        result_content: None,
        ..failed
    };
    assert!(message_parts::extract_tool_error_text(&running).is_none());
}

#[gpui_kit::test]
async fn composer_and_model_labels_match_ts_in_every_locale(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    until_loaded(cx, window).await;
    app.providers_create(CreateProviderInput {
        kind: ProviderKind::Openai,
        name: "Label fixture".into(),
        api_url: None,
        models_url: None,
        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
        models: Some(
            (vec!["vendor/gpt-4o-mini".into(), "gpt-5.6-sol-pro".into()])
                .into_iter()
                .map(|m: String| crate::chat::test_model_entry(m))
                .collect(),
        ),
        options: None,
        enabled: Some(true),
        api_key: Some("test-key".into()),
    })
    .unwrap();
    cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_catalog(cx)));
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-empty-state").is_some()
    })
    .await;
    for locale in rv_core::SUPPORTED_LOCALES {
        cx.update(|cx| state.update(cx, |state, cx| state.set_locale(locale, cx)));
        render(cx, window);
        interact(cx, window, |window, cx| {
            let expected = state.read(cx).t("agent.composer.label");
            let pill = window.find("chat-composer-pill");
            assert_eq!(pill.label(), Some(expected.as_str()));
            let editor = window.within("composer-editor-slot").find("input-state");
            assert_eq!(editor.role(), Some(Role::MultilineTextInput));
            let placeholder = state.read(cx).t("agent.composer.placeholderGlobal");
            assert!(!placeholder.is_empty());
        });
        for (model, effort) in [("vendor/gpt-4o-mini", false), ("gpt-5.6-sol-pro", true)] {
            cx.update(|cx| {
                pane.update(cx, |pane, cx| {
                    pane.chat.model = Some(model.into());
                    pane.chat.reasoning_effort = Some(ReasoningEffort::High);
                    cx.notify();
                })
            });
            render(cx, window);
            interact(cx, window, |window, cx| {
                let text = |key| state.read(cx).t(key);
                let expected = if effort {
                    format!(
                        "{}, {}: {model} · {}",
                        text("agent.composer.modelPickerLabel"),
                        text("agent.effort.label"),
                        text("agent.effort.high")
                    )
                } else {
                    format!("{}: {model}", text("agent.composer.modelPickerLabel"))
                };
                assert_eq!(
                    window.find("chat-model-effort-trigger").label(),
                    Some(expected.as_str())
                );
            });
        }
    }
}

#[gpui_kit::test]
async fn markdown_table_uses_tabular_nums_padding_and_action_buttons_align_weights(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Table & Actions".into()),
            worklist_id: None,
        })
        .unwrap();
    let _ = state;
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.select_conversation(session.id, cx);
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "table-test".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": session.id, "runId": "r1"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "table-test".into(),
                    chunk: json!({
                        "type": "TEXT_MESSAGE_CONTENT",
                        "messageId": "msg-table",
                        "delta": "| Metric | Value |\n| --- | ---: |\n| Bitrate | 1411 |\n| Tracks | 4288 |"
                    }),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "table-test".into(),
                    chunk: json!({"type": "RUN_FINISHED", "threadId": session.id, "runId": "r1"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "table-test".into(),
                    error: None,
                },
                cx,
            );
        });
    });
    render(cx, window);

    interact(cx, window, |window, cx| {
        let copy = window.find("chat-copy-reply-msg-table").bounds();
        let retry = window.find("chat-retry-last").bounds();
        assert!(
            (copy.size.height - retry.size.height).abs() <= px(0.5),
            "copy reply ({copy:?}) and retry ({retry:?}) must share identical control height"
        );
        let style = chat_support::markdown_text_view_style(&state.read(cx).mono_theme());
        assert_eq!(
            style.table_cell().text.font_features,
            Some(rv_ui_kit::theme::tabular_font_features())
        );
        assert_eq!(
            style.table_cell().padding.left,
            Some(rv_ui_kit::theme::metrics::SPACE_14.into())
        );
        assert_eq!(
            style.table_cell().padding.right,
            Some(rv_ui_kit::theme::metrics::SPACE_14.into())
        );
    });
}

#[gpui_kit::test]
async fn composer_keystrokes_and_streaming_chunks_reuse_transcript_and_markdown_caches(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let provider = local_provider(&app);
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Perf cache fixture".into()),
            worklist_id: None,
        })
        .unwrap();
    let mut stored_messages = Vec::new();
    for idx in 0..6 {
        let reply = format!(
            "Turn {idx} analysis:\n\n```json\n{{\"turn\": {idx}}}\n```\n\n| Key | Value |\n| --- | ---: |\n| Index | {idx} |"
        );
        stored_messages.push(stored(
            "user",
            &format!("Inspect turn {idx}"),
            &format!("u-{idx}"),
        ));
        stored_messages.push(stored("assistant", &reply, &format!("a-{idx}")));
    }
    app.persistence()
        .save_stored_messages(session.id, &stored_messages)
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.select_conversation(session.id, cx);
            pane.reload_for_test(cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |window, cx| {
        let p = pane.read(cx);
        !p.conversation.loading_latest
            && p.conversation.persisted.len() == 12
            && window.try_find("agent-message-assistant-11").is_some()
    })
    .await;

    let state_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pane_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let _subs = cx.update(|cx| {
        let s = state_notifies.clone();
        let p = pane_notifies.clone();
        vec![
            cx.observe(&state, move |_, _| {
                s.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
            cx.observe(&pane, move |_, _| {
                p.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        ]
    });

    interact(cx, window, |window, cx| {
        let input = pane.read(cx).composer.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        window.input("Hello", cx);
    });
    render(cx, window);

    // Reset after initial focus + first non-empty char transition.
    cx.update(|cx| {
        *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
    });
    state_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
    pane_notifies.store(0, std::sync::atomic::Ordering::SeqCst);

    // Typing additional mid-word characters must neither deep-clone transcript nor rebuild markdown/segments.
    for ch in [" ", "w", "o", "r", "l", "d", "!"] {
        interact(cx, window, |window, cx| {
            window.input(ch, cx);
        });
        render(cx, window);
    }
    let after_typing = cx.update(|cx| *pane.read(cx).conversation.perf.borrow());
    assert_eq!(
        after_typing.transcript_clones, 0,
        "composer typing must not deep-clone the persisted transcript: {after_typing:?}"
    );
    assert_eq!(
        after_typing.segment_group_builds, 0,
        "composer typing must not re-group persisted assistant message parts: {after_typing:?}"
    );
    assert_eq!(
        after_typing.markdown_builds, 0,
        "composer typing must not rebuild MarkdownExtensions/TextView state for unchanged messages: {after_typing:?}"
    );
    assert_eq!(
        state_notifies.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "mid-word typing must not churn WorkbenchState synchronous workspace saves on every keystroke"
    );

    // Even when ChatView does re-render (e.g. toggling '/' skill popup), unchanged history stays cached.
    cx.update(|cx| {
        *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
    });
    interact(cx, window, |window, cx| {
        pane.update(cx, |pane, cx| pane.set_draft_for_test("/tag".into(), cx));
        window.render_frame(cx);
    });
    let after_forced_render = cx.update(|cx| *pane.read(cx).conversation.perf.borrow());
    assert_eq!(
        after_forced_render.transcript_clones, 0,
        "ChatView render with unchanged transcript must not clone persisted messages"
    );
    assert_eq!(
        after_forced_render.segment_group_builds, 0,
        "ChatView render with unchanged transcript must not re-group historical segments"
    );
    assert_eq!(
        after_forced_render.markdown_builds, 0,
        "ChatView render with unchanged transcript must not rebuild markdown extensions"
    );

    // Now test streaming deltas: only the single active message may rebuild segments; all 6 historical replies stay cached.
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.set_draft_for_test(String::new(), cx));
    });
    render(cx, window);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "perf-stream".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": session.id, "runId": "r-perf"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "perf-stream".into(),
                    chunk: json!({
                        "type": "TEXT_MESSAGE_CONTENT",
                        "messageId": "msg-live-perf",
                        "delta": "Chunk 0 "
                    }),
                },
                cx,
            );
        });
    });
    render(cx, window);

    cx.update(|cx| {
        *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
    });
    for n in 1..=10 {
        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "perf-stream".into(),
                        chunk: json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": "msg-live-perf",
                            "delta": format!("token-{n} ")
                        }),
                    },
                    cx,
                );
            });
        });
        render(cx, window);
    }
    let after_stream = cx.update(|cx| *pane.read(cx).conversation.perf.borrow());
    assert_eq!(
        after_stream.transcript_clones, 0,
        "streaming token deltas must not deep-clone the persisted history: {after_stream:?}"
    );
    assert!(
        after_stream.segment_group_builds <= 10,
        "streaming 10 chunks with 6 historical replies must only build segments for the 1 active live message (got {})",
        after_stream.segment_group_builds
    );
    assert_eq!(
        after_stream.markdown_builds, 0,
        "streaming prose tokens without new code/links must reuse MarkdownExtensions (got {})",
        after_stream.markdown_builds
    );
}

#[gpui_kit::test]
async fn empty_hero_renders_descriptive_starter_cards_and_integrated_composer_controls(
    cx: &mut TestAppContext,
) {
    let (window, pane, _state, app) = boot(cx);
    local_provider(&app);
    cx.update(|cx| {
        pane.update(cx, |pane, cx| pane.reload_for_test(cx));
    });
    cx.wait_for(window, UI_WAIT, |window, _| {
        window.try_find("chat-empty-state").is_some()
            && window.try_find("chat-starter-skills").is_some()
    })
    .await;
    render(cx, window);

    let skills = cx.update(|cx| pane.read(cx).filtered_skills());
    assert!(!skills.is_empty());
    let first = &skills[0];
    assert!(!first.description.is_empty());
    let starter_id = format!("chat-starter-skill-{}", chat_support::skill_key(first));

    interact(cx, window, |window, cx| {
        let hero = window.find("chat-empty-state").bounds();
        let card = window.find(starter_id.clone()).bounds();
        assert!(hero.contains(&card.center()));

        let rendered_texts = gpui_kit::base::test_support::texts(window);
        assert!(
            rendered_texts
                .iter()
                .any(|entry| entry.text().contains(&first.name)),
            "starter skill card should display skill name {:?}; painted texts: {:?}",
            first.name,
            rendered_texts.iter().map(|t| t.text()).collect::<Vec<_>>()
        );
        assert!(
            rendered_texts
                .iter()
                .any(|entry| entry.text().contains(&first.description)),
            "starter skill card should display concise description {:?}; painted texts: {:?}",
            first.description,
            rendered_texts.iter().map(|t| t.text()).collect::<Vec<_>>()
        );

        let pill = window.find("chat-composer-pill").bounds();
        let input = window
            .within("composer-editor-slot")
            .find("input-state")
            .bounds();
        let model_row = window.find("composer-bottom-bar").bounds();
        let plus = window.find("chat-plus-trigger").bounds();
        let model_trigger = window.find("chat-model-effort-trigger").bounds();
        let send = window.find("chat-send-btn").bounds();

        assert!(
            pill.contains(&model_row.center()) && pill.contains(&model_trigger.center()),
            "model/effort control row must be integrated inside composer card (#chat-composer-pill={pill:?}, model_row={model_row:?})"
        );
        assert!(
            pill.contains(&plus.center()) && pill.contains(&send.center()),
            "plus and send controls must sit inside composer card (#chat-composer-pill={pill:?})"
        );
        assert!(
            model_row.top() >= input.bottom() - px(1.0),
            "integrated control bar ({model_row:?}) must sit below textarea row ({input:?})"
        );

        assert_eq!(window.find("chat-send-btn").disabled(), Some(true));
        let editor = pane.read(cx).composer.clone();
        editor.update(cx, |input, cx| input.focus(window, cx));
        window.input("Audit tags", cx);
    });
    render(cx, window);
    interact(cx, window, |window, _cx| {
        assert_ne!(window.find("chat-send-btn").disabled(), Some(true));
    });
}

#[gpui_kit::test]
async fn code_blocks_dedupe_lang_badge_clamp_rtl_and_telemetry_skips_sub_50ms_tps(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    local_provider(&app);
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::ZhHans, cx));
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            for chunk in [
                json!({"type": "RUN_STARTED", "threadId": "conv", "runId": "r1"}),
                json!({
                    "type": "TEXT_MESSAGE_CONTENT",
                    "messageId": "code-msg",
                    "delta": "Inspecting:\n\n```flac\nmetaflac --show-sample-rate --show-bps \"01 - So What.flac\"\n# verified lossless\n```\n\nDone."
                }),
                json!({
                    "type": "RUN_FINISHED",
                    "finishReason": "stop",
                    "usage": {"promptTokens": 640, "completionTokens": 182}
                }),
            ] {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "code-run".into(),
                        chunk,
                    },
                    cx,
                );
            }
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "code-run".into(),
                    error: None,
                },
                cx,
            );
        });
    });
    render(cx, window);

    interact(cx, window, |window, cx| {
        assert_eq!(
            window.find("chat-code-lang-code-msg-0").label(),
            Some("flac")
        );
        let code_scroll = window.find("chat-code-scroll-code-msg-0").bounds();
        let painted = gpui_kit::base::test_support::texts(window);
        let code_entry = painted
            .iter()
            .find(|entry| entry.text().contains("metaflac"))
            .expect("code block line painted");
        let top_pad = code_entry.bounds().top() - code_scroll.top();
        assert!(
            top_pad <= px(16.),
            "inner TextView code block must suppress duplicate lang badge + 28px header padding (got top_pad={top_pad:?})"
        );

        let usage = window
            .find("chat-usage-code-msg")
            .label()
            .unwrap()
            .to_owned();
        assert!(
            usage.contains(" · 0 ") || usage.contains(" · 1 ") || usage.contains(" · "),
            "telemetry label must separate token count from elapsed duration with '·': {usage:?}"
        );
        assert!(
            !usage.contains("词元/秒") && !usage.contains("tok/s"),
            "sub-50ms near-zero runs must suppress absurd >1M tok/s telemetry: {usage:?}"
        );

        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });

    cx.simulate_window_resize(window, size(px(300.), px(640.)));
    render(cx, window);

    interact(cx, window, |window, _cx| {
        let md = window.find("chat-markdown-code-msg-text-0").bounds();
        let code_scroll = window.find("chat-code-scroll-code-msg-0").bounds();
        assert!(
            code_scroll.left() >= md.left() - px(1.) && code_scroll.right() <= md.right() + px(1.),
            "RTL code block scroll box {code_scroll:?} must not overflow markdown container {md:?}"
        );
        let painted = gpui_kit::base::test_support::texts(window);
        let code_entry = painted
            .iter()
            .find(|entry| entry.text().contains("metaflac"))
            .expect("code text painted");
        assert!(
            code_entry.bounds().left() >= code_scroll.left() - px(1.),
            "code block text must align LTR inside RTL scroll viewport instead of clipping on left ({:?} vs {code_scroll:?})",
            code_entry.bounds()
        );

        let usage_bounds = window.find("chat-usage-code-msg").bounds();
        let usage_label = window
            .find("chat-usage-code-msg")
            .label()
            .unwrap()
            .to_owned();
        assert!(
            !usage_label.contains("رمز/ث"),
            "Arabic sub-50ms run must suppress tok/s: {usage_label:?}"
        );
        let ar_input = painted
            .iter()
            .find(|entry| {
                usage_bounds.contains(&entry.bounds().center()) && entry.text().contains("الإدخال")
            })
            .expect("Arabic input token phrase");
        assert!(
            ar_input.text().contains("640"),
            "Arabic input label and number must stay together in one atomic span, not wrap across lines: {:?}",
            ar_input.text()
        );
    });
}

#[gpui_kit::test]
async fn history_menu_defers_above_message_list_and_aligns_trigger(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot_layout(cx, true, false);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(
                (vec!["gpt-4o-mini".into()])
                    .into_iter()
                    .map(|m: String| crate::chat::test_model_entry(m))
                    .collect(),
            ),
            options: None,
            enabled: Some(true),
            api_key: Some("test-key".into()),
        })
        .unwrap();
    let short = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-4o-mini".into()),
            title: Some("Short Topic".into()),
            worklist_id: Some(None),
        })
        .unwrap();
    let other = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-4o-mini".into()),
            title: Some("Another Topic".into()),
            worklist_id: Some(None),
        })
        .unwrap();

    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1280.), px(820.)));
        window.bounds_changed(cx);
        state.update(cx, |state, _| {
            state.note_viewport(1280.0, 820.0);
        });
        let host = chat_test_host(window, cx);
        host.update(cx, |host, cx| {
            host.dock_width = Some(px(420.0 - DOCK_CHROME_WIDTH));
            cx.notify();
        });
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.select_conversation(short.id, cx);
        });
    });
    cx.wait_for(window, UI_WAIT, |window, cx| {
        pane.read(cx).test_conversation_id() == Some(short.id)
            && !pane.read(cx).conversation.loading_latest
            && window.try_find("chat-header-history").is_some()
            && window.try_find("chat-provider-checking").is_none()
    })
    .await;

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            for chunk in [
                json!({"type": "RUN_STARTED", "threadId": short.id.to_string(), "runId": "overlap-run"}),
                json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "Checking library release years carefully"}),
                json!({"type": "TEXT_MESSAGE_CONTENT", "messageId": "overlap-msg", "delta": "Release distribution ready.\n".repeat(40)}),
                json!({"type": "RUN_FINISHED", "finishReason": "stop"}),
            ] {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "overlap-run".into(),
                        chunk,
                    },
                    cx,
                );
            }
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "overlap-run".into(),
                    error: None,
                },
                cx,
            );
        });
    });
    render(cx, window);
    cx.update(|cx| pane.update(cx, |pane, cx| pane.show_history_top_for_test(cx)));
    render(cx, window);
    cx.wait_for(window, UI_WAIT, |window, _| {
        window
            .try_find("thinking-trace-toggle-overlap-msg-activity-0")
            .is_some()
    })
    .await;

    interact(cx, window, |window, cx| {
        assert_eq!(
            window
                .find("thinking-trace-toggle-overlap-msg-activity-0")
                .expanded(),
            Some(false)
        );
        window.click("chat-header-history", cx);
    });

    interact(cx, window, |window, cx| {
        let header = window.find("chat-header").bounds();
        let trigger = window.find("chat-header-history").bounds();
        let menu = window.find("chat-history-menu").bounds();
        assert!(
            trigger.size.width < header.size.width * 0.65,
            "short conversation title trigger {trigger:?} should shrink-wrap inside header {header:?}"
        );
        assert!(
            (trigger.left() - menu.left()).abs() < px(2.0),
            "LTR history menu {menu:?} must left-align cleanly with trigger {trigger:?}"
        );

        let trace = window
            .find("thinking-trace-toggle-overlap-msg-activity-0")
            .bounds();
        let surface = window.find("chat-history-section-label").bounds();
        let inter_left = surface.left().max(trace.left()) + px(1.);
        let inter_right = surface.right().min(trace.right()) - px(1.);
        let inter_top = surface.top().max(trace.top()) + px(1.);
        let inter_bottom = surface.bottom().min(trace.bottom()) - px(1.);
        assert!(
            inter_right > inter_left && inter_bottom > inter_top,
            "history menu heading {surface:?} in {menu:?} must overlap thinking trace {trace:?} to test surface occlusion"
        );
        let overlap = gpui_kit::point(
            (inter_left + inter_right) * 0.5,
            (inter_top + inter_bottom) * 0.5,
        );
        window.click_at("chat-history-menu", overlap - menu.origin, cx);
    });

    cx.update_window(window, |_, window, _cx| {
        assert_eq!(
            window
                .find("thinking-trace-toggle-overlap-msg-activity-0")
                .expanded(),
            Some(false),
            "clicking inside chat-history-menu must be occluded and never hit the message list beneath it"
        );
        assert!(
            window.try_find("chat-history-menu").is_some(),
            "clicking a menu surface overlapping message list should not fall through to dismiss/trace"
        );
        if let Some(other_item) = window.try_find(format!("chat-history-item-{}", other.id)) {
            let item_bounds = other_item.bounds();
            let menu = window.find("chat-history-menu").bounds();
            assert!(menu.contains(&item_bounds.center()));
        }
    })
    .unwrap();

    // Long titles must still truncate cleanly without overflowing into context_budget.
    app.agent_conversation_rename(&RenameConversationParams {
        conversation_id: short.id,
        title:
            "Extremely Long Album Release Distribution Analysis Conversation Title That Truncates"
                .into(),
    })
    .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.history_open = true;
            cx.notify();
        });
    });
    render(cx, window);

    interact(cx, window, |window, cx| {
        let trigger = window.find("chat-header-history").bounds();
        let new_btn = window.find("chat-new-btn").bounds();
        assert!(
            trigger.right() <= new_btn.left() + px(1.),
            "truncated trigger {trigger:?} must stop before new chat button {new_btn:?}"
        );
        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
    });

    interact(cx, window, |window, _| {
        let dock = window.find("chat-test-dock").bounds();
        let trigger = window.find("chat-header-history").bounds();
        let menu = window.find("chat-history-menu").bounds();
        assert!(
            (trigger.right() - menu.right()).abs() < px(2.0),
            "RTL history menu {menu:?} must right-align cleanly with trigger {trigger:?}"
        );
        assert!(
            trigger.right() <= dock.right() + px(1.) && trigger.left() >= dock.left() - px(1.),
            "RTL trigger {trigger:?} must stay inside dock {dock:?}"
        );
    });
}

#[gpui_kit::test]
async fn active_model_effort_shortcut_updates_effort_without_switching_model(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "Reasoning".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry(
                "gpt-5.6-sol-pro".into(),
            )]),
            options: None,
            enabled: Some(true),
            api_key: Some("test-key".into()),
        })
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.choose_model_with_effort(
                provider.id,
                provider.kind,
                "gpt-5.6-sol-pro".into(),
                Some(ReasoningEffort::High),
                cx,
            );
        })
    });
    render(cx, window);
    interact(cx, window, |window, cx| {
        let _ = &state;
        window.click("chat-model-effort-trigger", cx);
        window.render_frame(cx);
        let popover = "Name(\"chat-model-effort-trigger\"):dropdown-popover";
        let provider_row = window.within(popover).find_by_label("Reasoning");
        let provider_row_id = provider_row.path().last().unwrap().clone();
        window.within(popover).click(provider_row_id, cx);
        window.render_frame(cx);
        let model_row = window.within("submenu").find_by_label("gpt-5.6-sol-pro");
        let model_row_id = model_row.path().last().unwrap().clone();
        window.within("submenu").click(model_row_id, cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .find(format!(
                    "chat-model-effort-item-{}-gpt-5.6-sol-pro-high",
                    provider.id
                ))
                .checked(),
            Some(true)
        );
        window.click(
            format!("chat-model-effort-item-{}-gpt-5.6-sol-pro-low", provider.id),
            cx,
        );
    });
    cx.update(|cx| {
        assert_eq!(pane.read(cx).test_model(), Some("gpt-5.6-sol-pro"));
        assert_eq!(pane.read(cx).test_effort(), Some(ReasoningEffort::Low));
    });
}

fn open_chat_without_bridges(cx: &mut TestAppContext) -> (Boot, Entity<ChatView>) {
    let boot = boot_with(
        cx,
        BootOptions {
            start_bridges: false,
            ..BootOptions::default()
        },
    );
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            if let Some(id) = state
                .workspace()
                .tabs
                .values()
                .find(|tab| tab.plugin == "chat")
                .map(|tab| tab.id.clone())
            {
                state.activate_canvas_tab(&id, cx);
            } else {
                state.set_editing_layout(true, cx);
                let _ = state.add_canvas_block("chat", cx);
                state.set_editing_layout(false, cx);
            }
        });
    });
    wait_for_element(cx, boot.window, "chat-provider-missing".into());
    let pane = cx.read(|cx| {
        let id = &boot
            .state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("active chat tab")
            .id;
        boot.view
            .read(cx)
            .mounted_view_for_test(id)
            .expect("mounted chat pane")
            .downcast()
            .expect("chat view type")
    });
    (boot, pane)
}

#[gpui_kit::test]
fn chat_reloads_catalog_on_ai_catalog_changed_event(cx: &mut TestAppContext) {
    let (boot, _) = open_chat_without_bridges(cx);
    cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "Catalog event provider".into(),
                api_url: Some("http://127.0.0.1:9/v1".into()),
                models_url: None,
                openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
                options: None,
                enabled: Some(true),
                api_key: Some("fixture-key".into()),
            })
            .unwrap();
        emit_host_event(&boot.state, HostEvent::AiCatalogChanged, cx);
    });
    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("chat-composer-pill").is_some()
        })
        .unwrap()
    });
}

#[gpui_kit::test]
fn chat_does_not_rerender_on_unrelated_shell_changes(cx: &mut TestAppContext) {
    let (boot, pane) = open_chat_without_bridges(cx);
    let (app, worklist) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.active_worklist_id().unwrap())
    });
    let provider = local_provider(&app);
    let session = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: None,
            title: Some("Scoped chat".into()),
            worklist_id: Some(Some(worklist)),
        })
        .unwrap();
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.reload_for_test(cx);
            pane.select_conversation(session.id, cx);
        });
    });
    wait_for_element(cx, boot.window, "chat-header-history".into());
    until(cx, |cx| {
        cx.read(|cx| {
            let pane = pane.read(cx);
            pane.catalog_loaded
                && !pane.conversation.loading_latest
                && pane.active_conversation().is_some()
        })
    });
    cx.run_until_parked();
    let draw = |cx: &mut TestAppContext| {
        cx.update_window(boot.window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.read(|cx| pane.read(cx).render_count_for_test())
    };
    let before = draw(cx);
    assert!(before > 0, "chat is mounted and rendered");
    assert_eq!(draw(cx), before, "idle drawing must reuse the chat pane");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_search_text("unrelated library filter", cx);
        });
    });
    assert_eq!(
        draw(cx),
        before,
        "changing the library search must not render the chat pane"
    );
}

mod workbench {
    use super::{ChatView, session_run_id};
    use gpui_kit::base::LayoutDirection;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Entity, TestAppContext, px, size};
    use rv_components::ToastTone;
    use rv_core::{
        CORE_COLUMN_IDS, ConversationIdParams, CreateConversationInput, CreateProviderInput,
        Locale, ProviderKind, ThemePreference,
    };
    use rv_plugin_api::HostEvent;
    use rv_plugin_chat::test_support::CHAT_PLUGIN;
    use rv_ui::test_support::{
        Boot, BootOptions, CompletionGate, boot, boot_with, emit_host_event, painted_under, render,
        run_tool_command, sample_track, seed_tracks, until, wait_for_element,
    };
    use rv_ui::{AppRootView, WorkbenchState};
    use std::sync::Arc;
    use std::time::Duration;

    const DATA_GIF: &str = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";

    fn seed_canvas_chat(
        state: &mut WorkbenchState,
        cx: &mut gpui_kit::Context<WorkbenchState>,
    ) -> String {
        if let Some(existing) = state.active_canvas_tab_for_plugin(CHAT_PLUGIN, cx) {
            let id = existing.id.clone();
            state.activate_canvas_tab(&id, cx);
            return id;
        }
        if let Some(tab_id) = state
            .workspace()
            .tabs
            .values()
            .find(|tab| tab.plugin == CHAT_PLUGIN)
            .map(|tab| tab.id.clone())
        {
            state.activate_canvas_tab(&tab_id, cx);
            return tab_id;
        }
        let was_editing = state.is_editing_layout();
        if !was_editing {
            state.set_editing_layout(true, cx);
        }
        let id = state
            .add_canvas_block(CHAT_PLUGIN, cx)
            .expect("mount canvas chat block");
        if !was_editing {
            state.set_editing_layout(false, cx);
        }
        id
    }

    fn free_library_space_for_chat(
        state: &mut WorkbenchState,
        cx: &mut gpui_kit::Context<WorkbenchState>,
    ) {
        state.set_editing_layout(true, cx);
        state.close_canvas_tabs_by_id(&["tab-library-main".to_owned()], cx);
        state.set_editing_layout(false, cx);
    }

    fn chat_item_scope(
        state: &Entity<WorkbenchState>,
        tab_id: &str,
        cx: &gpui_kit::App,
    ) -> gpui_kit::SharedString {
        state
            .read(cx)
            .workspace()
            .items
            .iter()
            .find(|item| item.contains_tab(tab_id))
            .map(|item| match item {
                rv_core::CanvasItem::Block { id, .. } => format!("canvas-block-{id}"),
                rv_core::CanvasItem::Group { id, .. } => format!("canvas-group-{id}"),
            })
            .expect("canvas item containing chat tab")
            .into()
    }

    fn spawn_mock_sse_reply(reply_text: &str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind sse listener");
        let addr = listener.local_addr().expect("listener addr");
        let reply_text = reply_text.to_owned();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Read, Write};
            let (mut connection, _) = listener.accept().expect("accept sse client");
            let mut reader = BufReader::new(&mut connection);
            let mut length = 0_usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("read request header") == 0 || line == "\r\n"
                {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().expect("content-length");
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).expect("read request body");
            let first = serde_json::json!({
                "id": "mock-sse",
                "object": "chat.completion.chunk",
                "model": "gpt-4o-mini",
                "created": 1,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "content": reply_text },
                    "finish_reason": serde_json::Value::Null
                }]
            });
            let stop = serde_json::json!({
                "id": "mock-sse",
                "object": "chat.completion.chunk",
                "model": "gpt-4o-mini",
                "created": 1,
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "stop"
                }]
            });
            let response = format!("data: {first}\n\ndata: {stop}\n\ndata: [DONE]\n\n");
            write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .expect("write sse response");
        });
        format!("http://{addr}/v1")
    }

    fn mounted_chat(
        view: &Entity<AppRootView>,
        state: &Entity<WorkbenchState>,
        cx: &gpui_kit::App,
    ) -> Entity<ChatView> {
        let tab = state
            .read(cx)
            .active_canvas_tab_for_plugin(CHAT_PLUGIN, cx)
            .expect("active chat tab");
        assert_eq!(tab.plugin, CHAT_PLUGIN);
        view.read(cx)
            .mounted_view_for_test(&tab.id)
            .expect("mounted chat tab")
            .downcast()
            .expect("chat plugin pane")
    }

    #[gpui_kit::test]
    fn narrow_canvas_chat_escape_dismisses_inner_surfaces_first(cx: &mut TestAppContext) {
        use gpui_kit::{EntityInputHandler, Focusable};

        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        cx.simulate_window_resize(window, size(px(860.), px(650.)));
        let conv_id = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let provider = state
                    .app()
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Local".into(),
                        api_url: Some("http://127.0.0.1:9".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: None,
                    })
                    .unwrap();
                let conversation = state
                    .app()
                    .agent_conversation_create(rv_core::CreateConversationInput {
                        provider_id: provider.id,
                        model: Some("llama3.2".into()),
                        title: Some("Conversation".into()),
                        worklist_id: Some(None),
                    })
                    .unwrap();
                seed_canvas_chat(state, cx);
                conversation.id
            })
        });
        wait_for_element(cx, window, "chat-composer-pill".into());
        let pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
        until(cx, |cx| {
            cx.read(|cx| {
                let p = pane.read(cx);
                p.catalog_loaded && p.conversations.iter().any(|c| c.id == conv_id)
            })
        });
        cx.update(|cx| pane.update(cx, |pane, cx| pane.select_conversation(conv_id, cx)));
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.activate_window();
            window.render_frame(cx);
            assert!(window.find("canvas-group-preset-classic-right").visible());
            assert!(!state.read(cx).modal_open());

            window.click("chat-header-history", cx);
            let outer_focus = window.focused(cx).unwrap();
            assert!(window.find("chat-history-menu").visible());
            window.press("escape", cx);
            assert!(window.try_find("chat-history-menu").is_none());
            assert!(window.find("canvas-group-preset-classic-right").visible());

            window.click("chat-header-history", cx);
            assert!(window.find("chat-history-menu").visible());
            outer_focus.focus(window, cx);
            window.press("escape", cx);
            assert!(window.try_find("chat-history-menu").is_none());
            assert!(
                window
                    .try_find("canvas-group-preset-classic-right")
                    .is_some(),
                "Escape must close the popover cleanly without disturbing the canvas card"
            );

            window.click("chat-more-btn", cx);
            window.render_frame(cx);
            window.click("chat-menu-rename", cx);
            window.render_frame(cx);
            window.click("chat-rename-input", cx);
            let rename = mounted_chat(&view, &state, cx).read(cx).rename.clone();
            rename.update(cx, |input, cx| {
                input.replace_and_mark_text_in_range(Some(0..1), "に", Some(0..1), window, cx);
                assert_eq!(input.marked_text_range(window, cx), Some(0..1));
            });
            window.press("escape", cx);
            assert!(window.find("chat-rename-input").visible());
            assert!(window.find("canvas-group-preset-classic-right").visible());
            assert!(
                rename
                    .update(cx, |input, cx| input.marked_text_range(window, cx))
                    .is_none()
            );
            assert!(rename.read(cx).focus_handle(cx).is_focused(window));
            window.press("escape", cx);
            assert!(window.try_find("chat-rename-input").is_none());
            assert!(window.find("canvas-group-preset-classic-right").visible());

            window.click("composer-editor-slot", cx);
            window.input("/album", cx);
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let pane = mounted_chat(&view, &state, cx);
            let selected = pane.read(cx).filtered_skills()[0].name.clone();
            assert!(window.find("chat-skill-popover").visible());
            let composer = window.focused(cx).unwrap();
            window.press("tab", cx);
            assert!(composer.is_focused(window));
            assert!(window.find("canvas-group-preset-classic-right").visible());
            assert!(window.try_find("chat-skill-popover").is_none());
            assert_eq!(pane.read(cx).test_skills(), [selected]);
            assert_eq!(pane.read(cx).test_draft(), "");
            window.input("/", cx);
        })
        .unwrap();
        let input = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find("chat-skill-popover").visible());
                window.press("escape", cx);
                assert!(window.try_find("chat-skill-popover").is_none());
                assert!(window.find("canvas-group-preset-classic-right").visible());
                window.press("backspace", cx);
                window.input("abc", cx);
                window.press("backspace", cx);
                assert_eq!(
                    window
                        .within("composer-editor-slot")
                        .find("input-state")
                        .value(),
                    Some("ab")
                );

                let input = mounted_chat(&view, &state, cx).read(cx).composer.clone();
                input.update(cx, |input, cx| {
                    input.replace_and_mark_text_in_range(Some(0..2), "に", Some(0..1), window, cx);
                    assert_eq!(input.marked_text_range(window, cx), Some(0..1));
                });
                input
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            window.press("tab", cx);
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
            assert_eq!(
                input.update(cx, |input, cx| input.marked_text_range(window, cx)),
                Some(0..1)
            );
            window.press("escape", cx);
            assert!(window.find("canvas-group-preset-classic-right").visible());
            assert!(
                input
                    .update(cx, |input, cx| input.marked_text_range(window, cx))
                    .is_none()
            );

            assert!(input.read(cx).focus_handle(cx).is_focused(window));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn async_written_track_locate_finishes_in_the_real_workbench(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (source, target, track) = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let source = state.active_worklist_id().unwrap();
                let target = state
                    .create_worklist_now(Some("Locate target".into()), None, cx)
                    .unwrap()
                    .id;
                let report = state
                    .app()
                    .repo()
                    .upsert_tracks(&[sample_track(1, "Located")])
                    .unwrap();
                let track = *report.track_ids_by_key.values().next().unwrap();
                state
                    .app()
                    .repo()
                    .add_tracks_to_worklist(target, &[track])
                    .unwrap();
                state.select_worklist(source, cx);
                seed_canvas_chat(state, cx);
                (source, target, track)
            })
        });
        wait_for_element(cx, window, "chat-provider-missing".into());
        let pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        let (gate, mut held) = CompletionGate::new();
        let previous = cx.update(|cx| {
            state.update(cx, |state, _| {
                state.gate_track_reload_for_test(gate);
                state.pending_locate_revision()
            })
        });
        cx.update(|cx| pane.update(cx, |pane, cx| pane.locate_written_track(track, cx)));
        until(cx, |_| held.reached());
        cx.update(|cx| {
            let workbench = state.read(cx);
            assert!(workbench.tracks_loading());
            assert_eq!(workbench.active_worklist_id(), Some(source));
            assert_eq!(workbench.pending_locate_revision(), previous);
            assert_eq!(pane.read(cx).locating_track_id(), Some(track));
            assert!(
                !workbench
                    .toasts()
                    .iter()
                    .any(|toast| toast.tone == ToastTone::Ok)
            );
        });
        held.release(cx);
        until(cx, |cx| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                state.read(cx).active_track_id() == Some(track)
                    && window
                        .try_find(format!("track-row-{track}"))
                        .is_some_and(|row| row.focused() == Some(true))
            })
            .unwrap()
        });
        cx.update(|cx| {
            let workbench = state.read(cx);
            assert_eq!(workbench.active_worklist_id(), Some(target));
            assert_eq!(workbench.pending_locate_revision(), previous + 1);
            assert_eq!(workbench.selected_track_ids(), [track]);
            assert_eq!(workbench.peek_pending_locate_track_id(), None);
            assert_eq!(pane.read(cx).locating_track_id(), None);
            assert!(
                workbench
                    .toasts()
                    .iter()
                    .any(|toast| toast.tone == ToastTone::Ok
                        && toast.message == workbench.t("agent.write.locateToast"))
            );
            assert_eq!(mounted_chat(&view, &state, cx), pane);
        });
    }

    #[gpui_kit::test]
    fn idle_workbench_with_markdown_chat_and_table_settles(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (app, conv_id) = cx.update(|cx| {
            let result = state.update(cx, |state, cx| {
                let app = state.app().clone();
            let mut tracks = Vec::new();
            for index in 1..=12 {
                let mut track = sample_track(index, &format!("Settle Track {index}"));
                track.artist = Some(format!("Artist {index}"));
                track.album = Some(format!("Album {index}"));
                tracks.push(track);
            }
            let report = app.repo().upsert_tracks(&tracks).unwrap();
            let ids = tracks
                .iter()
                .map(|track| report.track_ids_by_key[&track.track_key])
                .collect::<Vec<_>>();
            let worklist = state.active_worklist_id().unwrap();
            state.add_tracks_to_worklist_now(worklist, ids, cx);

            let provider = app
                .providers_create(rv_core::CreateProviderInput {
            kind: rv_core::ProviderKind::Openai,
            name: "Settle Provider".into(),
            api_url: Some("http://127.0.0.1:9/v1".into()),
            models_url: None,
            openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
            models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
            options: None,
            enabled: Some(true),
            api_key: Some("fixture-key".into()),
        })
                .unwrap();
            let conversation = app
                .agent_conversation_create(rv_core::CreateConversationInput {
                    provider_id: provider.id,
                    model: None,
                    title: Some("Settle Thread".into()),
                    worklist_id: Some(Some(worklist)),
                })
                .unwrap();
            let messages = vec![
                rv_ai::StoredMessage {
                    role: "user".into(),
                    content: serde_json::Value::String("Inspect the library".into()),
                    id: Some("settle-user-1".into()),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    thinking: None,
                    block_order: None,
                    error: None,
                    mid_conversation_change: None,
                    metadata: None,
                    structured_output: None,
                    created_at: None,
                },
                rv_ai::StoredMessage {
                    role: "assistant".into(),
                    content: serde_json::Value::String(
                        "Found tracks in [library](https://example.com/lib).\n\n```rust\nfn main() {}\n```"
                            .into(),
                    ),
                    id: Some("settle-asst-1".into()),
                    name: None,
                    tool_call_id: None,
                    tool_calls: None,
                    thinking: None,
                    block_order: None,
                    error: None,
                    mid_conversation_change: None,
                    metadata: None,
                    structured_output: None,
                    created_at: None,
                },
            ];
            app.persistence()
                .save_stored_messages(conversation.id, &messages)
                .unwrap();
            seed_canvas_chat(state, cx);
            (app, conversation.id)
            });
            emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
            result
        });
        let _ = &app;
        wait_for_element(cx, window, "chat-composer-pill".into());
        let pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.reload_for_test(cx);
                pane.select_conversation(conv_id, cx);
            });
        });
        wait_for_element(cx, window, "agent-message-assistant-1".into());
        render(cx, window);
        cx.run_until_parked();
        render(cx, window);

        let state_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let view_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pane_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _subs = cx.update(|cx| {
            let state_counter = state_notifies.clone();
            let view_counter = view_notifies.clone();
            let pane_counter = pane_notifies.clone();
            vec![
                cx.observe(&state, move |_, _| {
                    state_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
                cx.observe(&view, move |_, _| {
                    view_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
                cx.observe(&pane, move |_, _| {
                    pane_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }),
            ]
        });

        state_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
        view_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
        pane_notifies.store(0, std::sync::atomic::Ordering::SeqCst);
        render(cx, window);
        cx.run_until_parked();

        assert_eq!(
            state_notifies.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "idle redraw must not re-notify WorkbenchState"
        );
        assert_eq!(
            view_notifies.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "idle redraw must not re-notify AppRootView"
        );
        assert_eq!(
            pane_notifies.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "idle redraw must not re-notify ChatView"
        );
    }

    #[gpui_kit::test]
    fn zh_cn_light_wide_table_with_chat_in_right_dock_geometry(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot_with(
            cx,
            BootOptions {
                start_bridges: true,
                size: size(px(1440.), px(900.)),
            },
        );
        let row_ids = cx.update(|cx| {
            let result = state.update(cx, |state, cx| {
                let app = state.app().clone();
                state.set_locale(Locale::ZhHans, cx);
                state.set_theme(ThemePreference::Light, cx);
                let mut columns = CORE_COLUMN_IDS.to_vec();
                columns.extend(rv_core::OPTIONAL_COLUMN_IDS.iter().take(6).copied());
                assert_eq!(columns.len(), 12);
                state.set_visible_columns(columns, cx);
                state.set_auto_size_columns(false, cx);

                let _provider = app
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Geometry Provider".into(),
                        api_url: Some("http://127.0.0.1:9/v1".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: Some("fixture-key".into()),
                    })
                    .unwrap();

                crate::chat::install_test_user_skill(
                    &app,
                    "library-audit",
                    "Audit long中文标题测试描述内容不换行裁剪验证",
                    "Body.",
                );

                let mut tracks = Vec::new();
                for index in 1..=24 {
                    let mut track = sample_track(
                        index,
                        &format!("超长中文歌曲标题_{index}_无损母带版本测试文本_宽列表验证"),
                    );
                    track.artist = Some(format!("测试艺术家名称_{index}_多字不换行"));
                    track.album = Some(format!("测试专辑名称_{index}_超长元数据裁剪"));
                    track.has_cover = true;
                    track.writable = index % 4 != 0;
                    track.scan_error = (index % 7 == 0).then(|| "scan failed".into());
                    if index % 3 == 0 {
                        track.cue_path = Some(format!("/music/album_{index}.cue"));
                    }
                    tracks.push(track);
                }
                let report = app.repo().upsert_tracks(&tracks).unwrap();
                let ids = tracks
                    .iter()
                    .map(|track| report.track_ids_by_key[&track.track_key])
                    .collect::<Vec<_>>();
                let worklist = state.active_worklist_id().unwrap();
                state.add_tracks_to_worklist_now(worklist, ids.clone(), cx);

                seed_canvas_chat(state, cx);
                ids
            });
            emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
            result
        });

        wait_for_element(cx, window, "chat-composer-pill".into());
        let pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
        until(cx, |cx| {
            cx.update(|cx| !pane.read(cx).filtered_skills().is_empty())
        });
        cx.update_window(window, |_, window, cx| {
            window.click("composer-editor-slot", cx);
            window.input("/", cx);
            window.render_frame(cx);
        })
        .unwrap();
        wait_for_element(cx, window, "chat-skill-popover".into());
        cx.run_until_parked();
        render(cx, window);

        cx.update_window(window, |_, window, cx| {
            let viewport = window.viewport_size();
            let library = window.find("canvas-block-preset-classic-library").bounds();
            let right = window.find("canvas-group-preset-classic-right").bounds();
            let table = window.find("library-track-table").bounds();
            let player = window.find("canvas-block-preset-classic-player").bounds();
            assert!(
                library.right() <= right.left() + px(1.0),
                "library block ({:?}) overlapped right chat group ({:?})",
                library,
                right
            );
            assert!(
                table.left() >= library.left() - px(1.0)
                    && table.right() <= library.right() + px(1.0),
                "table ({:?}) escaped library block ({:?})",
                table,
                library
            );
            assert!(
                table.bottom() <= player.top() + px(1.0),
                "table ({:?}) overlapped player block ({:?})",
                table,
                player
            );
            assert!(
                player.bottom() <= viewport.height + px(1.0),
                "player block ({:?}) overflowed viewport ({:?})",
                player,
                viewport
            );

            let columns = state.read(cx).visible_columns();
            for column in columns {
                if let Some(header) = window.try_find(format!("col-header-{}", column.as_str()))
                    && header.bounds().size.height > px(0.)
                {
                    assert!(
                        header.bounds().size.height
                            <= px(rv_core::TRACK_HEADER_HEIGHT as f32 + 1.0),
                        "header {} wrapped vertically: {:?}",
                        column.as_str(),
                        header.bounds()
                    );
                }
            }
            for id in &row_ids {
                if let Some(row) = window.try_find(format!("track-row-{id}"))
                    && row.bounds().size.height > px(0.)
                {
                    assert!(
                        row.bounds().size.height <= px(rv_core::TRACK_ROW_HEIGHT as f32 + 1.0),
                        "track row {id} exceeded row height: {:?}",
                        row.bounds()
                    );
                }
                if let Some(format) = window.try_find(format!("format-{id}"))
                    && format.bounds().size.height > px(0.)
                {
                    assert!(
                        format.bounds().size.height <= px(20.0),
                        "format pill {id} wrapped vertically: {:?}",
                        format.bounds()
                    );
                }
            }

            let popover = window.find("chat-skill-popover").bounds();
            assert!(
                popover.left() >= px(0.)
                    && popover.top() >= px(0.)
                    && popover.right() <= viewport.width + px(1.0)
                    && popover.bottom() <= viewport.height + px(1.0),
                "popover ({:?}) escaped viewport ({:?})",
                popover,
                viewport
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn focus_hygiene_scoped_queries_and_virtual_clock_waits(cx: &mut TestAppContext) {
        use gpui_kit::test::TestAppContextExt;

        let Boot {
            window,
            view,
            state,
        } = boot_with(
            cx,
            BootOptions {
                start_bridges: false,
                ..Default::default()
            },
        );
        let ids = seed_tracks(&state, cx);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.select_tracks(vec![ids[0], ids[1]], cx);
                state.create_worklist_now(Some("Lossless Archive".into()), None, cx);
            });
        });
        until(cx, |cx| {
            render(cx, window);
            cx.update_window(window, |_, window, _| {
                window
                    .within("worklist-tabs-bar")
                    .find_all_by_role(gpui_kit::Role::Tab)
                    .len()
                    >= 2
            })
            .unwrap()
        });
        render(cx, window);

        // Scoped queries (`within`) + `TestQueryExt` (`elements`, `find_by_label`, `find_all_by_role`).
        cx.update_window(window, |_, window, _| {
            let cmd_label = rv_i18n::t(Locale::EnUs, "shell.commandCenter.placeholder");
            let titlebar_elements = window.within("top-titlebar").elements();
            assert!(!titlebar_elements.is_empty());
            let titlebar_buttons = window
                .within("top-titlebar")
                .find_all_by_role(gpui_kit::Role::Button);
            assert!(
                !titlebar_buttons.is_empty(),
                "expected the command center trigger in Normal Mode, got {}",
                titlebar_buttons.len()
            );
            assert!(
                window.try_find("titlebar-edit-layout").is_none(),
                "Normal Mode must not render an Edit Layout titlebar trigger"
            );
            let cmd_matches = window.within("top-titlebar").find_all_by_label(cmd_label);
            assert_eq!(cmd_matches.len(), 2);
            assert!(cmd_matches.iter().all(|el| el.visible()));

            assert!(window.try_find("worklist-create").is_none());
            let second_tab = window
                .within("worklist-tabs-bar")
                .find_by_label("Lossless Archive");
            assert!(second_tab.visible());

            let tabs = window
                .within("worklist-tabs-bar")
                .find_all_by_role(gpui_kit::Role::Tab);
            assert!(tabs.len() >= 2);

            let sliders = window
                .within("player-root")
                .find_all_by_role(gpui_kit::Role::Slider);
            assert_eq!(sliders.len(), 2);

            let table_in_scope = window.within("library-scope").find("library-track-table");
            assert!(table_in_scope.visible());

            // `capture_ui_tree` inspects `elem.focused()` on every observed element,
            // panicking immediately if any element missed `.test_support()` before `.track_focus()`.
            let tree = rv_ui::ui_tree_audit::capture_ui_tree(window);
            assert!(!tree.nodes.is_empty());
        })
        .unwrap();

        // Exercise pure GPUI deferred focus transition via `TestAppContextExt::wait_for` (virtual clock, no thread::sleep).
        cx.update_window(window, |_, window, cx| {
            window
                .within("top-titlebar")
                .click("command-center-trigger", cx);
            let tree = rv_ui::ui_tree_audit::capture_ui_tree(window);
            assert!(tree.find_element("command-center-popover").is_some());
            window.press("escape", cx);
        })
        .unwrap();
        cx.wait_for(window, Duration::from_millis(500), |window, _| {
            window.try_find("command-center-popover").is_none()
        })
        .await;

        // Verify focus-binding hygiene across worklist menu, clear dialog, import dialog, settings + MCP import,
        // right chat dock + rename form, narrow right drawer, quit guard, and fallback image viewer.
        let active_wl = cx.update(|cx| state.read(cx).active_worklist_id().unwrap());
        cx.update_window(window, |_, window, cx| {
            window
                .within("worklist-tabs-bar")
                .right_click(format!("worklist-tab-{active_wl}"), cx);
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            window.press("escape", cx);
        })
        .unwrap();

        cx.update_window(window, |_, window, cx| {
            window
                .within("worklist-tabs-bar")
                .right_click(format!("worklist-tab-{active_wl}"), cx);
            window.render_frame(cx);
            window
                .within("worklist-actions-surface")
                .click("menu-worklist-rename", cx);
            window.render_frame(cx);
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_import_dialog(rv_ui::state::ImportDialogMode::Folder, cx);
            });
        });
        cx.wait_for(window, Duration::from_millis(500), |window, _| {
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            window.try_find("import-dialog").is_some()
        })
        .await;
        cx.update(|cx| state.update(cx, WorkbenchState::close_import_dialog));

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_settings(
                    rv_ui::state::SettingsTab::Plugin {
                        plugin: "chat",
                        page: "mcp",
                    },
                    cx,
                );
            });
        });
        cx.wait_for(window, Duration::from_millis(500), |window, _| {
            window.try_find("settings-dialog").is_some()
        })
        .await;
        cx.update_window(window, |_, window, cx| {
            window
                .within("settings-dialog")
                .click("mcp-primary-add", cx);
            window.render_frame(cx);
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
        })
        .unwrap();
        cx.update(|cx| state.update(cx, WorkbenchState::close_settings));

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let provider = state
                    .app()
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Hygiene Provider".into(),
                        api_url: Some("http://127.0.0.1:9/v1".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: Some("sk-hygiene".into()),
                    })
                    .unwrap();
                let conv = state
                    .app()
                    .agent_conversation_create(rv_core::CreateConversationInput {
                        provider_id: provider.id,
                        model: None,
                        title: Some("Focus Hygiene Chat".into()),
                        worklist_id: None,
                    })
                    .unwrap();
                seed_canvas_chat(state, cx);
                conv.id
            })
        });
        render(cx, window);
        let chat_pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.seed_catalog_sync(cx);
                pane.rename_open = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, _| {
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            assert!(window.try_find("chat-rename-form").is_some());
        })
        .unwrap();
        cx.update(|cx| {
            chat_pane.update(cx, |pane, cx| {
                pane.rename_open = false;
                cx.notify();
            });
        });

        // Resize narrow to verify canvas focus scopes stay clean, then verify image-viewer focus scope.
        cx.simulate_window_resize(window, size(px(860.), px(640.)));
        cx.update(|cx| state.update(cx, |state, _| state.note_viewport(860.0, 640.0)));
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            assert!(
                window
                    .try_find("canvas-group-preset-classic-right")
                    .is_some()
            );
        })
        .unwrap();

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.open_image_viewer(DATA_GIF.into(), "Cover".into(), None, cx);
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            let _ = rv_ui::ui_tree_audit::capture_ui_tree(window);
            assert!(window.try_find("image-viewer").is_some());
        })
        .unwrap();
        cx.update(|cx| state.update(cx, WorkbenchState::close_image_viewer));
    }

    #[gpui_kit::test]
    fn deterministic_sized_image_source_layout_for_markdown(cx: &mut TestAppContext) {
        use gpui_kit::base::test_support::sized_image_source;
        use serde_json::json;

        let Boot {
            window,
            view,
            state,
        } = boot_with(
            cx,
            BootOptions {
                start_bridges: false,
                ..Default::default()
            },
        );
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let _ = state
                    .app()
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Image Source Provider".into(),
                        api_url: Some("http://127.0.0.1:9/v1".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("gpt-4o".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: Some("sk-img".into()),
                    })
                    .unwrap();
                seed_canvas_chat(state, cx);
            });
            emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
        });
        render(cx, window);
        let pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.set_markdown_image_source(sized_image_source(220, 48), cx);
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "img-stream".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": "t1", "runId": "r1"}),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "img-stream".into(),
                    chunk: json!({
                        "type": "TEXT_MESSAGE_CONTENT",
                        "messageId": "img-msg",
                        "delta": "Spectrogram preview:\n\n![Spectrogram](https://example.invalid/spec.png)\n\nTrue-peak -0.4 dBFS."
                    }),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "img-stream".into(),
                    chunk: json!({"type": "RUN_FINISHED", "finishReason": "stop"}),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::End {
                    stream_id: "img-stream".into(),
                    error: None,
                },
                cx,
            );
        });
    });
        render(cx, window);
        let compact_height = cx
            .update_window(window, |_, window, _| {
                window
                    .find("agent-message-assistant-0")
                    .bounds()
                    .size
                    .height
                    .as_f32()
            })
            .unwrap();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.set_markdown_image_source(sized_image_source(220, 208), cx);
            });
        });
        render(cx, window);
        let tall_height = cx
            .update_window(window, |_, window, _| {
                window
                    .find("agent-message-assistant-0")
                    .bounds()
                    .size
                    .height
                    .as_f32()
            })
            .unwrap();
        assert!(
            tall_height - compact_height >= 140.0,
            "expected synchronous height delta >= 140px from sized_image_source, got compact={compact_height} tall={tall_height}"
        );
    }

    #[gpui_kit::test]
    fn ui_layout_invariants_across_ltr_cjk_rtl_and_window_sizes(cx: &mut TestAppContext) {
        use rv_ui::ui_tree_audit::{
            assert_children_not_clipped, assert_no_unexpected_text_overlap,
            assert_subtree_contained, assert_visible_not_clipped, assert_within_viewport,
        };
        use serde_json::json;

        let Boot {
            window,
            view,
            state,
        } = boot_with(
            cx,
            BootOptions {
                start_bridges: false,
                size: size(px(1280.), px(820.)),
            },
        );
        let ids = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let app = state.app().clone();
                let _ = app
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Studio AI".into(),
                        api_url: Some("http://127.0.0.1:9/v1".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("gpt-4o".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: Some("sk-test".into()),
                    })
                    .unwrap();
                let _ = app
                    .mcp_create(rv_core::CreateMcpServerInput {
                        name: "MusicBrainz MCP".into(),
                        url: "http://127.0.0.1:9/mcp".into(),
                        enabled: Some(false),
                        tool_policy: None,
                        auth_kind: Some(rv_core::McpAuthKind::None),
                        client_id: None,
                        allow_insecure_http: Some(true),
                        proxy_override: None,
                        secret: None,
                    })
                    .unwrap();

                let mut t1 = sample_track(1, "Kind of Blue (24-bit Remaster)");
                t1.artist = Some("Miles Davis".into());
                t1.album = Some("Kind of Blue".into());
                let mut t2 = sample_track(2, "夜曲 · Nocturne Op. 9 No. 2");
                t2.artist = Some("肖邦 / Frédéric Chopin".into());
                t2.album = Some("古典精选集".into());
                let mut t3 = sample_track(3, "ليلة طرب أصيلة");
                t3.artist = Some("فيروز".into());
                t3.album = Some("مختارات شرقية".into());

                let report = app.repo().upsert_tracks(&[t1, t2, t3]).unwrap();
                let ids = ["track-1", "track-2", "track-3"]
                    .into_iter()
                    .map(|key| report.track_ids_by_key[key])
                    .collect::<Vec<_>>();
                let wl = state.active_worklist_id().unwrap();
                state.add_tracks_to_worklist_now(wl, ids.clone(), cx);
                state.create_worklist_now(Some("Transcode Staging".into()), None, cx);
                state.select_worklist(wl, cx);
                state.select_tracks(vec![ids[0], ids[1]], cx);

                let playing_row = state.tracks_page().rows.first().cloned();
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = rv_audio::PlayerStatus::Playing;
                snap.track_id = Some(ids[0]);
                snap.duration = 224.0;
                snap.current_time = 86.0;
                snap.volume = 0.82;
                state.set_playback_preview(snap, playing_row, cx);

                seed_canvas_chat(state, cx);
                run_tool_command(state, "properties", "edit", vec![ids[0]], cx);
                ids
            })
        });
        let _ = &ids;
        render(cx, window);

        let chat_pane = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
        chat_pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "inv-chat".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": "inv", "runId": "r1"}),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "inv-chat".into(),
                    chunk: json!({
                        "type": "TEXT_MESSAGE_CONTENT",
                        "messageId": "inv-msg",
                        "delta": "Audited 3 lossless tracks (`FLAC 96kHz/24-bit`) — 采样率与标签一致，لا توجد تعارضات."
                    }),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::Chunk {
                    stream_id: "inv-chat".into(),
                    chunk: json!({
                        "type": "RUN_FINISHED",
                        "finishReason": "stop",
                        "usage": {
                            "promptTokens": 640,
                            "completionTokens": 182,
                            "completionTokensDetails": {"reasoningTokens": 24}
                        }
                    }),
                },
                cx,
            );
            pane.inject_wire(
                rv_core::AgentStreamWireEvent::End {
                    stream_id: "inv-chat".into(),
                    error: None,
                },
                cx,
            );
        });
    });

        for (win_w, win_h) in [(1280.0_f32, 820.0_f32), (900.0_f32, 640.0_f32)] {
            cx.simulate_window_resize(window, size(px(win_w), px(win_h)));
            cx.update(|cx| {
                state.update(cx, |state, cx| {
                    state.note_viewport(f64::from(win_w), f64::from(win_h));
                    cx.notify();
                });
            });

            for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
                cx.update(|cx| {
                    state.update(cx, |state, cx| {
                        state.close_settings(cx);
                        state.set_locale(locale, cx);
                    });
                });
                render(cx, window);

                cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let expected_dir = if locale == Locale::Ar {
                    LayoutDirection::Rtl
                } else {
                    LayoutDirection::Ltr
                };
                assert_eq!(LayoutDirection::global(cx), expected_dir);

                assert_within_viewport(
                    window,
                    &[
                        "top-titlebar",
                        "worklist-tabs-bar",
                        "library-track-table",
                        "player-root",
                        "canvas-group-preset-classic-right",
                    ],
                );
                assert_visible_not_clipped(
                    window,
                    &[
                        "top-titlebar",
                        "command-center-trigger",
                        "worklist-tabs-bar",
                        "player-root",
                        "player-previous",
                        "player-play-pause",
                        "player-stop",
                        "player-next",
                        "playback-mode-trigger",
                        "player-progress",
                        "player-mute",
                        "player-volume",
                    ],
                );
                assert_children_not_clipped(
                    window,
                    "top-titlebar",
                    &["command-center-trigger"],
                );
                // Edit Layout is menu-only now: Normal Mode renders no entry button.
                assert!(
                    window.try_find("titlebar-edit-layout").is_none(),
                    "Normal Mode must not render an Edit Layout titlebar button (locale={locale:?})"
                );
                // Edit Mode keeps the centered ⌘K and parks its action buttons unclipped.
                state.update(cx, |state, cx| state.set_editing_layout(true, cx));
                window.render_frame(cx);
                window.render_frame(cx);
                assert!(window.try_find("titlebar-edit-layout").is_none());
                assert_within_viewport(
                    window,
                    &[
                        "command-center-trigger",
                        "titlebar-add-block",
                        "titlebar-finish-editing",
                    ],
                );
                assert_visible_not_clipped(
                    window,
                    &[
                        "command-center-trigger",
                        "titlebar-add-block",
                        "titlebar-finish-editing",
                    ],
                );
                assert_children_not_clipped(
                    window,
                    "top-titlebar",
                    &[
                        "command-center-trigger",
                        "titlebar-add-block",
                        "titlebar-finish-editing",
                    ],
                );
                state.update(cx, |state, cx| state.set_editing_layout(false, cx));
                window.render_frame(cx);
                assert_children_not_clipped(
                    window,
                    "player-root",
                    &[
                        "player-previous",
                        "player-play-pause",
                        "player-stop",
                        "player-next",
                        "playback-mode-trigger",
                        "player-progress",
                        "player-mute",
                        "player-volume",
                    ],
                );

                // Verify RTL vs LTR horizontal geometry in the titlebar.
                let cmd_x = window.find("command-trigger").bounds().center().x;
                let trailing_x = window.find("titlebar-trailing").bounds().center().x;
                if locale == Locale::Ar {
                    assert!(
                        trailing_x < cmd_x,
                        "RTL titlebar trailing controls ({trailing_x:?}) must sit left of command trigger ({cmd_x:?})"
                    );
                } else {
                    assert!(
                        trailing_x > cmd_x,
                        "LTR titlebar trailing controls ({trailing_x:?}) must sit right of command trigger ({cmd_x:?})"
                    );
                }

                // AI chat surface inside canvas-group-preset-classic-right.
                assert!(window.find("chat-composer-pill").visible());
                assert!(window.find("agent-message-assistant-0").visible());
                assert!(window.find("chat-usage-inv-msg").visible());
                assert_subtree_contained(window, "top-titlebar");
                assert_subtree_contained(window, "player-root");
                assert_subtree_contained(window, "agent-message-assistant-0");
                assert_no_unexpected_text_overlap(window, None);
            })
            .unwrap();

                // Audit Settings dialog across sections for this (window_size, locale).
                for tab in [
                    rv_ui::state::SettingsTab::Appearance,
                    rv_ui::state::SettingsTab::PlaybackControl,
                    rv_ui::state::SettingsTab::Decoding,
                    rv_ui::state::SettingsTab::OutputDevice,
                    rv_ui::state::SettingsTab::Proxy,
                    rv_ui::state::SettingsTab::About,
                    rv_ui::state::SettingsTab::Plugin {
                        plugin: "chat",
                        page: "providers",
                    },
                    rv_ui::state::SettingsTab::Plugin {
                        plugin: "chat",
                        page: "skills",
                    },
                    rv_ui::state::SettingsTab::Plugin {
                        plugin: "chat",
                        page: "mcp",
                    },
                ] {
                    cx.update(|cx| {
                        state.update(cx, |state, cx| state.open_settings(tab, cx));
                    });
                    render(cx, window);
                    cx.update_window(window, |_, window, cx| {
                        window.render_frame(cx);
                        assert_within_viewport(window, &["settings-dialog"]);
                        assert_visible_not_clipped(window, &["settings-dialog", "settings-close"]);
                        assert_subtree_contained(window, "settings-dialog");
                        match tab {
                            rv_ui::state::SettingsTab::Plugin {
                                plugin: "chat",
                                page: "providers",
                            } => {
                                assert_visible_not_clipped(
                                    window,
                                    &["providers-list", "providers-primary-add"],
                                );
                                assert_subtree_contained(window, "providers-list");
                            }
                            rv_ui::state::SettingsTab::Plugin {
                                plugin: "chat",
                                page: "skills",
                            } => {
                                assert_visible_not_clipped(window, &["skills-list"]);
                                assert!(window.find("skills-primary-add").visible());
                                assert_within_viewport(window, &["skills-primary-add"]);
                                assert_subtree_contained(window, "skills-list");
                            }
                            rv_ui::state::SettingsTab::Plugin {
                                plugin: "chat",
                                page: "mcp",
                            } => {
                                assert_visible_not_clipped(window, &["mcp-list"]);
                                assert!(window.find("mcp-primary-add").visible());
                                assert_within_viewport(window, &["mcp-primary-add"]);
                                assert_subtree_contained(window, "mcp-list");
                            }
                            _ => {}
                        }
                        assert_no_unexpected_text_overlap(window, Some("settings-dialog-scrim"));
                    })
                    .unwrap();
                }
                cx.update(|cx| state.update(cx, WorkbenchState::close_settings));
            }
        }
    }

    #[gpui_kit::test]
    fn selection_slice_updates_table_footer_and_chat_without_state_notify(cx: &mut TestAppContext) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let ids = seed_tracks(&state, cx);

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state
                    .app()
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "Selection Slice Provider".into(),
                        api_url: Some("http://127.0.0.1:9/v1".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: Some("fixture-key".into()),
                    })
                    .unwrap();
                seed_canvas_chat(state, cx);
            });
            emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
        });
        render(cx, window);
        wait_for_element(cx, window, "chat-composer-pill".into());

        let chat = cx.update(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
            chat.update(cx, |pane, cx| {
                pane.attach_selected_tracks = true;
                cx.notify();
            });
        });
        render(cx, window);

        let state_notifies = Arc::new(AtomicUsize::new(0));
        let _state_sub = cx.update(|cx| {
            let sc = state_notifies.clone();
            cx.observe(&state, move |_, _| {
                sc.fetch_add(1, Ordering::SeqCst);
            })
        });
        state_notifies.store(0, Ordering::SeqCst);

        // Selecting 2 tracks notifies only TrackSelectionSlice; table, footer, and chat must update.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.select_tracks(vec![ids[1], ids[2]], cx);
            });
        });
        assert_eq!(
            state_notifies.load(Ordering::SeqCst),
            0,
            "select_tracks must not notify WorkbenchState"
        );
        render(cx, window);

        cx.update_window(window, |_, window, _| {
            assert_eq!(
                window.find(format!("track-row-{}", ids[0])).selected(),
                Some(false)
            );
            assert_eq!(
                window.find(format!("track-row-{}", ids[1])).selected(),
                Some(true)
            );
            assert_eq!(
                window.find(format!("track-row-{}", ids[2])).selected(),
                Some(true)
            );
            assert!(window.find("chat-tracks-chip").visible());
            assert!(
                window
                    .find("chat-tracks-chip")
                    .label()
                    .is_some_and(|label| label.contains('2'))
            );
        })
        .unwrap();
        assert_eq!(
            cx.update(|cx| chat.update(cx, |pane, cx| pane.selected_track_count(cx))),
            2
        );

        // Selecting one track updates the chat selection chip.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.select_tracks(vec![ids[0]], cx);
            });
        });
        assert_eq!(state_notifies.load(Ordering::SeqCst), 0);
        render(cx, window);

        cx.update_window(window, |_, window, _| {
            assert_eq!(
                window.find(format!("track-row-{}", ids[0])).selected(),
                Some(true)
            );
            assert_eq!(
                window.find(format!("track-row-{}", ids[1])).selected(),
                Some(false)
            );
            assert!(
                window
                    .find("chat-tracks-chip")
                    .label()
                    .is_some_and(|label| label.contains('1'))
            );
        })
        .unwrap();
        assert_eq!(
            cx.update(|cx| chat.update(cx, |pane, cx| pane.selected_track_count(cx))),
            1
        );
    }

    #[gpui_kit::test]
    fn closing_streaming_chat_tab_cancels_stream_immediately_without_confirmation(
        cx: &mut TestAppContext,
    ) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (chat_tab, other_tab, conv_id) = cx.update(|cx| {
            state.update(cx, |state, cx| {
                let provider = state
                    .app()
                    .providers_create(rv_core::CreateProviderInput {
                        kind: rv_core::ProviderKind::Openai,
                        name: "StreamClose".into(),
                        api_url: Some("http://127.0.0.1:9".into()),
                        models_url: None,
                        openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                        models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                        options: None,
                        enabled: Some(true),
                        api_key: None,
                    })
                    .unwrap();
                let conversation = state
                    .app()
                    .agent_conversation_create(rv_core::CreateConversationInput {
                        provider_id: provider.id,
                        model: Some("llama3.2".into()),
                        title: Some("Streaming".into()),
                        worklist_id: Some(None),
                    })
                    .unwrap();
                let chat_tab = seed_canvas_chat(state, cx);
                (chat_tab, "tab-lyrics-live".to_owned(), conversation.id)
            })
        });
        wait_for_element(cx, window, "chat-composer-pill".into());
        let chat = cx.read(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| chat.update(cx, |pane, cx| pane.reload_for_test(cx)));
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = chat.read(cx);
                pane.catalog_loaded
                    && pane.effective_provider().is_some()
                    && pane.conversations.iter().any(|c| c.id == conv_id)
            })
        });
        cx.update(|cx| chat.update(cx, |pane, cx| pane.select_conversation(conv_id, cx)));
        render(cx, window);
        let (release, gate) = tokio::sync::oneshot::channel();
        cx.update_window(window, |_, window, cx| {
            chat.update(cx, |pane, cx| {
                pane.start_gate = Some(gate);
                pane.submit_text("Hold stream open".into(), false, cx);
            });
            window.render_frame(cx);
        })
        .unwrap();
        until(cx, |cx| cx.read(|cx| chat.read(cx).is_streaming()));
        assert!(cx.read(|cx| chat.read(cx).is_streaming()));

        // Hidden streaming chat tab is protected by its 60s BackgroundWork keep-alive lease.
        let now = std::time::Instant::now();
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_tab_discard_policy_for_test(rv_ui::test_support::TabDiscardPolicy {
                    idle_timeout: Duration::from_secs(10),
                    max_hidden_live_tabs: 8,
                    sweep_interval: Duration::from_secs(5),
                });
                state.activate_canvas_tab(&other_tab, cx);
            });
        });
        render(cx, window);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.sweep_tab_runtime_for_test(now + Duration::from_secs(30), cx);
            });
        });
        assert!(
            cx.read(|cx| view.read(cx).mounted_view_for_test(&chat_tab).is_some()),
            "BackgroundWork keep-alive must protect hidden streaming chat from auto-discard"
        );

        // Explicit close (in Edit Layout mode) cancels the stream immediately without a confirmation dialog.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_editing_layout(true, cx);
                state.request_close_tab_anywhere(chat_tab.clone(), cx);
                state.set_editing_layout(false, cx);
            });
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert!(window.try_find("dirty-tab-close-dialog").is_none());
            assert!(!state.read(cx).workspace().tabs.contains_key(&chat_tab));
            assert!(view.read(cx).mounted_view_for_test(&chat_tab).is_none());
        })
        .unwrap();
        until(cx, |_| release.is_closed());
        assert!(
            release.is_closed(),
            "closing a streaming chat tab must abort its registered worker task"
        );
    }

    #[gpui_kit::test]
    fn fresh_boot_promotes_new_tab_in_place_on_first_prompt_and_reappears_in_add_menu(
        cx: &mut TestAppContext,
    ) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                seed_canvas_chat(state, cx);
            })
        });
        render(cx, window);
        let initial_tab = cx.read(|cx| {
            state
                .read(cx)
                .active_canvas_tab_for_plugin(CHAT_PLUGIN, cx)
                .expect("fresh boot right group chat tab")
                .clone()
        });
        assert_eq!(initial_tab.plugin, CHAT_PLUGIN);
        assert_eq!(initial_tab.run_id, "new");
        assert_eq!(initial_tab.title, None);

        let initial_tab_id = initial_tab.id.clone();
        let initial_entity_id = cx.read(|cx| mounted_chat(&view, &state, cx).entity_id());

        cx.update_window(window, |_, window, cx| {
            assert!(
                painted_under(window, &format!("canvas-tab-{initial_tab_id}"))
                    .contains(&state.read(cx).t("agent.name"))
            );
            state.update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
            window.click("titlebar-add-block", cx);
            window.render_frame(cx);
            assert!(window.try_find("palette-add-chat").is_none());
            assert!(window.find("palette-add-peak-meter").visible());
            window.press("escape", cx);
            window.click("titlebar-finish-editing", cx);
        })
        .unwrap();

        let base_url = spawn_mock_sse_reply("All tracks verified.");
        cx.update(|cx| {
            state
                .read(cx)
                .app()
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Mock SSE".into(),
                    api_url: Some(base_url),
                    models_url: None,
                    openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                    models: Some(vec![crate::chat::test_model_entry("gpt-4o-mini".into())]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("test-key".into()),
                })
                .unwrap();
            emit_host_event(&state, HostEvent::AiCatalogChanged, cx);
        });
        wait_for_element(cx, window, "chat-composer-pill".into());
        let pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        until(cx, |cx| {
            cx.read(|cx| pane.read(cx).effective_provider().is_some())
        });

        let (release, gate) = tokio::sync::oneshot::channel();
        cx.update_window(window, |_, window, cx| {
            pane.update(cx, |pane, _| pane.start_gate = Some(gate));
            window.click("composer-editor-slot", cx);
            window.input("Audit lossless tags", cx);
            window.press("enter", cx);
        })
        .unwrap();

        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .get(&initial_tab_id)
                    .is_some_and(|tab| tab.run_id.starts_with("session:"))
            })
        });
        let conv_id = cx.read(|cx| {
            let tab = &state.read(cx).workspace().tabs[&initial_tab_id];
            let conv_id = pane
                .read(cx)
                .test_conversation_id()
                .expect("bound conversation id");
            assert_eq!(tab.id, initial_tab_id);
            assert_eq!(tab.run_id, session_run_id(conv_id));
            assert_eq!(
                mounted_chat(&view, &state, cx).entity_id(),
                initial_entity_id
            );
            conv_id
        });

        // Promoting "new" -> "session:{id}" immediately restores "chat" to the Add Block palette.
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
            window.click("titlebar-add-block", cx);
            window.render_frame(cx);
            assert!(window.find("palette-add-chat").visible());
            window.press("escape", cx);
            window.click("titlebar-finish-editing", cx);
        })
        .unwrap();

        release.send(()).unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                let view_ref = pane.read(cx);
                let saved_title = state
                    .read(cx)
                    .app()
                    .agent_conversation(&ConversationIdParams {
                        conversation_id: conv_id,
                    })
                    .ok()
                    .and_then(|c| c.title);
                !view_ref.is_streaming()
                    && saved_title.is_some()
                    && state.read(cx).workspace().tabs[&initial_tab_id].title == saved_title
            })
        });
        let resolved_title = cx.read(|cx| {
            state
                .read(cx)
                .app()
                .agent_conversation(&ConversationIdParams {
                    conversation_id: conv_id,
                })
                .unwrap()
                .title
                .expect("conversation title")
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            let tab = &state.read(cx).workspace().tabs[&initial_tab_id];
            assert_eq!(tab.id, initial_tab_id);
            assert_eq!(tab.run_id, session_run_id(conv_id));
            assert_eq!(tab.title.as_deref(), Some(resolved_title.as_str()));
            assert_eq!(
                mounted_chat(&view, &state, cx).entity_id(),
                initial_entity_id
            );
            assert!(
                painted_under(window, &format!("canvas-tab-{initial_tab_id}"))
                    .contains(&resolved_title)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn renaming_conversation_updates_dock_tab_chip_text_dynamically(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (tab_id, conv_id) = cx.update(|cx| {
            let app = state.read(cx).app().clone();
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local".into(),
                    api_url: Some("http://127.0.0.1:9".into()),
                    models_url: None,
                    openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                    models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("local".into()),
                })
                .unwrap();
            let conv = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Original Topic".into()),
                    worklist_id: None,
                })
                .unwrap();
            let tab_id = state.update(cx, seed_canvas_chat);
            (tab_id, conv.id)
        });
        render(cx, window);
        let pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = pane.read(cx);
                pane.catalog_loaded && pane.conversations.iter().any(|c| c.id == conv_id)
            })
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{conv_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .get(&tab_id)
                    .is_some_and(|tab| {
                        tab.run_id == session_run_id(conv_id)
                            && tab.title.as_deref() == Some("Original Topic")
                    })
            })
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert!(
                painted_under(window, &format!("canvas-tab-{tab_id}")).contains("Original Topic")
            );
            window.click("chat-more-btn", cx);
            window.render_frame(cx);
            window.click("chat-menu-rename", cx);
            window.render_frame(cx);
            window.input("Mastered Topic", cx);
            window.press("enter", cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .get(&tab_id)
                    .and_then(|tab| tab.title.as_deref())
                    == Some("Mastered Topic")
            })
        });
        render(cx, window);
        cx.update_window(window, |_, window, _| {
            let chip = painted_under(window, &format!("canvas-tab-{tab_id}"));
            assert!(chip.contains("Mastered Topic"), "chip text was: {chip}");
            assert!(!chip.contains("Original Topic"), "chip text was: {chip}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn chat_new_btn_inside_session_opens_or_focuses_new_without_clearing_session(
        cx: &mut TestAppContext,
    ) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (alpha_tab_id, alpha_id) = cx.update(|cx| {
            state.update(cx, free_library_space_for_chat);
            let app = state.read(cx).app().clone();
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local".into(),
                    api_url: Some("http://127.0.0.1:9".into()),
                    models_url: None,
                    openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                    models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("local".into()),
                })
                .unwrap();
            let alpha = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Alpha Session".into()),
                    worklist_id: None,
                })
                .unwrap();
            app.persistence()
                .save_stored_messages(alpha.id, &[super::stored("user", "Alpha prompt", "a-1")])
                .unwrap();
            let tab_id = state.update(cx, seed_canvas_chat);
            (tab_id, alpha.id)
        });
        render(cx, window);
        let alpha_pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        cx.update(|cx| {
            alpha_pane.update(cx, |pane, cx| {
                pane.reload_for_test(cx);
                pane.select_conversation(alpha_id, cx);
            });
        });
        wait_for_element(cx, window, "agent-message-user-0".into());
        until(cx, |cx| {
            cx.read(|cx| {
                state.read(cx).workspace().tabs[&alpha_tab_id].run_id == session_run_id(alpha_id)
            })
        });

        // Clicking "+" inside a bound session opens a fresh "new" ToolWindow without clearing Alpha.
        render(cx, window);
        let alpha_scope = cx.read(|cx| chat_item_scope(&state, &alpha_tab_id, cx));
        cx.update_window(window, |_, window, cx| {
            window.within(alpha_scope.clone()).click("chat-new-btn", cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .tool_windows()
                    .values()
                    .any(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
            })
        });
        render(cx, window);
        let new_tab_id = cx.read(|cx| {
            let s = state.read(cx);
            let workspace = s.workspace();
            let tw = s
                .tool_windows()
                .values()
                .find(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
                .expect("fresh new chat tool window");
            assert_ne!(tw.tab.id, alpha_tab_id);
            assert_eq!(tw.tab.title, None);
            assert_eq!(
                workspace.tabs[&alpha_tab_id].run_id,
                session_run_id(alpha_id)
            );
            assert_eq!(alpha_pane.read(cx).test_conversation_id(), Some(alpha_id));
            assert_eq!(alpha_pane.read(cx).test_messages().len(), 1);
            tw.tab.id.clone()
        });
        let (new_win, _) = rv_ui::test_support::open_pane::<ChatView>(cx, &state, &new_tab_id);
        wait_for_element(cx, new_win, "chat-empty-state".into());
        cx.update_window(new_win, |_, window, _| {
            assert!(window.try_find("chat-empty-state").is_some());
        })
        .unwrap();
        cx.update_window(window, |_, window, cx| {
            state.update(cx, |state, cx| state.set_editing_layout(true, cx));
            window.render_frame(cx);
            window.click("titlebar-add-block", cx);
            window.render_frame(cx);
            // "new" lives in a standalone ToolWindow while the canvas only holds Alpha's session,
            // so Edit Layout's + Add Block still lets the user mount a blank chat block on the canvas.
            assert!(window.find("palette-add-chat").visible());
            window.press("escape", cx);
            window.click("titlebar-finish-editing", cx);
            window.click(format!("canvas-tab-{alpha_tab_id}"), cx);
        })
        .unwrap();
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                state
                    .read(cx)
                    .focused_canvas_tab(cx)
                    .map(|tab| tab.id.as_str()),
                Some(alpha_tab_id.as_str())
            );
            window.within(alpha_scope.clone()).click("chat-new-btn", cx);
        })
        .unwrap();
        cx.read(|cx| {
            let s = state.read(cx);
            let ws_chat_tabs = s
                .workspace()
                .tabs
                .values()
                .filter(|tab| tab.plugin == CHAT_PLUGIN)
                .count();
            let tool_new_tabs = s
                .tool_windows()
                .values()
                .filter(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
                .count();
            assert_eq!(ws_chat_tabs, 1);
            assert_eq!(tool_new_tabs, 1);
            assert_eq!(
                s.tool_windows()
                    .values()
                    .find(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
                    .map(|tw| tw.tab.id.as_str()),
                Some(new_tab_id.as_str())
            );
            assert_eq!(alpha_pane.read(cx).test_conversation_id(), Some(alpha_id));
        });
    }

    #[gpui_kit::test]
    fn history_selection_focuses_existing_rebinds_new_or_opens_sibling(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (first_tab_id, s1_id, s2_id) = cx.update(|cx| {
            state.update(cx, free_library_space_for_chat);
            let app = state.read(cx).app().clone();
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local".into(),
                    api_url: Some("http://127.0.0.1:9".into()),
                    models_url: None,
                    openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                    models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("local".into()),
                })
                .unwrap();
            let s1 = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Session One".into()),
                    worklist_id: None,
                })
                .unwrap();
            let s2 = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Session Two".into()),
                    worklist_id: None,
                })
                .unwrap();
            let _s3 = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Session Three".into()),
                    worklist_id: None,
                })
                .unwrap();
            let tab_id = state.update(cx, seed_canvas_chat);
            (tab_id, s1.id, s2.id)
        });
        render(cx, window);
        let first_pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        let first_entity_id = first_pane.entity_id();
        let first_scope = cx.read(|cx| chat_item_scope(&state, &first_tab_id, cx));
        cx.update(|cx| first_pane.update(cx, |pane, cx| pane.reload_for_test(cx)));
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = first_pane.read(cx);
                pane.catalog_loaded && pane.conversations.len() == 3
            })
        });

        // 1) Selecting unopened s1 from "new" rebinds "new" -> "session:{s1}" in place.
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window
                .within(first_scope.clone())
                .click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{s1_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .get(&first_tab_id)
                    .is_some_and(|tab| tab.run_id == session_run_id(s1_id))
            })
        });
        cx.read(|cx| {
            assert_eq!(mounted_chat(&view, &state, cx).entity_id(), first_entity_id);
            assert_eq!(
                state.read(cx).workspace().tabs[&first_tab_id]
                    .title
                    .as_deref(),
                Some("Session One")
            );
            assert_eq!(
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .values()
                    .filter(|tab| tab.plugin == CHAT_PLUGIN)
                    .count(),
                1
            );
        });

        // 2) Selecting unopened s2 from "session:{s1}" opens a sibling "session:{s2}" ToolWindow.
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window
                .within(first_scope.clone())
                .click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{s2_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .tool_windows()
                    .values()
                    .any(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == session_run_id(s2_id))
            })
        });
        let second_tab_id = cx.read(|cx| {
            let s = state.read(cx);
            let tw = s
                .tool_windows()
                .values()
                .find(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == session_run_id(s2_id))
                .expect("s2 tool window");
            assert_ne!(tw.tab.id, first_tab_id);
            assert_eq!(
                s.workspace().tabs[&first_tab_id].run_id,
                session_run_id(s1_id)
            );
            tw.tab.id.clone()
        });
        let (second_win, second_pane) =
            rv_ui::test_support::open_pane::<ChatView>(cx, &state, &second_tab_id);
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = second_pane.read(cx);
                pane.catalog_loaded && pane.conversations.len() == 3
            })
        });

        // 3) Selecting already-open s1 from History inside s2 focuses first_tab_id without duplicating.
        render(cx, second_win);
        cx.update_window(second_win, |_, window, cx| {
            window.click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{s1_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .focused_canvas_tab(cx)
                    .is_some_and(|tab| tab.id == first_tab_id)
            })
        });
        cx.read(|cx| {
            assert_eq!(
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .values()
                    .filter(|tab| tab.plugin == CHAT_PLUGIN)
                    .count(),
                1
            );
            assert!(
                state
                    .read(cx)
                    .tool_windows()
                    .values()
                    .any(|tw| tw.tab.id == second_tab_id)
            );
        });

        // 4) Review Focus #1: selecting already-open s1 from a fresh "new" ToolWindow focuses first_tab_id
        //    instead of colliding on rebind_tab_run_id.
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.within(first_scope.clone()).click("chat-new-btn", cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .tool_windows()
                    .values()
                    .any(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
            })
        });
        let new_tab_id = cx.read(|cx| {
            state
                .read(cx)
                .tool_windows()
                .values()
                .find(|tw| tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == "new")
                .expect("new chat tool window")
                .tab
                .id
                .clone()
        });
        let (new_win, new_pane) =
            rv_ui::test_support::open_pane::<ChatView>(cx, &state, &new_tab_id);
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = new_pane.read(cx);
                pane.catalog_loaded && pane.conversations.len() == 3
            })
        });
        render(cx, new_win);
        cx.update_window(new_win, |_, window, cx| {
            window.click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{s1_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state
                    .read(cx)
                    .focused_canvas_tab(cx)
                    .is_some_and(|tab| tab.id == first_tab_id)
            })
        });
        cx.update(|cx| {
            assert_eq!(
                state
                    .read(cx)
                    .tool_windows()
                    .values()
                    .find(|tw| tw.tab.id == new_tab_id)
                    .expect("new tab")
                    .tab
                    .run_id,
                "new"
            );
            assert_eq!(
                state
                    .read(cx)
                    .workspace()
                    .tabs
                    .values()
                    .filter(|tab| tab.plugin == CHAT_PLUGIN && tab.run_id == session_run_id(s1_id))
                    .count(),
                1
            );
            assert!(!state.update(cx, |state, cx| {
                state.rebind_tab_run_id(&new_tab_id, session_run_id(s1_id), cx)
            }));
            assert!(state.read(cx).workspace().validate().is_ok());
        });
    }

    #[gpui_kit::test]
    fn confirming_session_delete_closes_session_tab(cx: &mut TestAppContext) {
        let Boot {
            window,
            view,
            state,
        } = boot(cx);
        let (keep_tab_id, keep_id, drop_id) = cx.update(|cx| {
            state.update(cx, free_library_space_for_chat);
            let app = state.read(cx).app().clone();
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: "Local".into(),
                    api_url: Some("http://127.0.0.1:9".into()),
                    models_url: None,
                    openai_api_mode: Some(rv_core::OpenaiApiMode::ChatCompletions),
                    models: Some(vec![crate::chat::test_model_entry("llama3.2".into())]),
                    options: None,
                    enabled: Some(true),
                    api_key: Some("local".into()),
                })
                .unwrap();
            let keep = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Keep Thread".into()),
                    worklist_id: None,
                })
                .unwrap();
            let drop_session = app
                .agent_conversation_create(CreateConversationInput {
                    provider_id: provider.id,
                    model: Some("llama3.2".into()),
                    title: Some("Delete Me".into()),
                    worklist_id: None,
                })
                .unwrap();
            let tab_id = state.update(cx, seed_canvas_chat);
            (tab_id, keep.id, drop_session.id)
        });
        render(cx, window);
        let keep_pane = cx.read(|cx| mounted_chat(&view, &state, cx));
        let keep_scope = cx.read(|cx| chat_item_scope(&state, &keep_tab_id, cx));
        cx.update(|cx| {
            keep_pane.update(cx, |pane, cx| {
                pane.reload_for_test(cx);
                pane.select_conversation(keep_id, cx);
            });
        });
        until(cx, |cx| {
            cx.read(|cx| {
                keep_pane.read(cx).conversations.len() == 2
                    && state.read(cx).workspace().tabs[&keep_tab_id].run_id
                        == session_run_id(keep_id)
            })
        });
        render(cx, window);
        cx.update_window(window, |_, window, cx| {
            window
                .within(keep_scope.clone())
                .click("chat-header-history", cx);
            window.render_frame(cx);
            window.click(format!("chat-history-item-{drop_id}"), cx);
        })
        .unwrap();
        until(cx, |cx| {
            cx.read(|cx| {
                state.read(cx).tool_windows().values().any(|tw| {
                    tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == session_run_id(drop_id)
                })
            })
        });
        let (drop_win_id, drop_tab_id) = cx.read(|cx| {
            state
                .read(cx)
                .tool_windows()
                .iter()
                .find_map(|(wid, tw)| {
                    (tw.entry_id == CHAT_PLUGIN && tw.tab.run_id == session_run_id(drop_id))
                        .then(|| (wid.clone(), tw.tab.id.clone()))
                })
                .expect("drop session tool window")
        });
        let (drop_win, drop_pane) =
            rv_ui::test_support::open_pane::<ChatView>(cx, &state, &drop_tab_id);
        until(cx, |cx| {
            cx.read(|cx| {
                let pane = drop_pane.read(cx);
                pane.catalog_loaded && pane.conversations.len() == 2
            })
        });

        render(cx, drop_win);
        cx.update_window(drop_win, |_, window, cx| {
            window.click("chat-more-btn", cx);
            window.render_frame(cx);
            window.click("chat-menu-delete", cx);
            window.render_frame(cx);
            assert!(window.find("chat-delete-confirmation").visible());
            window.click("chat-delete-confirm", cx);
        })
        .unwrap();

        until(cx, |cx| {
            cx.read(|cx| !state.read(cx).tool_windows().contains_key(&drop_win_id))
        });
        render(cx, window);
        cx.read(|cx| {
            let workbench = state.read(cx);
            assert!(!workbench.workspace().tabs.contains_key(&drop_tab_id));
            assert!(!workbench.tool_windows().contains_key(&drop_win_id));
            assert!(view.read(cx).mounted_view_for_test(&drop_tab_id).is_none());
            assert!(
                workbench
                    .app()
                    .agent_conversation(&ConversationIdParams {
                        conversation_id: drop_id,
                    })
                    .is_err()
            );
            assert!(workbench.workspace().tabs.contains_key(&keep_tab_id));
            assert_eq!(
                workbench
                    .active_canvas_tab_for_plugin(CHAT_PLUGIN, cx)
                    .map(|tab| tab.id.as_str()),
                Some(keep_tab_id.as_str())
            );
        });
    }
}
