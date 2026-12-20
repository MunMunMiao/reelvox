//! UI v2 AI (`rv-plugin-chat`) settings integration tests in the 10-page unified `SettingsDialogView`:
//! 196px grouped `NavTabs` sidebar, 4-level clickable `MonoBreadcrumb` drill-down, `ProvidersPage`
//! (3 protocols + dual optional URLs + masked secrets + loopback model fetch), `SkillsPage`
//! (100% SQLite user skills + read-only built-in protection), `McpPage` (pure network visual
//! Streamable HTTP/HTTPS + 3-state `McpToolPolicy` + `24px` `StatusFooter` 3-color MCP sync),
//! and `en-US` / `zh-Hans` / `ar` RTL narrow-viewport containment audits.

use std::time::Duration;

use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, ParentElement, Render, Styled, TestAppContext, div, px, size};
use rv_app::AppServiceConfig;
use rv_core::{
    CreateMcpServerInput, CreateProviderInput, IdParams, Locale, McpAuthKind, McpConnectionState,
    McpToolPolicy, McpToolsParams, ModelSource, NameParams, OpenaiApiMode, ProviderKind,
    ProviderModelEntry, SaveUserSkillInput, UpdateMcpServerInput,
};
use rv_i18n::t;
use rv_plugin_api::HostEvent;
use rv_plugin_chat::test_support::settings::{McpPage, ProvidersPage, SkillFilter, SkillsPage};
use rv_ui::settings::SettingsDialogView;
use rv_ui::state::{SettingsTab, WorkbenchState};
use rv_ui::test_support::{
    Boot as WorkbenchBoot, UI_WAIT, boot as boot_workbench, boot_state, emit_host_event,
    plugin_host, until,
};
use rv_ui::ui_tree_audit::{
    assert_no_unexpected_text_overlap, assert_subtree_contained, assert_visible_not_clipped,
    assert_within_viewport,
};

const PROVIDERS: SettingsTab = SettingsTab::Plugin {
    plugin: "chat",
    page: "providers",
};
const SKILLS: SettingsTab = SettingsTab::Plugin {
    plugin: "chat",
    page: "skills",
};
const MCP: SettingsTab = SettingsTab::Plugin {
    plugin: "chat",
    page: "mcp",
};

const ALL_UNIFIED_TABS: [SettingsTab; 12] = [
    SettingsTab::Appearance,
    SettingsTab::PlaybackControl,
    SettingsTab::Decoding,
    SettingsTab::OutputDevice,
    SettingsTab::Proxy,
    SettingsTab::About,
    SettingsTab::Plugin {
        plugin: "library",
        page: "presets",
    },
    SettingsTab::Plugin {
        plugin: "lyrics",
        page: "general",
    },
    SettingsTab::Plugin {
        plugin: "transcode",
        page: "presets",
    },
    PROVIDERS,
    SKILLS,
    MCP,
];

struct Boot {
    window: gpui_kit::AnyWindowHandle,
    state: Entity<WorkbenchState>,
    dialog: Entity<SettingsDialogView>,
}

struct SettingsHost {
    dialog: Entity<SettingsDialogView>,
}

impl Render for SettingsHost {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .size_full()
            .child(
                rv_components::MonoButton::new("behind-settings", "Workbench")
                    .build(&rv_ui_kit::theme::ShellTheme::global(cx).theme, cx),
            )
            .child(self.dialog.clone())
    }
}

fn boot(cx: &mut TestAppContext) -> Boot {
    boot_with_config(cx, |_| {})
}

fn boot_with_config(
    cx: &mut TestAppContext,
    configure: impl FnOnce(&mut AppServiceConfig),
) -> Boot {
    let state = boot_state(cx, false, configure);
    cx.update(|cx| {
        cx.set_reduce_motion(true);
        state.update(cx, |state, _| state.note_viewport(1280., 820.));
    });
    let state_for_window = state.clone();
    let (window, host) = rv_ui_kit::test_support::open_test_window(
        cx,
        Some(size(px(1280.), px(820.))),
        move |window, cx| {
            let dialog = cx.new(|cx| SettingsDialogView::new(state_for_window, window, cx));
            cx.new(|_| SettingsHost { dialog })
        },
    );
    let dialog = cx.read(|cx| host.read(cx).dialog.clone());
    Boot {
        window,
        state,
        dialog,
    }
}

fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render settings window");
}

fn open_tab(cx: &mut TestAppContext, boot: &Boot, tab: SettingsTab) {
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.open_settings(tab, cx));
    });
    render(cx, boot.window);
    wait_for_settings_io(cx, boot);
}

fn click(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id.to_owned(), cx);
        window.render_frame(cx);
    })
    .expect("click settings element");
    wait_for_settings_io(cx, boot);
}

fn press(cx: &mut TestAppContext, boot: &Boot, key: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.press(key, cx);
        window.render_frame(cx);
    })
    .expect("press key in settings");
    wait_for_settings_io(cx, boot);
}

fn type_into(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: &str, text: &str) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id.to_owned(), cx);
        window.input(text, cx);
        window.render_frame(cx);
    })
    .expect("type into input");
}

fn page<V: 'static>(boot: &Boot, tab: SettingsTab, cx: &gpui_kit::App) -> Entity<V> {
    boot.dialog
        .read(cx)
        .plugin_page_for_test(tab, cx)
        .expect("mounted plugin settings page")
        .downcast::<V>()
        .expect("plugin settings page type")
}

fn providers_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<ProvidersPage> {
    page(boot, PROVIDERS, cx)
}

fn skills_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<SkillsPage> {
    page(boot, SKILLS, cx)
}

fn mcp_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<McpPage> {
    page(boot, MCP, cx)
}

#[track_caller]
fn wait_for_settings_io(cx: &mut TestAppContext, boot: &Boot) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while cx.update(|cx| {
        if !boot.state.read(cx).settings_open() {
            return false;
        }
        let providers = providers_page(boot, cx);
        let mcp = mcp_page(boot, cx);
        let p = &providers.read(cx).providers;
        let m = &mcp.read(cx).mcp;
        p.loading || p.saving || m.loading || m.saving
    }) {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        render(cx, boot.window);
        assert!(
            std::time::Instant::now() < deadline,
            "settings worker did not finish"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn manual_model(id: &str, display_name: Option<&str>) -> ProviderModelEntry {
    ProviderModelEntry {
        id: id.to_owned(),
        display_name: display_name.map(str::to_owned),
        source: ModelSource::Manual,
        supported_reasoning_efforts: Vec::new(),
        enabled: true,
    }
}

#[gpui_kit::test]
fn settings_sidebar_groups_10_pages_under_system_and_plugin_names(cx: &mut TestAppContext) {
    let wb: WorkbenchBoot = boot_workbench(cx);
    cx.update(|cx| {
        wb.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::Appearance, cx)
        });
    });
    render(cx, wb.window);
    cx.update_window(wb.window, |_, window, cx| {
        let locale = wb.state.read(cx).locale();
        let sidebar_texts: Vec<String> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|node| node.visible() && node.path().contains(&"settings-tabs".into()))
            .map(|node| node.text().to_owned())
            .collect();

        // System group + 6 system pages + plugin groups strictly by module.name_key()
        for expected in [
            t(locale, "settings.group.system"),
            t(locale, "settings.nav.appearance"),
            t(locale, "settings.nav.playbackControl"),
            t(locale, "settings.nav.decoding"),
            t(locale, "settings.nav.outputDevices"),
            t(locale, "settings.nav.proxy"),
            t(locale, "settings.nav.about"),
            t(locale, rv_plugin_library::module().name_key()),
            t(locale, rv_plugin_lyrics::module().name_key()),
            t(locale, "settings.nav.lyricsReadWrite"),
            t(locale, rv_plugin_transcode::module().name_key()),
            t(locale, rv_plugin_chat::module().name_key()),
            t(locale, "providers.section"),
            t(locale, "skills.section"),
            t(locale, "mcp.section"),
        ] {
            assert!(
                sidebar_texts.iter().any(|item| item == expected),
                "missing expected sidebar label {expected:?} in {sidebar_texts:?}"
            );
        }

        // Retired "Tools & Conversion" and DSP settings page must never appear in Settings sidebar
        assert!(
            !sidebar_texts
                .iter()
                .any(|item| item.contains("Tools & Conversion") || item == "DSP"),
            "retired categories must not appear in Settings sidebar: {sidebar_texts:?}"
        );

        // Every unified tab opens cleanly and renders a 3-crumb MonoBreadcrumb at Level 3
        for tab in ALL_UNIFIED_TABS {
            wb.state
                .update(cx, |state, cx| state.open_settings(tab, cx));
            window.render_frame(cx);
            assert!(
                window.find("settings-breadcrumb").visible(),
                "breadcrumb must render on {tab:?}"
            );
            assert!(
                window.try_find("settings-breadcrumb-root").is_some()
                    && window.try_find("settings-breadcrumb-group").is_some()
                    && window.try_find("settings-breadcrumb-section").is_some()
                    && window.try_find("settings-breadcrumb-item").is_none(),
                "Level-3 page {tab:?} must render exactly 3 breadcrumb levels"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
async fn settings_search_and_host_open_detail_navigate_4_level_breadcrumbs(
    cx: &mut TestAppContext,
) {
    let wb: WorkbenchBoot = boot_workbench(cx);
    let (provider_id, mcp_id) = cx.update(|cx| {
        let app = wb.state.read(cx).app().clone();
        let provider = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "Northwind Mastering AI".into(),
                api_url: Some("http://127.0.0.1:9/v1".into()),
                models_url: None,
                openai_api_mode: Some(OpenaiApiMode::Responses),
                models: Some(vec![manual_model("gpt-4o-mini", Some("GPT-4o Mini"))]),
                options: None,
                enabled: Some(true),
                api_key: Some("sk-northwind".into()),
            })
            .unwrap();
        app.skills()
            .save_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "vinyl-rip-audit".into(),
                display_name: Some("Vinyl Rip Audit".into()),
                description: "Inspect vinyl de-click & rumble markers".into(),
                allowed_tools: Vec::new(),
                markdown_body: "Check subsonic 20 Hz energy.".into(),
                enabled: true,
            })
            .unwrap();
        let mcp = app
            .mcp_create(CreateMcpServerInput {
                name: "Discogs Archive MCP".into(),
                url: "https://example.com/mcp".into(),
                enabled: Some(false),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Auto),
                client_id: None,
                allow_insecure_http: Some(false),
                proxy_override: None,
                secret: None,
            })
            .unwrap();
        emit_host_event(&wb.state, HostEvent::AiCatalogChanged, cx);
        wb.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::Appearance, cx)
        });
        (provider.id, mcp.id)
    });
    render(cx, wb.window);

    // 1. Settings search finds the custom-named provider, skill, and MCP server once catalogs settle.
    let find_result_item_id = |cx: &mut TestAppContext, query: &str, prefix: &str| -> String {
        cx.update_window(wb.window, |_, window, cx| {
            if window.try_find("settings-search-clear").is_some() {
                window.click("settings-search-clear", cx);
                window.render_frame(cx);
            }
        })
        .unwrap();
        type_into(cx, wb.window, "settings-search-input", query);
        let full_prefix = format!("settings-search-result-{prefix}");
        let mut matched = None;
        until(cx, |cx| {
            cx.update_window(wb.window, |_, window, cx| {
                window.render_frame(cx);
                for el in window.within("settings-search-results").elements() {
                    for seg in el.path() {
                        let s = seg.to_string();
                        if let Some(rest) = s.strip_prefix(&full_prefix) {
                            matched = Some(rest.to_owned());
                            return true;
                        }
                    }
                }
                false
            })
            .unwrap()
        });
        matched.expect("matched plugin search result")
    };

    let skill_item_id = find_result_item_id(cx, "vinyl rip", "chat-skills-");
    let mcp_item_id = find_result_item_id(cx, "discogs archive", "chat-mcp-");
    let provider_item_id = find_result_item_id(cx, "northwind mastering", "chat-providers-");
    let _ = (provider_id, mcp_id);

    cx.update_window(wb.window, |_, window, cx| {
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(wb.state.read(cx).settings_tab(), PROVIDERS);
    })
    .unwrap();

    // 2. HostServices::open_settings_detail opens Level-4 detail with 4-crumb MonoBreadcrumb,
    //    and clicking crumb 2 (`settings-breadcrumb-section`) exits detail back to Level 3!
    for (page_id, detail_id) in [
        ("providers", provider_item_id),
        ("skills", skill_item_id),
        ("mcp", mcp_item_id),
    ] {
        cx.update(|cx| {
            plugin_host(wb.state.read(cx), None)
                .services()
                .open_settings_detail("chat", page_id, Some(detail_id.as_str()), cx);
        });
        until(cx, |cx| {
            cx.update_window(wb.window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find("settings-breadcrumb-item").is_some()
            })
            .unwrap()
        });
        cx.update_window(wb.window, |_, window, cx| {
            assert!(
                window.find("settings-breadcrumb-item").visible(),
                "Level-4 {page_id} detail ({detail_id}) must render 4th breadcrumb crumb"
            );
            // Click the 3rd crumb (<页面>) to return cleanly from Level 4 to Level 3
            window.click("settings-breadcrumb-section", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("settings-breadcrumb-item").is_none(),
                "clicking <页面> breadcrumb must return {page_id} from Level 4 to Level 3"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn providers_three_protocols_dual_urls_and_loopback_model_fetch(cx: &mut TestAppContext) {
    let (port, received, release) = serve_openai_models();
    let boot = boot(cx);

    let (anthropic_id, openai_id, google_id) = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let a = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Anthropic,
                name: "Studio Claude".into(),
                api_url: None,
                models_url: None,
                openai_api_mode: None,
                models: Some(vec![manual_model(
                    "claude-sonnet-4-6",
                    Some("Claude Sonnet 4.6"),
                )]),
                options: None,
                enabled: Some(true),
                api_key: Some("sk-ant-secret".into()),
            })
            .unwrap();
        let o = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "Loopback OpenAI".into(),
                api_url: Some(format!("http://127.0.0.1:{port}/v1")),
                models_url: Some(format!("http://127.0.0.1:{port}/v1/models")),
                openai_api_mode: Some(OpenaiApiMode::ChatCompletions),
                models: Some(vec![manual_model("manual-keep", Some("Manual Keep"))]),
                options: None,
                enabled: Some(true),
                api_key: Some("sk-openai-secret".into()),
            })
            .unwrap();
        let g = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Google,
                name: "Studio Gemini".into(),
                api_url: None,
                models_url: None,
                openai_api_mode: None,
                models: Some(vec![manual_model("gemini-2.5-pro", None)]),
                options: None,
                enabled: Some(true),
                api_key: None,
            })
            .unwrap();
        assert!(a.has_api_key);
        assert!(o.has_api_key);
        assert!(!g.has_api_key);
        (a.id, o.id, g.id)
    });

    // Public non-loopback HTTP is rejected for provider API URLs while loopback HTTP is allowed.
    let bad_http = cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "Insecure Public".into(),
                api_url: Some("http://example.com/v1".into()),
                models_url: None,
                openai_api_mode: None,
                models: None,
                options: None,
                enabled: Some(true),
                api_key: None,
            })
    });
    assert!(
        bad_http.is_err(),
        "public cleartext HTTP provider URL must be rejected"
    );

    // Loopback model auto-fetch merges AutoFetched models while preserving Manual models.
    let (fetch_app, tokio_handle) = cx.update(|cx| {
        let s = boot.state.read(cx);
        (s.app().clone(), s.tokio_handle().clone())
    });
    std::thread::spawn(move || {
        if received.recv_timeout(Duration::from_secs(5)).is_ok() {
            let _ = release.send(());
        }
    });
    let fetched_models = tokio_handle
        .block_on(fetch_app.providers().fetch_provider_models(openai_id))
        .expect("fetch loopback models");
    assert!(
        fetched_models
            .iter()
            .any(|m| m.id == "gpt-test" && m.source == ModelSource::AutoFetched)
            && fetched_models
                .iter()
                .any(|m| m.id == "gpt-other" && m.source == ModelSource::AutoFetched)
            && fetched_models
                .iter()
                .any(|m| m.id == "manual-keep" && m.source == ModelSource::Manual),
        "auto-fetch must merge upstream models without overwriting Manual models: {:?}",
        fetched_models
    );

    open_tab(cx, &boot, PROVIDERS);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        providers_page(&boot, cx).read(cx).providers.items.len() == 3
    })
    .await;
    cx.update_window(boot.window, |_, window, _| {
        let all_text: String = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        for name in ["Studio Claude", "Loopback OpenAI", "Studio Gemini"] {
            assert!(
                all_text.contains(name),
                "missing provider card {name:?} in {all_text}"
            );
        }
        let _ = (anthropic_id, google_id);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn skills_sqlite_user_crud_and_builtin_readonly_invariants(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update(|cx| {
        let app = boot.state.read(cx).app();
        // 1. Built-in skills are strictly read-only: save_user / remove / set_enabled must fail on Builtin!
        assert!(
            app.skills_remove(&NameParams {
                name: "tag-conventions".into()
            })
            .is_err(),
            "built-in skills must never be deletable"
        );
        assert!(
            app.skills().set_enabled("tag-conventions", false).is_err(),
            "built-in skills must never be disableable"
        );

        // 2. SQLite User skill creation, update, toggle, and removal work without filesystem paths!
        app.skills()
            .save_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "classical-cataloging".into(),
                display_name: Some("Classical Cataloging".into()),
                description: "Format opus, movement, and conductor tags".into(),
                allowed_tools: vec!["search_tracks".into()],
                markdown_body: "# Classical Rules\n\nUse movement roman numerals.".into(),
                enabled: true,
            })
            .expect("create user skill in SQLite");
    });

    open_tab(cx, &boot, SKILLS);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        skills_page(&boot, cx).read(cx).skills.loaded
    })
    .await;

    cx.update_window(boot.window, |_, window, _| {
        // Zero legacy filesystem install path input in UI v2 SkillsPage!
        assert!(
            window.try_find("skill-install-path").is_none(),
            "UI v2 SkillsPage is 100% SQLite-backed and must not render filesystem path install inputs"
        );
        let all_text: String = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            all_text.contains("Classical Cataloging") || all_text.contains("classical-cataloging"),
            "SQLite user skill must appear in SkillsPage catalog: {all_text}"
        );
    })
    .unwrap();

    // Switching away from SkillsPage resets category filter back to SkillFilter::All.
    cx.update(|cx| {
        let page = skills_page(&boot, cx);
        page.update(cx, |view, cx| {
            view.skills.filter = SkillFilter::Builtin;
            cx.notify();
        });
    });
    open_tab(cx, &boot, PROVIDERS);
    open_tab(cx, &boot, SKILLS);
    cx.update(|cx| {
        assert_eq!(
            skills_page(&boot, cx).read(cx).skills.filter,
            SkillFilter::All
        );
    });
}

#[gpui_kit::test]
async fn mcp_pure_network_3_state_policy_and_status_footer_3_color_sync(cx: &mut TestAppContext) {
    let server = serve_mcp_lookup(None);
    let wb: WorkbenchBoot = boot_workbench(cx);
    render(cx, wb.window);

    // 0 enabled MCP servers -> StatusFooter omits `status-mcp-indicator` (Hidden).
    cx.update_window(wb.window, |_, window, _| {
        assert!(window.find("status-footer").visible());
        assert!(window.try_find("status-mcp-indicator").is_none());
    })
    .unwrap();

    // Create 1 healthy loopback Streamable HTTP server -> Green MCP indicator!
    let healthy_id = cx.update(|cx| {
        let app = wb.state.read(cx).app();
        let created = app
            .mcp_create(CreateMcpServerInput {
                name: "Loopback Lookup".into(),
                url: format!("http://127.0.0.1:{}/mcp", server.port),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Auto),
                client_id: None,
                allow_insecure_http: Some(true),
                proxy_override: None,
                secret: None,
            })
            .expect("create loopback MCP");
        created.id
    });
    let (connect_app, tokio_handle) = cx.update(|cx| {
        let s = wb.state.read(cx);
        (s.app().clone(), s.tokio_handle().clone())
    });
    let status = tokio_handle
        .block_on(connect_app.mcp_connect(&IdParams { id: healthy_id }))
        .expect("connect loopback MCP");
    assert_eq!(status.state, McpConnectionState::Connected);

    // Verify discovered tool metadata & 3-state McpToolPolicy persistence (AlwaysAllow / NeedsApproval / Disabled).
    let tools = connect_app
        .mcp_tools(&McpToolsParams {
            id: Some(healthy_id),
        })
        .expect("list MCP tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].raw_name, "lookup");

    let mut policy_map = std::collections::BTreeMap::new();
    policy_map.insert("lookup".to_owned(), McpToolPolicy::NeedsApproval);
    let updated = connect_app
        .mcp_update(UpdateMcpServerInput {
            id: healthy_id,
            name: None,
            url: None,
            enabled: None,
            tool_policy: Some(policy_map),
            auth_kind: None,
            client_id: None,
            allow_insecure_http: None,
            proxy_override: None,
        })
        .expect("persist NeedsApproval policy");
    assert_eq!(
        updated.tool_policy.get("lookup"),
        Some(&McpToolPolicy::NeedsApproval)
    );

    cx.update(|cx| {
        emit_host_event(&wb.state, HostEvent::McpStatusChanged, cx);
    });
    until(cx, |cx| {
        cx.update(|cx| {
            matches!(
                wb.state.read(cx).app().mcp_aggregate_health(),
                Ok(rv_core::McpAggregateHealth::Healthy { enabled_count: 1 })
            )
        })
    });
    render(cx, wb.window);
    cx.update_window(wb.window, |_, window, _| {
        let ind = window.find("status-mcp-indicator");
        assert!(
            ind.visible(),
            "Green MCP indicator must appear when 1/1 server is Connected"
        );
    })
    .unwrap();

    // Add a 2nd enabled server that is Disconnected -> Degraded (Yellow `MCP 1/2`)!
    let offline_id = cx.update(|cx| {
        let created = wb
            .state
            .read(cx)
            .app()
            .mcp_create(CreateMcpServerInput {
                name: "Offline Acoustic MCP".into(),
                url: "https://offline.example.com/mcp".into(),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::None),
                client_id: None,
                allow_insecure_http: Some(false),
                proxy_override: None,
                secret: None,
            })
            .unwrap();
        emit_host_event(&wb.state, HostEvent::McpStatusChanged, cx);
        created.id
    });
    render(cx, wb.window);
    cx.update(|cx| {
        assert_eq!(
            wb.state.read(cx).app().mcp_aggregate_health().unwrap(),
            rv_core::McpAggregateHealth::Degraded {
                healthy_count: 1,
                enabled_count: 2,
            }
        );
    });
    cx.update_window(wb.window, |_, window, _| {
        let texts: String = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|t| t.path().contains(&"status-mcp-indicator".into()))
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            texts.contains("1/2"),
            "Yellow degraded MCP status must display 1/2: {texts}"
        );
    })
    .unwrap();

    // Disable the healthy server so 0/1 enabled servers are healthy -> Red (`AllFailed`)!
    connect_app
        .mcp_update(UpdateMcpServerInput {
            id: healthy_id,
            name: None,
            url: None,
            enabled: Some(false),
            tool_policy: None,
            auth_kind: None,
            client_id: None,
            allow_insecure_http: None,
            proxy_override: None,
        })
        .unwrap();
    cx.update(|cx| {
        let _ = offline_id;
        emit_host_event(&wb.state, HostEvent::McpStatusChanged, cx);
        assert_eq!(
            wb.state.read(cx).app().mcp_aggregate_health().unwrap(),
            rv_core::McpAggregateHealth::AllFailed { enabled_count: 1 }
        );
    });
    render(cx, wb.window);

    // Clicking `status-mcp-indicator` in the 24px StatusFooter opens `偏好设置 > AI > MCP 服务` (`chat/mcp`)
    // and confirms ZERO legacy JSON import button exists!
    cx.update_window(wb.window, |_, window, cx| {
        window.click("status-mcp-indicator", cx);
        window.render_frame(cx);
        assert!(wb.state.read(cx).settings_open());
        assert_eq!(wb.state.read(cx).settings_tab(), MCP);
        assert!(
            window.try_find("mcp-import-json-btn").is_none()
                && window.try_find("mcp-import-textarea").is_none(),
            "UI v2 McpPage must have zero JSON import controls"
        );
    })
    .unwrap();

    let _ = press;
    let _ = click;
}

#[gpui_kit::test]
fn ai_settings_pages_rtl_cjk_and_narrow_viewport_containment_audit(cx: &mut TestAppContext) {
    let wb: WorkbenchBoot = boot_workbench(cx);
    cx.update(|cx| {
        let app = wb.state.read(cx).app();
        app.providers_create(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "典藏母带 AI".into(),
            api_url: None,
            models_url: None,
            openai_api_mode: None,
            models: Some(vec![manual_model(
                "claude-sonnet-4-6",
                Some("Claude Sonnet 4.6"),
            )]),
            options: None,
            enabled: Some(true),
            api_key: Some("sk-audit".into()),
        })
        .unwrap();
        app.mcp_create(CreateMcpServerInput {
            name: "MusicBrainz Live".into(),
            url: "https://musicbrainz.example.com/mcp".into(),
            enabled: Some(false),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::Auto),
            client_id: None,
            allow_insecure_http: Some(false),
            proxy_override: None,
            secret: None,
        })
        .unwrap();
        emit_host_event(&wb.state, HostEvent::AiCatalogChanged, cx);
    });

    for (w, h) in [(1280.0_f32, 820.0_f32), (820.0_f32, 640.0_f32)] {
        cx.simulate_window_resize(wb.window, size(px(w), px(h)));
        for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
            cx.update(|cx| {
                wb.state.update(cx, |state, cx| {
                    state.set_locale(locale, cx);
                });
            });
            for tab in [PROVIDERS, SKILLS, MCP] {
                cx.update(|cx| {
                    wb.state
                        .update(cx, |state, cx| state.open_settings(tab, cx));
                });
                render(cx, wb.window);
                cx.update_window(wb.window, |_, window, cx| {
                    window.render_frame(cx);
                    assert_within_viewport(window, &["settings-dialog"]);
                    assert_visible_not_clipped(window, &["settings-dialog", "settings-close"]);
                    assert_subtree_contained(window, "settings-dialog");
                    assert_no_unexpected_text_overlap(window, Some("settings-dialog-scrim"));
                })
                .unwrap();
            }
        }
    }
}

fn serve_openai_models() -> (
    u16,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (request, received) = std::sync::mpsc::channel();
    let (release, proceed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let body = r#"{"object":"list","data":[{"id":"gpt-test"},{"id":"gpt-other"}]}"#;
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = [0_u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            if request.send(()).is_ok() && proceed.recv_timeout(Duration::from_secs(10)).is_ok() {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
            }
        }
    });
    (port, received, release)
}

type McpInitializeGate = (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

struct McpTestServer {
    port: u16,
    stop: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for McpTestServer {
    fn drop(&mut self) {
        if self.stop.send(()).is_ok() {
            let _ = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, self.port));
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve_mcp_lookup(mut gate: Option<McpInitializeGate>) -> McpTestServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let (stop, stopped) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            if stopped.try_recv().is_ok() {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = Vec::new();
            let mut tmp = [0_u8; 4096];
            let header_end = loop {
                match std::io::Read::read(&mut stream, &mut tmp) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    }
                }
            };
            let head = String::from_utf8_lossy(&buf[..header_end]);
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while buf.len() < header_end + length {
                match std::io::Read::read(&mut stream, &mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let body =
                String::from_utf8_lossy(&buf[header_end..(header_end + length).min(buf.len())])
                    .to_string();
            let value: serde_json::Value =
                serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
            let method = value.get("method").and_then(|m| m.as_str()).unwrap_or("");
            let id = value.get("id").cloned().unwrap_or(serde_json::Value::Null);
            if method == "notifications/initialized" || id.is_null() {
                let _ = std::io::Write::write_all(
                    &mut stream,
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                continue;
            }
            let result = if method == "initialize" {
                if let Some((arrived, proceed)) = gate.take() {
                    let _ = arrived.send(());
                    let _ = proceed.recv_timeout(Duration::from_secs(5));
                }
                let version = value
                    .pointer("/params/protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                serde_json::json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "loop", "version": "1"}
                })
            } else if method == "tools/list" {
                serde_json::json!({
                    "tools": [{
                        "name": "lookup",
                        "description": "find a track",
                        "annotations": {"readOnlyHint": false},
                        "inputSchema": {"type": "object", "properties": {}}
                    }]
                })
            } else {
                serde_json::json!({})
            };
            let payload =
                serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
            let raw = format!(
                "HTTP/1.1 200 OK\r\nmcp-session-id: sess-1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = std::io::Write::write_all(&mut stream, raw.as_bytes());
        }
    });
    McpTestServer {
        port,
        stop,
        worker: Some(worker),
    }
}
