//! UI v2 tests for Deliverables 1–3: clean 38px header, minimal trace, inline MCP ToolApprovalCard, and Grok × ChatGPT unified ChatComposerBar.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, EntityInputHandler, Focusable, TestAppContext};
use rv_core::{
    AgentStreamWireEvent, ChatTurnUsage, CreateConversationInput, CreateProviderInput, Locale,
    McpToolInfo, McpToolPolicy, ModelSource, ProviderKind, ProviderModelEntry, ReasoningEffort,
    SaveUserSkillInput, ToolApprovalDecision, ToolApprovalRequestPayload,
};
use serde_json::json;

use super::{boot_chat, seed_local_provider, tab_record, until};
use crate::message_parts::{ChatMessage, MessagePart, ToolCallState, ToolStatus, trace_summary};
use crate::model_effort::effective_effort_for_selection;
use crate::view::AttachedFile;

#[gpui_kit::test]
async fn clean_38px_header_omits_scope_pill_and_context_meter_and_exports_markdown(
    cx: &mut TestAppContext,
) {
    let (app, host, handle, pane) = boot_chat(cx, vec![tab_record("tab-h", "new", None)], "tab-h");
    let provider = seed_local_provider(&app, "gpt-5.4");
    until(cx, |cx| cx.read(|cx| pane.read(cx).catalog_loaded));

    cx.update_window(handle, |_, window, cx| {
        *host.locale_override.borrow_mut() = Locale::ZhHans;
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.chat.provider_id = Some(provider.id);
            pane.chat.model = Some("gpt-5.4".into());
        });
        window.render_frame(cx);

        // Header has left history trigger and right `+` & `•••` menu buttons only.
        assert!(window.try_find("chat-header").is_some());
        assert!(window.try_find("chat-header-history").is_some());
        assert!(window.try_find("chat-new-btn").is_some());
        assert!(window.try_find("chat-more-btn").is_some());

        // Strictly removed retired playlist scope pill, context budget meter, and compact button.
        for retired_id in [
            "chat-scope-pill",
            "chat-worklist-pill",
            "chat-context-meter",
            "chat-context-bar",
            "chat-compact-btn",
            "agent-context-meter",
        ] {
            assert!(
                window.try_find(retired_id).is_none(),
                "retired header widget {retired_id} must not be rendered"
            );
        }

        // Seed messages and verify Markdown export output.
        pane.update(cx, |pane, cx| {
            pane.tab_title = "巴赫母带整理".into();
            pane.conversation.persisted = vec![
                ChatMessage::User {
                    id: "u1".into(),
                    content: "帮我检查曲目曲号".into(),
                },
                ChatMessage::Assistant {
                    id: "a1".into(),
                    parts: vec![MessagePart::Text("全部 30 首变奏曲号均连续无缺失。".into())],
                    streaming: false,
                    usage: Some(ChatTurnUsage {
                        input_tokens: 120,
                        output_tokens: 45,
                        reasoning_tokens: None,
                    }),
                    latency_ms: Some(1840),
                    tps: Some(32.4),
                },
            ];
            let md = pane.export_markdown_text(cx);
            assert!(md.contains("# 巴赫母带整理"));
            assert!(md.contains("帮我检查曲目曲号"));
            assert!(md.contains("全部 30 首变奏曲号均连续无缺失。"));
            assert!(
                !md.contains("1840"),
                "export must not leak internal ms timings"
            );
        });
    })
    .unwrap();
}

#[gpui_kit::test]
async fn minimal_trace_summaries_and_inline_tool_approval_card_lifecycle(cx: &mut TestAppContext) {
    // Minimal trace copy in zh-Hans: never includes ms elapsed times or batch numbers.
    assert_eq!(
        trace_summary(Locale::ZhHans, false, false, true, 0),
        "已思考"
    );
    assert_eq!(
        trace_summary(Locale::ZhHans, false, false, false, 1),
        "已调用 1 个工具"
    );
    assert_eq!(
        trace_summary(Locale::ZhHans, false, false, false, 4),
        "已调用 4 个工具"
    );
    assert_eq!(
        trace_summary(Locale::ZhHans, false, false, true, 3),
        "已思考 · 已调用 3 个工具"
    );

    let (app, host, handle, pane) =
        boot_chat(cx, vec![tab_record("tab-appr", "new", None)], "tab-appr");
    let provider = seed_local_provider(&app, "gpt-5.4");
    let conv = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("gpt-5.4".into()),
            title: Some("MCP Approval Session".into()),
            worklist_id: None,
        })
        .unwrap();
    until(cx, |cx| cx.read(|cx| pane.read(cx).catalog_loaded));

    cx.update_window(handle, |_, window, cx| {
        *host.locale_override.borrow_mut() = Locale::ZhHans;
        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.chat.conversation_id = Some(conv.id);
            pane.chat.provider_id = Some(provider.id);
            pane.chat.model = Some("gpt-5.4".into());
            pane.mcp_tools = vec![McpToolInfo {
                server_id: 9,
                raw_name: "update_release".into(),
                qualified_name: "mcp__discogs__update_release".into(),
                display_title: "更新发行元数据".into(),
                description: "写入发行标签".into(),
                is_read_only: false,
                policy: McpToolPolicy::NeedsApproval,
                inputs: vec![],
                input_schema: json!({"type": "object"}),
            }];
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "s-appr".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": conv.id}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "s-appr".into(),
                    chunk: json!({
                        "type": "CUSTOM",
                        "name": "tool_approval_requested",
                        "value": serde_json::to_value(ToolApprovalRequestPayload {
                            conversation_id: conv.id,
                            call_id: "call-42".into(),
                            server_id: 9,
                            server_name: "Discogs".into(),
                            raw_name: "update_release".into(),
                            display_title: "更新发行元数据".into(),
                            arguments: BTreeMap::from([
                                ("release_id".into(), json!(1080)),
                                ("genre".into(), json!("Classical")),
                            ]),
                        }).unwrap()
                    }),
                },
                cx,
            );
        });
        window.render_frame(cx);

        // Inline approval card and its 3 decision buttons render in the transcript.
        assert!(window.try_find("tool-approval-card-call-42").is_some());
        assert!(
            window
                .try_find("tool-approval-allow-once-call-42")
                .is_some()
        );
        assert!(
            window
                .try_find("tool-approval-always-allow-call-42")
                .is_some()
        );
        assert!(window.try_find("tool-approval-reject-call-42").is_some());

        // Expand collapsible arguments pure visual key-value list (zero raw JSON CodeCard).
        window.click("tool-approval-args-toggle-call-42", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-approval-args-list-call-42").is_some());
        assert!(window.try_find("tool-approval-args-code-call-42").is_none());
        let arg_texts = gpui_kit::base::test_support::texts(window);
        assert!(arg_texts.iter().any(|t| t.text().contains("release_id")));
        assert!(arg_texts.iter().any(|t| t.text().contains("1080")));
        assert!(arg_texts.iter().any(|t| t.text().contains("Classical")));

        // Click "始终允许" -> transitions card cleanly to resolved badge.
        window.click("tool-approval-always-allow-call-42", cx);
        window.render_frame(cx);
        assert_eq!(
            pane.read(cx)
                .conversation
                .resolved_approvals
                .get("call-42")
                .copied(),
            Some(ToolApprovalDecision::AlwaysAllow)
        );
        assert!(window.try_find("tool-approval-resolved-call-42").is_some());
        assert!(window.try_find("tool-approval-actions-call-42").is_none());

        // Inject two more approval requests and verify AllowOnce & Reject transitions.
        pane.update(cx, |pane, cx| {
            for (cid, decision) in [
                ("call-once", ToolApprovalDecision::AllowOnce),
                ("call-reject", ToolApprovalDecision::Reject),
            ] {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "s-appr".into(),
                        chunk: json!({
                            "type": "CUSTOM",
                            "name": "tool_approval_requested",
                            "value": serde_json::to_value(ToolApprovalRequestPayload {
                                conversation_id: conv.id,
                                call_id: cid.into(),
                                server_id: 9,
                                server_name: "Discogs".into(),
                                raw_name: "update_release".into(),
                                display_title: "更新发行元数据".into(),
                                arguments: BTreeMap::new(),
                            }).unwrap()
                        }),
                    },
                    cx,
                );
                pane.resolve_tool_approval(cid.into(), decision, cx);
            }
        });
        window.render_frame(cx);
        assert!(
            window
                .try_find("tool-approval-resolved-call-once")
                .is_some()
        );
        assert!(
            window
                .try_find("tool-approval-resolved-call-reject")
                .is_some()
        );

        // Verify assistant footer never paints elapsed ms even when latency_ms is populated.
        pane.update(cx, |pane, cx| {
            pane.conversation.streaming = false;
            pane.conversation.folded_live = None;
            pane.conversation.persisted = vec![ChatMessage::Assistant {
                id: "a-done".into(),
                parts: vec![
                    MessagePart::Thinking {
                        content: "分析完成".into(),
                        redacted: false,
                    },
                    MessagePart::ToolCall(ToolCallState {
                        id: "tc-1".into(),
                        name: "library_overview".into(),
                        arguments: "{}".into(),
                        result_content: Some("{}".into()),
                        error: None,
                        status: ToolStatus::Complete,
                        receipt: None,
                    }),
                    MessagePart::Text("处理完毕。".into()),
                ],
                streaming: false,
                usage: Some(ChatTurnUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    reasoning_tokens: None,
                }),
                latency_ms: Some(4321),
                tps: Some(25.0),
            }];
            pane.sync_active_transcript_scroller(true, cx);
        });
        window.render_frame(cx);
        let painted = gpui_kit::base::test_support::texts(window);
        assert!(
            !painted
                .iter()
                .any(|t| t.text().contains("4321") || t.text().contains("4.3s")),
            "painted transcript texts must never display ms/s elapsed time: {painted:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn grok_chatgpt_composer_inner_chips_ime_guard_slash_command_and_single_action_slot(
    cx: &mut TestAppContext,
) {
    let (app, host, handle, pane) =
        boot_chat(cx, vec![tab_record("tab-comp", "new", None)], "tab-comp");
    app.save_user_skill_blocking(SaveUserSkillInput {
        original_name: None,
        name: "tag-doctor".into(),
        display_name: Some("Tag Doctor".into()),
        description: "Normalize classical opus tags".into(),
        allowed_tools: vec![],
        markdown_body: "Always preserve movement numbers.".into(),
        enabled: true,
    })
    .unwrap();
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI".into(),
            openai_api_mode: None,
            api_url: Some("http://127.0.0.1:9/v1".into()),
            models_url: None,
            models: Some(vec![
                ProviderModelEntry {
                    id: "gpt-4.1-mini".into(),
                    display_name: Some("GPT-4.1 Mini".into()),
                    enabled: true,
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![],
                },
                ProviderModelEntry {
                    id: "o3".into(),
                    display_name: Some("o3".into()),
                    enabled: true,
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![
                        ReasoningEffort::Low,
                        ReasoningEffort::Medium,
                        ReasoningEffort::High,
                    ],
                },
            ]),
            options: None,
            enabled: Some(true),
            api_key: None,
        })
        .unwrap();
    let conv = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("o3".into()),
            title: Some("Composer Test".into()),
            worklist_id: None,
        })
        .unwrap();
    until(cx, |cx| cx.read(|cx| pane.read(cx).catalog_loaded));

    // Verify 3-level model selector reasoning effort clamping semantics.
    assert_eq!(
        effective_effort_for_selection(&provider, "gpt-4.1-mini", Some(ReasoningEffort::High)),
        None
    );
    assert_eq!(
        effective_effort_for_selection(&provider, "o3", Some(ReasoningEffort::High)),
        Some(ReasoningEffort::High)
    );

    cx.update_window(handle, |_, window, cx| {
        // Populate selection, playing track, worklist, file, and skill chips INSIDE ChatComposerBar.
        *host.locale_override.borrow_mut() = Locale::ZhHans;
        *host.selected_tracks.borrow_mut() = Arc::from([101_i64, 102, 103]);
        *host.active_track.borrow_mut() = Some((101, "Aria".into()));

        pane.update(cx, |pane, cx| {
            pane.seed_catalog_sync(cx);
            pane.chat.conversation_id = Some(conv.id);
            pane.chat.provider_id = Some(provider.id);
            pane.chat.model = Some("o3".into());
            pane.conversation.persisted = vec![ChatMessage::User {
                id: "u0".into(),
                content: "Initial turn".into(),
            }];
            pane.attach_selected_tracks = true;
            pane.attach_playing_track = true;
            pane.attach_worklist_summary = true;
            pane.attached_files.push(AttachedFile {
                name: "notes.txt".into(),
                path: "notes.txt".into(),
                content_snippet: Some("liner notes".into()),
                is_image: false,
            });
            pane.chat.attached_skills = vec!["tag-doctor".into()];
            pane.sync_active_transcript_scroller(true, cx);
        });
        window.render_frame(cx);

        // Every context chip MUST be inside `chat-composer-pill`.
        let inside_pill = window.within("chat-composer-pill");
        assert!(inside_pill.try_find("chat-tracks-chip").is_some());
        assert!(inside_pill.try_find("chat-playing-chip").is_some());
        assert!(inside_pill.try_find("chat-worklist-chip").is_some());
        assert!(inside_pill.try_find("chat-file-chip-0").is_some());
        assert!(inside_pill.try_find("chat-skill-pill-tag-doctor").is_some());
        assert!(inside_pill.try_find("chat-plus-trigger").is_some());
        assert!(inside_pill.try_find("chat-model-effort-trigger").is_some());

        // Single action slot state 1: empty draft & idle -> Disabled send button, NO stop button.
        let send_idle = window.find("chat-send-btn");
        assert_eq!(send_idle.disabled(), Some(true));
        assert!(window.try_find("chat-stop-btn").is_none());

        // Single action slot state 2: non-empty draft & idle -> ReadyToSend, NO stop button.
        pane.update(cx, |pane, cx| {
            pane.set_draft_for_test("整理曲目".into(), cx);
        });
        window.render_frame(cx);
        let send_ready = window.find("chat-send-btn");
        assert_ne!(send_ready.disabled(), Some(true));
        assert!(window.try_find("chat-stop-btn").is_none());

        // Single action slot state 3: streaming active -> StreamingStop ONLY, NO send button!
        pane.update(cx, |pane, cx| {
            pane.conversation.streaming = true;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-stop-btn").is_some());
        assert!(
            window.try_find("chat-send-btn").is_none(),
            "Send and Stop must never render side-by-side"
        );

        // Restore idle state and test CJK IME composition Enter guard.
        pane.update(cx, |pane, cx| {
            pane.conversation.streaming = false;
            pane.set_draft_for_test(String::new(), cx);
            pane.prepare_inputs(window, cx);
            let focus = pane.composer.read(cx).focus_handle(cx);
            focus.focus(window, cx);
            pane.composer.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "nihao", None, window, cx);
            });
        });
        window.render_frame(cx);
        assert!(
            rv_components::is_ime_composing(&pane.read(cx).composer, cx),
            "Textarea should report active IME preedit composition"
        );
        window.press("enter", cx);
        window.render_frame(cx);
        // Must NOT have started a run while IME composition was active!
        assert!(pane.read(cx).local_runs.is_empty());
        let composer = pane.read(cx).composer.clone();
        composer.update(cx, |state, cx| {
            state.replace_text_in_range(None, "你好", window, cx);
        });
        window.render_frame(cx);

        // Typing `/` opens `MonoCommand` slash popover with `命令` and `技能` groups.
        pane.update(cx, |pane, cx| {
            pane.chat.attached_skills.clear();
            pane.set_draft_for_test("/".into(), cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("chat-skill-popover").is_some());
        assert!(window.try_find("chat-slash-cmd-compact").is_some());
        assert!(window.try_find("chat-slash-cmd-new").is_some());
        assert!(window.try_find("chat-slash-cmd-undo").is_some());
        assert!(window.try_find("chat-slash-cmd-clear").is_some());
        assert!(window.try_find("chat-skill-item-user-tag-doctor").is_some());

        // Direct `/clear` clears visible transcript display cleanly.
        pane.update(cx, |pane, cx| {
            pane.submit_text("/clear".into(), true, cx);
        });
        window.render_frame(cx);
        assert!(pane.read(cx).conversation.persisted.is_empty());
    })
    .unwrap();
}
