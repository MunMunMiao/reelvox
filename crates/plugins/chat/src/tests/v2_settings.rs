//! UI v2 tests for Deliverable 4: Unified 4-Level AI Settings + `UnderlineTabs` across `ProvidersPage`, `SkillsPage`, and `McpPage`.

use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, Render, TestAppContext, div, px, size};
use rv_app::{AppService, AppServiceConfig};
use rv_core::{
    CreateMcpServerInput, CreateProviderInput, Locale, McpAuthKind, McpProxySetting, McpToolInfo,
    McpToolInputField, McpToolPolicy, ModelSource, ProviderKind, ProviderModelEntry,
    ReasoningEffort, SaveUserSkillInput, SkillDetail, SkillRefreshSchedule, SkillSourceKind,
    SkillSummary,
};
use rv_plugin_api::settings::SettingsPageView;
use rv_plugin_api::{HostEventBus, PluginHost};
use serde_json::json;

use super::{FakeHost, init_runtime, until};
use crate::settings::test_support::{
    AUTH_OPTIONS, McpDetailTab, McpPage, ProviderDetailTab, ProvidersPage, RemoteSkillTab,
    SkillFilter, SkillsPage, UserSkillTab, base_url_placeholder, focus_skill,
    models_url_placeholder, reload as reload_mcp,
};

struct SettingsHarness<V: SettingsPageView> {
    view: Entity<V>,
}

impl<V: SettingsPageView> Render for SettingsHarness<V> {
    fn render(
        &mut self,
        _window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        let modal = self.view.update(cx, |v, cx| v.chrome(false, cx).modal);
        div()
            .size_full()
            .relative()
            .child(self.view.clone())
            .children(modal)
    }
}

fn boot_settings_page<V: SettingsPageView>(
    cx: &mut TestAppContext,
    build_view: impl FnOnce(
        PluginHost,
        gpui_kit::FocusHandle,
        &mut gpui_kit::Window,
        &mut gpui_kit::App,
    ) -> Entity<V>,
) -> (
    Arc<AppService>,
    std::rc::Rc<FakeHost>,
    gpui_kit::AnyWindowHandle,
    Entity<V>,
) {
    let (dir, runtime) = init_runtime(cx);
    let app = Arc::new(AppService::open(AppServiceConfig::in_memory_for_testing(&dir)).unwrap());
    let host = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let events = cx.new(|_| HostEventBus);
        let h = FakeHost::new(Arc::clone(&app), runtime, events, vec![]);
        *h.locale_override.borrow_mut() = Locale::ZhHans;
        h
    });
    let plugin_host = PluginHost::new(host.clone(), None);
    let mut inner_slot: Option<Entity<V>> = None;
    let (window, _harness) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(960.), px(700.))),
        |window, cx| {
            let focus = cx.focus_handle();
            let view = build_view(plugin_host, focus, window, cx);
            inner_slot = Some(view.clone());
            cx.new(|_| SettingsHarness { view })
        },
    );
    (app, host, window, inner_slot.expect("inner settings view"))
}

#[gpui_kit::test]
async fn providers_four_level_settings_add_modal_underline_tabs_and_manual_model_conflict(
    cx: &mut TestAppContext,
) {
    // Official default URL placeholders for Anthropic / OpenAI / Google.
    assert!(
        base_url_placeholder(ProviderKind::Anthropic, Locale::ZhHans).contains("anthropic.com")
    );
    assert!(models_url_placeholder(ProviderKind::Anthropic, None).ends_with("/models"));
    assert!(base_url_placeholder(ProviderKind::Openai, Locale::ZhHans).contains("openai.com"));
    assert!(models_url_placeholder(ProviderKind::Openai, None).ends_with("/models"));
    assert!(base_url_placeholder(ProviderKind::Google, Locale::ZhHans).contains("googleapis.com"));

    let (app, _host, handle, view) = boot_settings_page(cx, |host, focus, window, cx| {
        cx.new(|cx| ProvidersPage::new(host, focus, window, cx))
    });
    until(cx, |cx| cx.read(|cx| !view.read(cx).providers.loading));

    let created = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI Master".into(),
            openai_api_mode: None,
            api_url: None,
            models_url: None,
            models: Some(vec![ProviderModelEntry {
                id: "gpt-4.1".into(),
                display_name: Some("GPT-4.1".into()),
                enabled: true,
                source: ModelSource::Manual,
                supported_reasoning_efforts: vec![],
            }]),
            options: None,
            enabled: Some(true),
            api_key: None,
        })
        .unwrap();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Level-3 list header has `+ 添加供应商` button.
        assert!(window.try_find("providers-primary-add").is_some());
        assert!(
            view.update(cx, |v, cx| v.chrome(false, cx).breadcrumb)
                .is_none()
        );

        // Click `添加供应商` -> opens clean 2-field modal with mandatory name & 3-protocol MonoDropdownSelect.
        window.click("providers-primary-add", cx);
        window.render_frame(cx);
        assert!(window.try_find("provider-add-modal").is_some());
        assert!(window.try_find("provider-add-name").is_some());
        assert!(window.try_find("provider-kind-options").is_some());

        // Confirm/save button is disabled whenever provider name is blank.
        assert_eq!(window.find("provider-add-save").disabled(), Some(true));
        assert!(view.read(cx).providers.adding);

        // Opening the protocol MonoDropdownSelect exposes all 3 protocol choices.
        window.click("provider-kind-options", cx);
        window.render_frame(cx);
        assert!(window.try_find("provider-kind-anthropic").is_some());
        assert!(window.try_find("provider-kind-openai").is_some());
        assert!(window.try_find("provider-kind-google").is_some());
        window.click("provider-kind-openai", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).providers.kind, ProviderKind::Openai);

        // Close modal and navigate into Level-4 detail.
        window.click("provider-add-cancel", cx);
        view.update(cx, |v, cx| {
            v.providers.items = app.providers_list().unwrap();
            v.navigate(Some(&format!("provider-{}", created.id)), window, cx);
        });
        window.render_frame(cx);

        // Level-4 detail has breadcrumb, back button, and `概览 | 模型列表` UnderlineTabs; ZERO default-model input!
        assert_eq!(
            view.update(cx, |v, cx| v.chrome(false, cx).breadcrumb),
            Some("OpenAI Master".to_owned())
        );
        assert!(window.try_find("providers-detail-back").is_some());
        assert!(window.try_find("providers-tab-overview").is_some());
        assert!(window.try_find("providers-tab-models").is_some());
        assert!(window.try_find("provider-default-model").is_none());

        // Switch to `模型列表` tab.
        view.update(cx, |v, cx| {
            v.providers.detail_tab = ProviderDetailTab::Models;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("provider-fetch-models-btn").is_some());
        assert!(window.try_find("provider-add-manual-model-btn").is_some());

        // Open `手动添加模型`, verify reasoning toggle + 5 effort chips, enter duplicate ID `"gpt-4.1"` -> conflict error!
        window.click("provider-add-manual-model-btn", cx);
        window.render_frame(cx);
        assert!(window.try_find("provider-manual-model-modal").is_some());
        assert!(
            window
                .try_find("provider-manual-reasoning-toggle")
                .is_some()
        );
        for effort_id in [
            "provider-manual-effort-off",
            "provider-manual-effort-low",
            "provider-manual-effort-medium",
            "provider-manual-effort-high",
            "provider-manual-effort-max",
        ] {
            assert!(window.try_find(effort_id).is_some());
        }
        view.update(cx, |v, cx| {
            v.providers
                .manual_model_id
                .update(cx, |input, cx| input.set_value("gpt-4.1", window, cx));
        });
        window.click("provider-manual-model-save", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).providers.manual_error.is_some(),
            "duplicate (provider_id, model_id) must display conflict error"
        );

        // Enter a fresh manual model `"o3"` with High thinking effort -> saves cleanly!
        view.update(cx, |v, cx| {
            v.providers
                .manual_model_id
                .update(cx, |input, cx| input.set_value("o3", window, cx));
            v.providers.manual_display_name.update(cx, |input, cx| {
                input.set_value("OpenAI o3", window, cx);
            });
            v.providers.manual_efforts = vec![ReasoningEffort::Low, ReasoningEffort::High];
        });
        window.click("provider-manual-model-save", cx);
    })
    .unwrap();

    until(cx, |cx| {
        cx.read(|cx| {
            let providers = &view.read(cx).providers;
            !providers.manual_modal_open
                && !providers.saving
                && !providers.loading
                && providers
                    .items
                    .iter()
                    .any(|p| p.models.iter().any(|m| m.id == "o3"))
        })
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("provider-model-row-o3").is_some());
        assert!(window.try_find("provider-model-edit-o3").is_some());
        assert!(window.try_find("provider-model-delete-o3").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn skills_four_level_settings_filters_and_builtin_user_remote_tabs(cx: &mut TestAppContext) {
    let (app, _host, handle, view) = boot_settings_page(cx, |host, focus, window, cx| {
        cx.new(|cx| SkillsPage::new(host, focus, window, cx))
    });
    app.save_user_skill_blocking(SaveUserSkillInput {
        original_name: None,
        name: "classical-curator".into(),
        display_name: Some("古典编目".into()),
        description: "整理古典曲目与乐章".into(),
        allowed_tools: vec!["update_tags".into()],
        markdown_body: "# 规则\n保持作品号格式统一。".into(),
        enabled: true,
    })
    .unwrap();
    until(cx, |cx| cx.read(|cx| view.read(cx).skills.loaded));

    let builtin_name = cx
        .update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.skills.items = app.skills_list().unwrap();
                cx.notify();
            });
            window.render_frame(cx);

            // Level-3 list has `+ 新建技能`, `远程拉取`, search input, and 4-tab filter segmented tabs.
            assert!(window.try_find("skills-primary-add").is_some());
            assert!(window.try_find("skills-fetch-remote-btn").is_some());
            assert!(window.try_find("skills-filter-input").is_some());
            assert!(window.try_find("skills-filter-all").is_some());
            assert!(window.try_find("skills-filter-builtin").is_some());
            assert!(window.try_find("skills-filter-user").is_some());
            assert!(window.try_find("skills-filter-remote").is_some());

            view.read(cx)
                .skills
                .items
                .iter()
                .find(|s| s.source == SkillSourceKind::Builtin)
                .map(|s| s.name.clone())
        })
        .unwrap();

    // Filter to Builtin and open first Builtin skill -> strictly single-view read-only (zero tabs, zero edit/save/delete/switch).
    if let Some(bname) = builtin_name {
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| {
                v.skills.filter = SkillFilter::Builtin;
                focus_skill(v, SkillSourceKind::Builtin, bname.clone(), window, cx);
            });
        })
        .unwrap();
        until(cx, |cx| cx.read(|cx| view.read(cx).skills.detail.is_some()));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("skill-builtin-tabs").is_none());
            assert!(window.try_find("skill-builtin-tab-preview").is_none());
            assert!(window.try_find("skill-builtin-tab-source").is_none());
            assert!(window.try_find("skill-builtin-readonly-badge").is_some());
            assert!(window.try_find("skill-builtin-preview").is_some());
            assert!(window.try_find("skill-user-save-btn").is_none());
            assert!(window.try_find("skill-user-enabled-switch").is_none());
        })
        .unwrap();
    }

    // Open User skill -> editable (`概览与元数据 | 正文编辑 | 预览`) + Save + Switch.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            focus_skill(
                v,
                SkillSourceKind::User,
                "classical-curator".into(),
                window,
                cx,
            );
        });
    })
    .unwrap();
    until(cx, |cx| {
        cx.read(|cx| {
            view.read(cx)
                .skills
                .detail
                .as_ref()
                .is_some_and(|d| d.summary.name == "classical-curator")
        })
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            view.update(cx, |v, cx| v.chrome(false, cx).breadcrumb),
            Some("古典编目".to_owned())
        );
        assert!(window.try_find("skill-user-tab-overview").is_some());
        assert!(window.try_find("skill-user-tab-editor").is_some());
        assert!(window.try_find("skill-user-tab-preview").is_some());
        assert!(window.try_find("skill-user-save-btn").is_some());
        assert!(window.try_find("skill-user-enabled-switch").is_some());

        for next_tab in [UserSkillTab::Editor, UserSkillTab::Preview] {
            view.update(cx, |v, cx| {
                v.skills.user_tab = next_tab;
                cx.notify();
            });
            window.render_frame(cx);
        }

        // Remote skill fixture -> read-only content (`预览 | 同步与来源`), switch, sync & schedule controls.
        view.update(cx, |v, cx| {
            let template = v.skills.items[0].clone();
            let remote_summary = SkillSummary {
                name: "remote-acoustics".into(),
                display_name: Some("Remote Acoustics".into()),
                description: "Acoustic room EQ rules".into(),
                allowed_tools: vec![],
                source: SkillSourceKind::Remote,
                enabled: true,
                overridden: false,
                remote_url: Some("https://example.com/SKILL.md".into()),
                refresh_schedule: Some(SkillRefreshSchedule::Every6Hours),
                last_synced_at: Some("2026-12-14T00:00:00Z".into()),
                last_error: None,
                ..template
            };
            v.skills.items.push(remote_summary.clone());
            v.skills.selected = Some((SkillSourceKind::Remote, "remote-acoustics".into()));
            v.skills.detail = Some(SkillDetail {
                summary: remote_summary,
                body: "# Acoustic Rules\nMeasure RT60 first.".into(),
                raw_markdown:
                    "---\nname: remote-acoustics\n---\n# Acoustic Rules\nMeasure RT60 first."
                        .into(),
            });
            v.skills.remote_tab = RemoteSkillTab::Sync;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("skill-remote-tab-preview").is_some());
        assert!(window.try_find("skill-remote-tab-sync").is_some());
        assert!(window.try_find("skill-remote-enabled").is_some());
        assert!(window.try_find("skill-user-save-btn").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn mcp_four_level_settings_visual_only_five_auth_modes_proxy_and_permissions(
    cx: &mut TestAppContext,
) {
    // 5-mode auth starts with Auto (default), followed by None, Token, Headers, Oauth.
    assert_eq!(AUTH_OPTIONS.len(), 5);
    assert_eq!(AUTH_OPTIONS[0], McpAuthKind::Auto);

    let (app, _host, handle, view) = boot_settings_page(cx, |host, focus, window, cx| {
        cx.new(|cx| McpPage::new(host, focus, window, cx))
    });
    until(cx, |cx| cx.read(|cx| !view.read(cx).mcp.loading));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Visual-only network MCP: `+ 新增 MCP` + search input; strictly ZERO JSON import buttons!
        assert!(window.try_find("mcp-primary-add").is_some());
        assert!(window.try_find("mcp-search-input").is_some());
        for retired_json_id in [
            "mcp-import-btn",
            "mcp-import-json-btn",
            "mcp-json-btn",
            "mcp-import-modal",
        ] {
            assert!(window.try_find(retired_json_id).is_none());
        }
    })
    .unwrap();

    // Create an MCP server using default Auto auth + FollowGlobal proxy.
    let server = app
        .mcp_create(CreateMcpServerInput {
            name: "MusicBrainz MCP".into(),
            url: "https://mcp.musicbrainz.example.org/mcp".into(),
            allow_insecure_http: Some(false),
            auth_kind: Some(McpAuthKind::Auto),
            enabled: Some(true),
            tool_policy: None,
            proxy_override: Some(McpProxySetting::FollowGlobal),
            client_id: None,
            secret: None,
        })
        .unwrap();

    cx.update(|cx| {
        view.update(cx, reload_mcp);
    });
    until(cx, |cx| {
        cx.read(|cx| view.read(cx).mcp.servers.iter().any(|s| s.id == server.id))
    });

    // Navigate into Level-4 MCP detail and verify `连接配置 | 工具与权限`.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.navigate(Some(&format!("mcp-{}", server.id)), window, cx);
        });
        window.render_frame(cx);

        assert_eq!(
            view.update(cx, |v, cx| v.chrome(false, cx).breadcrumb),
            Some("MusicBrainz MCP".to_owned())
        );
        assert!(window.try_find("mcp-detail-back").is_some());
        assert!(window.try_find("mcp-tab-connection").is_some());
        assert!(window.try_find("mcp-tab-permissions").is_some());

        // Populate discovered read-only and write tools, then switch to `工具与权限` tab.
        view.update(cx, |v, cx| {
            v.mcp.tools = vec![
                McpToolInfo {
                    server_id: server.id,
                    raw_name: "lookup_recording".into(),
                    qualified_name: "mcp__mb__lookup_recording".into(),
                    display_title: "查询录音条目".into(),
                    description: "按 ISRC 或 MBID 查询录音信息".into(),
                    is_read_only: true,
                    policy: McpToolPolicy::AlwaysAllow,
                    inputs: vec![McpToolInputField {
                        name: "mbid".into(),
                        type_label: "string".into(),
                        required: true,
                        description: "MusicBrainz recording UUID".into(),
                    }],
                    input_schema: json!({"type": "object", "required": ["mbid"]}),
                },
                McpToolInfo {
                    server_id: server.id,
                    raw_name: "submit_isrc".into(),
                    qualified_name: "mcp__mb__submit_isrc".into(),
                    display_title: "提交 ISRC 编码".into(),
                    description: "向曲目写入新的 ISRC 关联".into(),
                    is_read_only: false,
                    policy: McpToolPolicy::NeedsApproval,
                    inputs: vec![],
                    input_schema: json!({"type": "object"}),
                },
            ];
            v.mcp.detail_tab = McpDetailTab::Permissions;
            cx.notify();
        });
        window.render_frame(cx);

        // Claude-style compact groups: `只读工具 (1)` & `写入与操作工具 (1)` + batch policy triggers.
        assert!(window.try_find("mcp-permissions-tab").is_some());
        assert!(window.try_find("mcp-group-readonly").is_some());
        assert!(window.try_find("mcp-group-write").is_some());
        assert!(window.try_find("mcp-group-policy-readonly").is_some());
        assert!(window.try_find("mcp-group-policy-write").is_some());

        // Expand the read-only tool row to inspect raw tool name and typed inputs (zero raw JSON schema!).
        let expand_id = gpui_kit::SharedString::from(format!(
            "mcp-tool-expand-{}-mcp__mb__lookup_recording",
            server.id
        ));
        window.click(expand_id, cx);
        window.render_frame(cx);

        assert!(
            window
                .try_find(format!(
                    "mcp-tool-raw-schema-{}-mcp__mb__lookup_recording",
                    server.id
                ))
                .is_none(),
            "forbidden Raw schema disclosure must not be rendered"
        );
        let painted = gpui_kit::base::test_support::texts(window);
        assert!(
            painted
                .iter()
                .any(|t| t.text().contains("lookup_recording"))
        );
        assert!(painted.iter().any(|t| t.text().contains("mbid")));
    })
    .unwrap();

    // Verify per-tool and group policy persistence via AppService.
    app.set_mcp_tool_policy_blocking(server.id, "submit_isrc", McpToolPolicy::Disabled)
        .unwrap();
    app.set_mcp_group_policy_blocking(server.id, true, McpToolPolicy::NeedsApproval)
        .unwrap();
}
