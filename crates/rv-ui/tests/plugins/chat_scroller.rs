//! Virtualized `MessageScroller` integration tests for the AI chat transcript.

use gpui_kit::base::test_support::texts;
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use gpui_kit::{AppContext, ScrollDelta, TestAppContext, px, size};
use rv_ai::StoredMessage;
use rv_core::{
    AgentStreamWireEvent, CanvasItem, CreateConversationInput, CreateProviderInput, GridRect,
    Locale, ProviderKind,
};
use serde_json::json;

use super::chat::{boot, interact, render, stored, until_loaded};
use rv_plugin_chat::test_support::{ChatView, TranscriptPerfStats, session_run_id};
use rv_ui::test_support::{Boot, UI_WAIT, boot as boot_workbench};
use rv_ui::ui_tree_audit::assert_within_viewport;

fn chat_item_scope(state: &rv_ui::WorkbenchState, tab_id: &str) -> String {
    let item = state
        .workspace()
        .items
        .iter()
        .find(|item| item.contains_tab(tab_id))
        .expect("chat canvas item");
    match item {
        CanvasItem::Block { id, .. } => format!("canvas-block-{id}"),
        CanvasItem::Group { id, .. } => format!("canvas-group-{id}"),
    }
}

fn seed_rich_messages(count: usize, tag: &str) -> Vec<StoredMessage> {
    (0..count)
        .map(|index| {
            if index % 2 == 0 {
                stored(
                    "user",
                    &format!(
                        "{tag} user turn {index}: inspect `track-{index}.flac` metadata & replaygain."
                    ),
                    &format!("{tag}-u-{index}"),
                )
            } else {
                stored(
                    "assistant",
                    &format!(
                        "### {tag} Report {index}\n\n\
                         | Track | Artist | Bitrate |\n\
                         | --- | --- | --- |\n\
                         | Track {index} | Artist {index} | 1024 kbps |\n\
                         | Track {index} B | Band {index} | 320 kbps |\n\n\
                         - Verified tag batch `{index}`\n\n\
                         ```rust\n\
                         let batch_{index} = {index};\n\
                         println!(\"ok {{batch_{index}}}\");\n\
                         ```"
                    ),
                    &format!("{tag}-a-{index}"),
                )
            }
        })
        .collect()
}

fn create_test_provider(app: &rv_app::AppService, worklist: Option<i64>) -> (i64, i64) {
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Ollama,
            name: "Local".into(),
            base_url: Some("http://127.0.0.1:9".into()),
            default_model: "llama3.2".into(),
            visible_models: None,
            options: None,
            enabled: Some(true),
            is_default: Some(true),
            api_key: Some("local".into()),
        })
        .expect("create scroller provider");
    let conversation = app
        .agent_conversation_create(CreateConversationInput {
            provider_id: provider.id,
            model: Some("llama3.2".into()),
            title: Some("Rich Scroller".into()),
            worklist_id: Some(worklist),
        })
        .expect("create scroller conversation");
    (provider.id, conversation.id)
}

#[gpui_kit::test]
async fn scroller_virtualizes_rich_60_plus_markdown_table_messages(cx: &mut TestAppContext) {
    let (window, pane, state, app) = boot(cx);
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id());
    let (_, conv_id) = create_test_provider(&app, worklist);
    let messages = seed_rich_messages(64, "Rich");
    app.persistence()
        .save_stored_messages(conv_id, &messages)
        .unwrap();

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(conv_id, cx);
            pane.reload_for_test(cx);
        });
    });
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let conv = &pane.read(cx).conversation;
        !conv.loading_latest && conv.has_older && conv.rows.len() == 50
    })
    .await;

    cx.update(|cx| pane.update(cx, |pane, cx| pane.load_earlier(cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let conv = &pane.read(cx).conversation;
        !conv.loading_older && !conv.has_older && conv.rows.len() == 64
    })
    .await;

    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1000.), px(640.)));
        window.render_frame(cx);
    })
    .unwrap();

    cx.update(|cx| {
        let view = pane.read(cx);
        assert_eq!(view.scroller_item_count(cx), 64);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        *view.conversation.perf.borrow_mut() = TranscriptPerfStats::default();
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        let perf = *view.conversation.perf.borrow();
        assert!(
            perf.rendered_rows > 0 && perf.rendered_rows < 20,
            "expected virtualized tail render of 64 rich items to lay out < 20 rows, got {perf:?}"
        );
        assert!(window.try_find("agent-message-assistant-63").is_some());
        assert!(window.try_find("agent-message-user-0").is_none());
        let painted = texts(window);
        assert!(
            painted
                .iter()
                .any(|entry| entry.text().contains("Rich Report 63")),
            "expected tail markdown heading in painted text"
        );
        assert!(
            !painted
                .iter()
                .any(|entry| entry.text().contains("Rich user turn 0")),
            "scrolled-away head row must not paint when tail-following"
        );
    })
    .unwrap();

    // Scroll to the very top of all 64 messages and confirm head renders while tail virtualizes out.
    cx.update(|cx| {
        let view = pane.read(cx);
        *view.conversation.perf.borrow_mut() = TranscriptPerfStats::default();
        pane.update(cx, |pane, cx| pane.scroll_to_item_for_test(0, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        let perf = *view.conversation.perf.borrow();
        assert!(
            perf.rendered_rows > 0 && perf.rendered_rows < 20,
            "expected virtualized head render to lay out < 20 rows, got {perf:?}"
        );
        assert!(view.scroller_is_scrolled_up(cx));
        assert!(!view.scroller_is_following_tail(cx));
        assert!(window.try_find("agent-message-user-0").is_some());
        assert!(window.try_find("agent-message-assistant-1").is_some());
        assert!(window.try_find("agent-message-assistant-63").is_none());
        assert!(window.find("chat-jump-to-bottom").visible());
        let painted = texts(window);
        assert!(
            painted
                .iter()
                .any(|entry| entry.text().contains("Rich Report 1")),
            "expected head table/report in painted text"
        );
    })
    .unwrap();

    // Scroll into the middle and back via jump-to-bottom.
    cx.update(|cx| {
        let view = pane.read(cx);
        *view.conversation.perf.borrow_mut() = TranscriptPerfStats::default();
        pane.update(cx, |pane, cx| pane.scroll_to_item_for_test(32, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let perf = *pane.read(cx).conversation.perf.borrow();
        assert!(
            perf.rendered_rows > 0 && perf.rendered_rows < 20,
            "expected virtualized middle render to lay out < 20 rows, got {perf:?}"
        );
        assert!(window.try_find("agent-message-user-32").is_some());
        assert!(window.try_find("agent-message-user-0").is_none());
        assert!(window.try_find("agent-message-assistant-63").is_none());
        window.click("chat-jump-to-bottom", cx);
    })
    .unwrap();
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        assert!(window.try_find("chat-jump-to-bottom").is_none());
        assert!(window.try_find("agent-message-assistant-63").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn scroller_streams_tail_remeasures_only_dirty_rows_and_respects_manual_scroll_up(
    cx: &mut TestAppContext,
) {
    let (window, pane, state, app) = boot(cx);
    let worklist = cx.update(|cx| state.read(cx).active_worklist_id());
    let (_, conv_id) = create_test_provider(&app, worklist);
    let messages = seed_rich_messages(36, "Stream");
    app.persistence()
        .save_stored_messages(conv_id, &messages)
        .unwrap();

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.select_conversation(conv_id, cx);
            pane.reload_for_test(cx);
        });
    });
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        pane.read(cx).conversation.rows.len() == 36
    })
    .await;

    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            for chunk in [
                json!({"type": "RUN_STARTED", "threadId": conv_id.to_string(), "runId": "r1"}),
                json!({"type": "REASONING_MESSAGE_CONTENT", "delta": "Checking albums"}),
                json!({
                    "type": "TEXT_MESSAGE_CONTENT",
                    "messageId": "stream-msg",
                    "delta": "Initial response line."
                }),
            ] {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "r1".into(),
                        chunk,
                    },
                    cx,
                );
            }
        });
    });
    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1000.), px(460.)));
        window.render_frame(cx);
    })
    .unwrap();

    // User manually scrolls up away from tail.
    cx.update(|cx| pane.update(cx, |pane, cx| pane.scroll_to_item_for_test(4, cx)));
    render(cx, window);
    interact(cx, window, |window, cx| {
        window.scroll(
            "chat-transcript",
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-20.))),
            cx,
        );
    });

    let anchor_before = cx
        .update_window(window, |_, window, cx| {
            assert!(pane.read(cx).scroller_is_scrolled_up(cx));
            assert!(!pane.read(cx).scroller_is_following_tail(cx));
            *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
            window.find("agent-message-user-6").bounds()
        })
        .unwrap();

    // Stream 8 token deltas; each should remeasure ONLY the streaming tail row (index 36), never all rows.
    for token in 0..8 {
        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.inject_wire(
                    AgentStreamWireEvent::Chunk {
                        stream_id: "r1".into(),
                        chunk: json!({
                            "type": "TEXT_MESSAGE_CONTENT",
                            "messageId": "stream-msg",
                            "delta": format!(" token-{token}")
                        }),
                    },
                    cx,
                );
            });
        });
    }
    render(cx, window);

    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        let perf = *view.conversation.perf.borrow();
        assert_eq!(
            perf.scroller_resets, 0,
            "streaming must not reset scroller: {perf:?}"
        );
        assert_eq!(
            perf.scroller_splices, 0,
            "delta must not splice rows: {perf:?}"
        );
        assert_eq!(
            perf.scroller_remeasures, 8,
            "expected 1 targeted remeasure per token delta: {perf:?}"
        );
        assert_eq!(
            perf.scroller_remeasured_items, 8,
            "expected only the tail row remeasured per delta (never all 38 rows): {perf:?}"
        );
        assert!(view.scroller_is_scrolled_up(cx));
        assert!(!view.scroller_is_following_tail(cx));
        assert_eq!(window.find("agent-message-user-6").bounds(), anchor_before);
        assert!(window.find("chat-jump-to-bottom").visible());
    })
    .unwrap();

    // Expand trace disclosure on the streaming assistant message: remeasures only 1 row.
    cx.update(|cx| {
        *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
        pane.update(cx, |pane, cx| {
            pane.toggle_trace("stream-msg", "activity-0", cx);
        });
    });
    render(cx, window);
    cx.update(|cx| {
        let perf = *pane.read(cx).conversation.perf.borrow();
        assert_eq!(perf.scroller_resets, 0);
        assert_eq!(perf.scroller_splices, 0);
        assert_eq!(perf.scroller_remeasures, 1);
        assert_eq!(perf.scroller_remeasured_items, 1);
    });

    // Finish turn & append a new message while still scrolled up: splice without yanking user down.
    cx.update(|cx| {
        *pane.read(cx).conversation.perf.borrow_mut() = TranscriptPerfStats::default();
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "r1".into(),
                    chunk: json!({"type": "RUN_FINISHED", "finishReason": "stop"}),
                },
                cx,
            );
            pane.inject_wire(
                AgentStreamWireEvent::End {
                    stream_id: "r1".into(),
                    error: None,
                },
                cx,
            );
            pane.conversation.optimistic_user = Some("Follow-up while scrolled up".into());
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "r2".into(),
                    chunk: json!({"type": "RUN_STARTED", "threadId": conv_id.to_string(), "runId": "r2"}),
                },
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        let perf = *view.conversation.perf.borrow();
        assert_eq!(perf.scroller_resets, 0);
        assert!(perf.scroller_splices >= 1);
        assert!(view.scroller_is_scrolled_up(cx));
        assert!(!view.scroller_is_following_tail(cx));
        assert_eq!(window.find("agent-message-user-6").bounds(), anchor_before);
        window.click("chat-jump-to-bottom", cx);
    })
    .unwrap();
    render(cx, window);

    // After clicking jump-to-bottom, follow-tail resumes and tracks newly streamed tokens.
    cx.update(|cx| {
        pane.update(cx, |pane, cx| {
            pane.inject_wire(
                AgentStreamWireEvent::Chunk {
                    stream_id: "r2".into(),
                    chunk: json!({
                        "type": "TEXT_MESSAGE_CONTENT",
                        "messageId": "stream-msg-2",
                        "delta": "Back at bottom now!"
                    }),
                },
                cx,
            );
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let view = pane.read(cx);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        assert!(window.try_find("chat-jump-to-bottom").is_none());
        let painted = texts(window);
        assert!(
            painted
                .iter()
                .any(|entry| entry.text().contains("Back at bottom now!")),
            "expected tail reply after jump-to-bottom"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn scroller_session_switch_new_chat_and_rtl_layout_remain_clean(cx: &mut TestAppContext) {
    let Boot {
        window,
        view,
        state,
    } = boot_workbench(cx);
    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1280.), px(640.)));
        window.bounds_changed(cx);
        state.update(cx, |state, cx| {
            state.note_viewport(1280.0, 640.0);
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
        window.render_frame(cx);
    })
    .unwrap();

    let (app, worklist, alpha_tab_id) = cx.read(|cx| {
        let workbench = state.read(cx);
        let tab = workbench
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("default chat tab");
        assert_eq!(tab.run_id, "new");
        (
            workbench.app().clone(),
            workbench.active_worklist_id(),
            tab.id.clone(),
        )
    });
    let (provider_id, alpha_id) = create_test_provider(&app, worklist);
    let beta = app
        .agent_conversation_create(CreateConversationInput {
            provider_id,
            model: Some("llama3.2".into()),
            title: Some("Beta".into()),
            worklist_id: Some(worklist),
        })
        .unwrap();

    app.persistence()
        .save_stored_messages(alpha_id, &seed_rich_messages(44, "Alpha"))
        .unwrap();
    app.persistence()
        .save_stored_messages(beta.id, &seed_rich_messages(10, "Beta"))
        .unwrap();

    let alpha_pane = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&alpha_tab_id)
            .expect("mounted initial chat pane")
            .downcast::<ChatView>()
            .expect("chat view")
    });
    cx.update(|cx| {
        alpha_pane.update(cx, |pane, cx| {
            pane.select_conversation(alpha_id, cx);
            pane.reload_for_test(cx);
        });
    });
    until_loaded(cx, window).await;
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let pane = alpha_pane.read(cx);
        !pane.conversation.loading_latest && pane.conversation.rows.len() == 44
    })
    .await;

    cx.update(|cx| {
        alpha_pane.update(cx, |pane, cx| pane.scroll_to_item_for_test(5, cx));
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        assert_eq!(alpha_pane.read(cx).scroller_item_count(cx), 44);
        assert!(alpha_pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(window.find("chat-jump-to-bottom").visible());
    })
    .unwrap();

    // Selecting Beta from Alpha opens a separate session tab and mounts Beta's tail-following scroller.
    cx.update(|cx| {
        alpha_pane.update(cx, |pane, cx| pane.select_conversation(beta.id, cx));
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .is_some_and(|tab| tab.run_id == session_run_id(beta.id))
    })
    .await;
    render(cx, window);
    let beta_tab_id = cx.read(|cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("active beta tab")
            .id
            .clone()
    });
    assert_ne!(beta_tab_id, alpha_tab_id);
    let beta_pane = cx.read(|cx| {
        view.read(cx)
            .mounted_view_for_test(&beta_tab_id)
            .expect("mounted beta chat pane")
            .downcast::<ChatView>()
            .expect("chat view")
    });
    assert_ne!(beta_pane, alpha_pane);
    cx.wait_for(window, UI_WAIT, |_, cx| {
        let pane = beta_pane.read(cx);
        pane.test_conversation_id() == Some(beta.id)
            && !pane.conversation.loading_latest
            && pane.conversation.rows.len() == 10
    })
    .await;
    render(cx, window);
    let beta_scope = cx.read(|cx| chat_item_scope(state.read(cx), &beta_tab_id));
    cx.update_window(window, |_, window, cx| {
        let view = beta_pane.read(cx);
        assert_eq!(view.scroller_item_count(cx), 10);
        assert!(view.scroller_is_following_tail(cx));
        assert!(!view.scroller_is_scrolled_up(cx));
        assert!(
            window
                .within(beta_scope.clone())
                .try_find("chat-jump-to-bottom")
                .is_none()
        );
        assert!(
            window
                .within(beta_scope.clone())
                .try_find("agent-message-assistant-9")
                .is_some()
        );
        let painted = texts(window);
        assert!(
            painted
                .iter()
                .any(|entry| entry.text().contains("Beta Report 9")),
            "expected Beta tail content"
        );
        assert_eq!(alpha_pane.read(cx).test_conversation_id(), Some(alpha_id));
    })
    .unwrap();

    // Selecting Alpha from Beta focuses Alpha's existing tab with its scroller state at item 5.
    cx.update(|cx| {
        beta_pane.update(cx, |pane, cx| pane.select_conversation(alpha_id, cx));
    });
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .is_some_and(|tab| tab.id == alpha_tab_id)
    })
    .await;
    render(cx, window);
    let alpha_scope = cx.read(|cx| chat_item_scope(state.read(cx), &alpha_tab_id));
    cx.update_window(window, |_, window, cx| {
        let view = alpha_pane.read(cx);
        assert_eq!(view.scroller_item_count(cx), 44);
        assert!(view.scroller_is_scrolled_up(cx));
        assert_eq!(view.scroller_logical_top(cx).unwrap().item_ix, 5);
        assert!(
            window
                .within(alpha_scope.clone())
                .find("chat-jump-to-bottom")
                .visible()
        );
    })
    .unwrap();

    // Test RTL (ar) layout with scrolled-up transcript and jump button inside viewport.
    cx.update(|cx| {
        state.update(cx, |state, cx| state.set_locale(Locale::Ar, cx));
        alpha_pane.update(cx, |pane, cx| {
            pane.sync_active_transcript_scroller(false, cx);
            cx.notify();
        });
    });
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let jump = window
            .within(alpha_scope.clone())
            .find("chat-jump-to-bottom");
        assert!(jump.visible());
        assert_within_viewport(window, &["chat-jump-to-bottom", &alpha_scope]);
        let transcript = window
            .within(alpha_scope.clone())
            .find("chat-transcript")
            .bounds();
        let viewport = window.viewport_size();
        assert!(
            transcript.right() <= viewport.width + px(1.0)
                && transcript.bottom() <= viewport.height + px(1.0),
            "RTL chat-transcript ({transcript:?}) exceeded viewport ({viewport:?})"
        );
        assert_eq!(alpha_pane.read(cx).scroller_item_count(cx), 44);
    })
    .unwrap();

    // Starting a new chat opens a fresh "new" tab with 0 items without clearing Alpha's session.
    cx.update(|cx| alpha_pane.update(cx, |pane, cx| pane.new_chat(cx)));
    cx.wait_for(window, UI_WAIT, |_, cx| {
        state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .is_some_and(|tab| tab.run_id == "new")
    })
    .await;
    render(cx, window);
    cx.update_window(window, |_, window, cx| {
        let new_tab = state
            .read(cx)
            .active_canvas_tab_for_plugin("chat", cx)
            .expect("new chat tab");
        let new_scope = chat_item_scope(state.read(cx), &new_tab.id);
        let new_pane = view
            .read(cx)
            .mounted_view_for_test(&new_tab.id)
            .expect("mounted new chat pane")
            .downcast::<ChatView>()
            .expect("chat view");
        assert_ne!(new_pane, alpha_pane);
        assert_eq!(new_pane.read(cx).test_conversation_id(), None);
        assert_eq!(new_pane.read(cx).scroller_item_count(cx), 0);
        assert!(!new_pane.read(cx).scroller_is_scrolled_up(cx));
        assert!(
            window
                .within(new_scope)
                .try_find("chat-jump-to-bottom")
                .is_none()
        );
        assert_eq!(alpha_pane.read(cx).test_conversation_id(), Some(alpha_id));
        assert_eq!(alpha_pane.read(cx).scroller_item_count(cx), 44);
    })
    .unwrap();
}
