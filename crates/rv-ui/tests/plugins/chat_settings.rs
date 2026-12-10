//! Chat settings integration tests in an in-memory workbench.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::Styled;
use gpui_kit::test::{TestAppContextExt, TestInput, TestWindowExt};
use gpui_kit::{
    AppContext, ElementId, ElementInputHandler, Entity, EntityInputHandler, Focusable,
    ParentElement, Render, Role, ScrollDelta, TestAppContext, div, point, px, size,
};
use rv_app::AppServiceConfig;
use rv_core::{
    BackendEvent, CreateMcpServerInput, CreateProviderInput, IdParams, Locale, McpAuthKind,
    McpConnectionState, McpToolsParams, NameParams, PlaybackMode, ProviderKind, SUPPORTED_LOCALES,
    SettingsPatch, SkillSourceKind, ThemePreference,
};
use rv_i18n::t;

use rv_plugin_api::settings::entity_id_suffix;
use rv_plugin_chat::test_support::settings::*;
use rv_ui::settings::SettingsDialogView;
use rv_ui::settings::test_support::settings_accesskit;
use rv_ui::state::{SettingsTab, WorkbenchState};
use rv_ui::test_support::{UI_WAIT, boot as boot_workbench, boot_state, until};
use rv_ui_kit::theme;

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
const LYRICS: SettingsTab = SettingsTab::Plugin {
    plugin: "lyrics",
    page: "general",
};
const TABS: [SettingsTab; 8] = [
    SettingsTab::General,
    SettingsTab::Appearance,
    SettingsTab::Playback,
    SettingsTab::About,
    PROVIDERS,
    SKILLS,
    MCP,
    LYRICS,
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
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        div()
            .size_full()
            .child(gpui_kit::base::Button::new("behind-settings").child("Workbench"))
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

fn press(cx: &mut TestAppContext, boot: &Boot, key: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.press(key, cx);
    })
    .expect("send key to the settings window");
    wait_for_settings_io(cx, boot);
    render(cx, boot.window);
}

fn render(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render");
}

fn open_tab(cx: &mut TestAppContext, boot: &Boot, tab: SettingsTab) {
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.open_settings(tab, cx));
    });
    render(cx, boot.window);
    wait_for_settings_io(cx, boot);
    if tab == SKILLS {
        cx.run_until_parked();
        render(cx, boot.window);
    }
}

fn click(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    wait_for_settings_io(cx, boot);
    let window = boot.window;
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
    })
    .expect("click");
    wait_for_settings_io(cx, boot);
    render(cx, window);
}

fn scroll_to_bottom(cx: &mut TestAppContext, boot: &Boot, id: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.scroll(
            id.to_owned(),
            ScrollDelta::Pixels(point(px(0.), px(-10_000.))),
            cx,
        );
        window.render_frame(cx);
    })
    .expect("scroll the settings window");
}

fn scroll_into_view(cx: &mut TestAppContext, boot: &Boot, container: &str, target: &str) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let box_bounds = window.find(container.to_owned()).bounds();
        let target_bounds = window.find(target.to_owned()).bounds();
        let delta_y = if target_bounds.bottom() > box_bounds.bottom() {
            box_bounds.bottom() - target_bounds.bottom() - px(16.)
        } else if target_bounds.top() < box_bounds.top() {
            box_bounds.top() - target_bounds.top() + px(16.)
        } else {
            px(0.)
        };
        if delta_y != px(0.) {
            window.scroll(
                container.to_owned(),
                ScrollDelta::Pixels(point(px(0.), delta_y)),
                cx,
            );
            window.render_frame(cx);
        }
    })
    .expect("scroll target into view");
}

fn label_of(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: &str) -> String {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).label().unwrap_or_default().to_string()
    })
    .expect("label")
}

fn painted_text(window: &gpui_kit::Window, id: &str) -> Vec<String> {
    let id = ElementId::from(id.to_owned());
    gpui_kit::base::test_support::texts(window)
        .into_iter()
        .filter(|text| text.visible() && text.path().contains(&id))
        .map(|text| text.text().to_owned())
        .collect()
}

async fn wait_for_element(cx: &mut TestAppContext, boot: &Boot, id: &'static str) {
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find(id).is_some()
    })
    .await;
}

fn painted_quads(window: &gpui_kit::Window) -> Vec<gpui_kit::Quad> {
    #[cfg(feature = "gpui-fast")]
    {
        fn collect(scene: &gpui_kit::Scene, out: &mut Vec<gpui_kit::Quad>) {
            out.extend(scene.quads.iter().cloned());
            for frame in &scene.layers.frames {
                if let Some(child) = frame.content.scene() {
                    collect(child, out);
                }
            }
        }
        let mut quads = Vec::new();
        collect(window.painted_scene(), &mut quads);
        quads
    }
    #[cfg(not(feature = "gpui-fast"))]
    {
        window.painted_quads()
    }
}

fn assert_secondary_border(window: &gpui_kit::Window, id: &str, theme: theme::MonoTheme) {
    let bounds = window
        .find(id.to_owned())
        .bounds()
        .scale(window.scale_factor());
    let quads = painted_quads(window);
    assert!(
        rv_ui::test_support::has_fill(window, id.to_owned(), theme.surface_button),
        "{id} must paint the Secondary fill"
    );
    assert!(
        quads.iter().any(|quad| quad.bounds == bounds
            && quad.border_color == theme.border_strong
            && quad.border_widths == gpui_kit::Edges::all(px(1.).scale(window.scale_factor()))),
        "{id} must paint the same strong Secondary border in both themes"
    );
}

fn resize_settings(cx: &mut TestAppContext, boot: &Boot, width: f32, height: f32) {
    cx.update_window(boot.window, |_, window, cx| {
        window.resize(size(px(width), px(height)));
        window.bounds_changed(cx);
        boot.state.update(cx, |state, _| {
            state.note_viewport(f64::from(width), f64::from(height))
        });
        window.render_frame(cx);
    })
    .expect("resize the settings window");
}

fn type_into(cx: &mut TestAppContext, window: gpui_kit::AnyWindowHandle, id: &str, text: &str) {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.input(text, cx);
    })
    .expect("type");
    render(cx, window);
}

fn tab_id(tab: SettingsTab) -> String {
    match tab {
        SettingsTab::Plugin { plugin, page } => format!("settings-tab-{plugin}-{page}"),
        _ => format!("settings-tab-{}", tab.as_str()),
    }
}

fn section_key(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::General => "settings.section.general",
        SettingsTab::Appearance => "settings.section.appearance",
        SettingsTab::Playback => "settings.section.playback",
        SettingsTab::About => "settings.section.about",
        PROVIDERS => "providers.section",
        SKILLS => "skills.section",
        MCP => "mcp.section",
        LYRICS => "lyrics.settings.pageTitle",
        SettingsTab::Plugin { .. } => unreachable!(),
    }
}

fn page<V: 'static>(boot: &Boot, tab: SettingsTab, cx: &gpui_kit::App) -> Entity<V> {
    boot.dialog
        .read(cx)
        .plugin_page_for_test(tab, cx)
        .expect("live plugin settings page")
        .downcast::<V>()
        .expect("matching plugin settings page type")
}

fn with_page<V: 'static, R>(
    cx: &mut TestAppContext,
    boot: &Boot,
    tab: SettingsTab,
    check: impl FnOnce(&mut V, &mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> R,
) -> R {
    cx.update_window(boot.window, |_, window, cx| {
        page::<V>(boot, tab, cx).update(cx, |view, cx| check(view, window, cx))
    })
    .expect("update the settings page")
}

fn providers_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<ProvidersPage> {
    page(boot, PROVIDERS, cx)
}

fn with_providers<R>(
    cx: &mut TestAppContext,
    boot: &Boot,
    check: impl FnOnce(
        &mut ProvidersPage,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<ProvidersPage>,
    ) -> R,
) -> R {
    with_page(cx, boot, PROVIDERS, check)
}

fn mcp_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<McpPage> {
    page(boot, MCP, cx)
}

fn with_mcp<R>(
    cx: &mut TestAppContext,
    boot: &Boot,
    check: impl FnOnce(&mut McpPage, &mut gpui_kit::Window, &mut gpui_kit::Context<McpPage>) -> R,
) -> R {
    with_page(cx, boot, MCP, check)
}

fn skills_page(boot: &Boot, cx: &gpui_kit::App) -> Entity<SkillsPage> {
    page(boot, SKILLS, cx)
}

fn with_skills<R>(
    cx: &mut TestAppContext,
    boot: &Boot,
    check: impl FnOnce(&mut SkillsPage, &mut gpui_kit::Window, &mut gpui_kit::Context<SkillsPage>) -> R,
) -> R {
    with_page(cx, boot, SKILLS, check)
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
        let providers = &providers.read(cx).providers;
        let mcp = &mcp.read(cx).mcp;
        providers.loading || providers.saving || mcp.loading || mcp.saving
    }) {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        render(cx, boot.window);
        assert!(
            std::time::Instant::now() < deadline,
            "settings worker did not finish"
        );
        // The database/keyring worker uses a real OS thread.
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn assert_highlight_cleared(cx: &mut TestAppContext, boot: &Boot) {
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-breadcrumb-item").is_none());
    })
    .expect("inspect the settings breadcrumb");
}

#[gpui_kit::test]
fn settings_sidebar_groups_chat_pages_under_plugin_name(cx: &mut TestAppContext) {
    let boot = boot_workbench(cx);
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::General, cx)
        });
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let headings_and_tabs: Vec<_> = gpui_kit::base::test_support::texts(window)
            .into_iter()
            .filter(|text| text.visible() && text.path().contains(&"settings-tabs".into()))
            .map(|text| text.text().to_owned())
            .collect();
        assert_eq!(
            headings_and_tabs,
            [
                "Preferences",
                "General",
                "Appearance",
                "Playback",
                "About & Diagnostics",
                "AI Chat",
                "Providers",
                "Skills",
                "MCP",
                "Lyrics",
                "Lyrics"
            ]
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn settings_search_finds_plugin_provider_rows(cx: &mut TestAppContext) {
    let boot = boot_workbench(cx);
    let provider = cx.update(|cx| {
        let id = boot
            .state
            .read(cx)
            .app()
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "Northwind Sound".into(),
                base_url: None,
                default_model: "gpt-4o-mini".into(),
                visible_models: None,
                options: None,
                enabled: None,
                is_default: None,
                api_key: None,
            })
            .unwrap()
            .id;
        boot.state.update(cx, |state, cx| {
            state.open_settings(SettingsTab::General, cx)
        });
        id
    });
    let hit = format!("settings-search-result-chat-providers-provider-{provider}");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-search-input", cx);
        window.input("northwind sound", cx);
    })
    .unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find(hit.clone()).is_some()
    })
    .await;
    cx.update_window(boot.window, |_, window, cx| {
        window.press("enter", cx);
        window.render_frame(cx);
        assert_eq!(
            window
                .try_find("settings-tab-chat-providers")
                .and_then(|tab| tab.selected()),
            Some(true),
            "search targets the chat plugin's providers page"
        );
        assert!(window.find(format!("provider-detail-{provider}")).visible());
        let row = window.find(format!("provider-row-{provider}"));
        assert!(row.visible());
        let bounds = row.bounds().scale(window.scale_factor());
        let theme = boot.state.read(cx).mono_theme();
        assert!(
            painted_quads(window)
                .iter()
                .any(|quad| { quad.bounds == bounds && quad.background == theme.bg_sel.into() }),
            "provider row must paint the selection background"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn closing_settings_clears_plugin_page_secret_inputs(cx: &mut TestAppContext) {
    let boot = boot_workbench(cx);
    let first_page = std::rc::Rc::new(std::cell::Cell::new(None));
    let observe_page = cx.update(|cx| {
        let first_page = first_page.clone();
        cx.observe_new(move |_: &mut ProvidersPage, _, cx| {
            first_page.set(Some(cx.entity().downgrade()));
        })
    });
    let open_providers = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.open_settings(PROVIDERS, cx));
        });
    };
    open_providers(cx);
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find("providers-empty").is_some()
    })
    .await;
    let first_page = first_page.take().expect("the provider page was created");
    drop(observe_page);
    let first_input = cx
        .update_window(boot.window, |_, window, cx| {
            window.click("providers-primary-add", cx);
            window.click("provider-add-key", cx);
            window.input("unsubmitted-secret", cx);
            window.render_frame(cx);
            assert_eq!(window.find("provider-add-key").focused(), Some(true));
            let focus = window.focused(cx).unwrap();
            window.click("toggle-mask", cx);
            assert_eq!(
                window.find("provider-add-key").value(),
                Some("unsubmitted-secret")
            );
            window.click("settings-close", cx);
            focus
        })
        .unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find("settings-dialog").is_none()
    })
    .await;
    assert!(
        first_page.upgrade().is_none(),
        "the closed page must be released"
    );
    open_providers(cx);
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.try_find("providers-empty").is_some()
    })
    .await;
    cx.update_window(boot.window, |_, window, cx| {
        window.click("providers-primary-add", cx);
        window.click("provider-add-key", cx);
        let focus = window.focused(cx);
        window.click("toggle-mask", cx);
        assert_eq!(window.find("provider-add-key").value(), Some(""));
        assert_ne!(
            focus,
            Some(first_input),
            "settings must construct a new secret input for each session"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_plugin_settings_pages_open_requested_page_and_skip_non_settings_plugins(
    cx: &mut TestAppContext,
) {
    let boot = boot_workbench(cx);
    let registry_modules = [
        ("transcode", rv_plugin_transcode::module()),
        ("properties", rv_plugin_properties::module()),
        ("cover-viewer", rv_plugin_cover_viewer::module()),
        ("chat", rv_plugin_chat::module()),
    ];
    for (id, module) in registry_modules {
        assert_eq!(module.id(), id);
        if id == "chat" {
            let pages: Vec<_> = module.settings_pages().iter().map(|p| p.id).collect();
            assert_eq!(pages, vec!["providers", "skills", "mcp"]);
        } else {
            assert!(
                module.settings_pages().is_empty(),
                "{id} contributes no settings pages"
            );
        }
    }

    cx.update(|cx| {
        let host = rv_ui::test_support::plugin_host(boot.state.read(cx), None);
        host.services().open_settings_page("chat", "providers", cx);
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(boot.state.read(cx).settings_tab(), PROVIDERS);
        assert!(window.find("settings-dialog").visible());
        assert_eq!(
            window.find("settings-tab-chat-providers").selected(),
            Some(true)
        );
        assert!(window.find("providers-workbench").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn batch_b_providers_intro_is_localized_compact_and_presets_work(cx: &mut TestAppContext) {
    use rv_ui::ui_tree_audit::{assert_subtree_contained, assert_visible_not_clipped};
    assert_eq!(PROVIDER_PRESETS.len(), 5);
    for preset in PROVIDER_PRESETS {
        match preset.kind {
            ProviderKind::Anthropic => assert!(
                rv_core::is_known_anthropic_model(preset.default_model),
                "Anthropic preset default model must exist in rv_core catalog: {}",
                preset.default_model
            ),
            ProviderKind::Gemini => assert!(
                rv_core::is_known_gemini_model(preset.default_model),
                "Gemini preset default model must exist in rv_core catalog: {}",
                preset.default_model
            ),
            _ => {}
        }
    }
    let boot = boot(cx);
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx))
        });
        open_tab(cx, &boot, PROVIDERS);
        cx.update_window(boot.window, |_, window, cx| {
            assert!(window.try_find("providers-add-btn").is_none());
            let description = window.find("providers-description");
            assert_eq!(
                description.label(),
                Some(t(locale, "providers.description"))
            );
            assert!(
                painted_text(window, "providers-description")
                    .join("")
                    .contains(t(locale, "providers.description"))
            );
            assert!(
                window.find("providers-primary-add").bounds().size.width
                    < window.find("providers-list").bounds().size.width * 0.65
            );
            assert_visible_not_clipped(window, &["providers-description", "providers-primary-add"]);
            assert_subtree_contained(window, "settings-dialog");
            let theme = boot.state.read(cx).mono_theme();
            assert_secondary_border(window, "providers-primary-add", theme);
            for preset in PROVIDER_PRESETS {
                let id = format!("provider-preset-{}", preset.id);
                assert_visible_not_clipped(window, &[&id]);
                assert_secondary_border(window, &id, theme);
            }
        })
        .unwrap();
    }
    for preset in PROVIDER_PRESETS {
        click(cx, &boot, &format!("provider-preset-{}", preset.id));
        with_providers(cx, &boot, |view, _, _| {
            assert!(view.providers.adding);
            assert_eq!(view.providers.kind, preset.kind);
        });
    }
}

#[gpui_kit::test]
fn batch_b_mcp_intro_is_localized_and_compact(cx: &mut TestAppContext) {
    use rv_ui::ui_tree_audit::{assert_subtree_contained, assert_visible_not_clipped};
    let boot = boot(cx);
    for locale in [Locale::EnUs, Locale::ZhHans, Locale::Ar] {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx))
        });
        open_tab(cx, &boot, MCP);
        cx.update_window(boot.window, |_, window, cx| {
            assert_eq!(
                window.find("mcp-description").label(),
                Some(t(locale, "mcp.description"))
            );
            assert!(
                painted_text(window, "mcp-description")
                    .join("")
                    .contains(t(locale, "mcp.description"))
            );
            assert!(
                window.find("mcp-primary-add").bounds().size.width
                    < window.find("mcp-server-list").bounds().size.width * 0.65
            );
            assert_visible_not_clipped(window, &["mcp-description", "mcp-primary-add"]);
            assert_subtree_contained(window, "settings-dialog");
            assert_secondary_border(window, "mcp-primary-add", boot.state.read(cx).mono_theme());
        })
        .unwrap();
    }
    click(cx, &boot, "mcp-primary-add");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.find("mcp-add-name").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn batch_b_mcp_prefix_requires_a_nonblank_name(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    for name in ["", "   ", "Live Name"] {
        type_into(cx, boot.window, "mcp-add-name", name);
        cx.update_window(boot.window, |_, window, _| {
            if name.trim().is_empty() {
                assert!(
                    window.try_find("mcp-prefix-preview").is_none(),
                    "blank name must hide prefix preview"
                );
                assert!(
                    !gpui_kit::base::test_support::texts(window)
                        .iter()
                        .any(|text| text.text().contains("mcp_mcp__"))
                );
            } else {
                assert_eq!(
                    window.find("mcp-prefix-preview").label(),
                    Some("mcp_live_name__")
                );
                assert!(
                    painted_text(window, "mcp-prefix-preview")
                        .join("")
                        .contains("mcp_live_name__")
                );
            }
        })
        .unwrap();
    }
}

#[::core::prelude::v1::test]
fn model_and_tool_ids_keep_punctuation_distinct() {
    let encode = entity_id_suffix;
    let names = [
        "org/model",
        "org-model",
        "read_tags",
        "read-tags",
        "org%2Fmodel",
    ];
    assert_eq!(
        names.map(encode),
        [
            "org%2Fmodel",
            "org-model",
            "read_tags",
            "read-tags",
            "org%252Fmodel"
        ]
    );
}

#[::core::prelude::v1::test]
fn provider_and_mcp_urls_reject_public_http_and_accept_loopback() {
    let text = |key: &str| key.to_owned();
    assert_eq!(base_url_problem(ProviderKind::Openai, "", false), None);
    assert_eq!(
        base_url_problem(ProviderKind::OpenaiCompatible, "", false),
        Some(UrlProblem::Required)
    );
    assert_eq!(
        validate_base_url_input(ProviderKind::OpenaiCompatible, "notaurl", false, text).as_deref(),
        Some("providers.form.baseUrl.invalid")
    );
    assert_eq!(
        base_url_problem(ProviderKind::Ollama, "http://127.0.0.1:11434", false),
        None
    );
    assert_eq!(
        base_url_problem(ProviderKind::Openai, "http://example.com/v1", false),
        Some(UrlProblem::Insecure)
    );
    assert_eq!(
        validate_mcp_url_input("http://localhost/mcp", false, text),
        None
    );
    assert!(validate_mcp_url_input("ftp://example.com", true, text).is_some());
    assert!(rv_ai::is_valid_mcp_header_name("X-Api-Key"));
    assert!(!rv_ai::is_valid_mcp_header_name("Bad Header"));
    let preview = reasoning_preview(ProviderKind::Anthropic, "claude-sonnet-4-6");
    assert!(
        preview
            .supported
            .iter()
            .any(|effort| effort.as_str() == "medium")
    );
    assert_eq!(
        preview.default_effort.map(|effort| effort.as_str()),
        Some("medium")
    );
    assert_eq!(
        reasoning_preview(ProviderKind::OpenaiCompatible, "deepseek-chat").default_effort,
        Some(rv_core::ReasoningEffort::Off)
    );
}

#[::core::prelude::v1::test]
fn claude_cursor_json_parses_objects_arrays_and_rejects_bad_secrets() {
    let (_, parsed) = parse_claude_cursor_mcp_json(
        r#"{"mcpServers":{"music":{"url":"https://example.com/mcp","authKind":"token","token":"sekret","headers":{"X-Trace":"1"},"allowInsecureHttp":false,"enabled":true,"toolPolicy":{"lookup":true}}}}"#,
        Locale::EnUs,
    )
    .expect("object");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].name, "music");
    assert_eq!(parsed[0].auth_kind, Some(McpAuthKind::Token));
    assert_eq!(
        parsed[0]
            .secret
            .as_ref()
            .and_then(|secret| secret.token.clone())
            .as_deref(),
        Some("sekret")
    );
    let (_, array) = parse_claude_cursor_mcp_json(
        r#"[{"name":"array-server","url":"https://example.com/a","authKind":"none"}]"#,
        Locale::EnUs,
    )
    .expect("array");
    assert_eq!(array[0].name, "array-server");
    assert!(
        parse_claude_cursor_mcp_json(
            r#"{"mcpServers":{"bad":{"url":"https://example.com","headers":{"Bad Name":"x"}}}}"#,
            Locale::EnUs
        )
        .is_err()
    );
    let crlf_err = parse_claude_cursor_mcp_json(
        r#"{"mcpServers":{"bad":{"url":"https://example.com","headers":{"X-Api":"ok\r\nEvil: 1"}}}}"#,
        Locale::EnUs,
    )
    .expect_err("CRLF header value must be rejected");
    assert!(crlf_err.contains("X-Api"), "got: {crlf_err}");
    let nul_err = parse_claude_cursor_mcp_json(
        r#"{"mcpServers":{"bad":{"url":"https://example.com","headers":{"X-Api":"ok\u0000x"}}}}"#,
        Locale::EnUs,
    )
    .expect_err("NUL header value must be rejected");
    assert!(nul_err.contains("X-Api"), "got: {nul_err}");
    assert!(parse_claude_cursor_mcp_json(
        r#"{"mcpServers":{"oauth":{"url":"https://example.com/mcp","authKind":"oauth","clientSecret":"hidden"}}}"#,
        Locale::EnUs,
    )
    .is_err());
    assert!(
        parse_claude_cursor_mcp_json(
            r#"{"mcpServers":{"x":{"url":"https://example.com","authKind":"basic"}}}"#,
            Locale::EnUs
        )
        .is_err()
    );
    assert!(parse_claude_cursor_mcp_json("[]", Locale::EnUs).is_err());
}

#[gpui_kit::test]
fn modal_chrome_search_escape_and_all_six_tabs(cx: &mut TestAppContext) {
    let boot = boot(cx);
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-dialog-closed").is_some());
        assert!(window.try_find("settings-dialog").is_none());
    })
    .unwrap();
    open_tab(cx, &boot, SettingsTab::General);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-dialog").is_some());
        assert_eq!(window.find("settings-dialog").role(), Some(Role::Dialog));
        assert!(window.try_find("settings-active-tab").is_none());
        assert_eq!(window.find("settings-tab-general").focused(), Some(true));
        assert_eq!(
            window.find("settings-breadcrumb-section").label(),
            Some(t(Locale::EnUs, "settings.section.general"))
        );
        for id in [
            "settings-tab-general",
            "settings-tab-appearance",
            "settings-tab-playback",
            "settings-tab-about",
            "settings-tab-chat-providers",
            "settings-tab-chat-skills",
            "settings-tab-chat-mcp",
            "settings-tab-lyrics-general",
        ] {
            assert!(window.try_find(id).is_some(), "{id}");
        }
    })
    .unwrap();
    for (key, active) in [
        ("down", SettingsTab::Appearance),
        ("down", SettingsTab::Playback),
        ("end", LYRICS),
        ("up", MCP),
        ("home", SettingsTab::General),
        ("up", LYRICS),
        ("down", SettingsTab::General),
    ] {
        press(cx, &boot, key);
        cx.update(|cx| assert_eq!(boot.state.read(cx).settings_tab(), active));
    }
    for (id, tab) in [
        ("settings-tab-appearance", "settings.section.appearance"),
        ("settings-tab-playback", "settings.section.playback"),
        ("settings-tab-about", "settings.section.about"),
        ("settings-tab-chat-providers", "providers.section"),
        ("settings-tab-chat-skills", "skills.section"),
        ("settings-tab-chat-mcp", "mcp.section"),
        ("settings-tab-lyrics-general", "lyrics.settings.pageTitle"),
        ("settings-tab-general", "settings.section.general"),
    ] {
        click(cx, &boot, id);
        assert_eq!(
            label_of(cx, boot.window, "settings-breadcrumb-section"),
            t(Locale::EnUs, tab)
        );
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.try_find("settings-active-tab").is_none());
            assert_eq!(window.find(id.to_owned()).selected(), Some(true));
        })
        .unwrap();
    }
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-search-input", cx);
        window.input("volume", cx);
    })
    .unwrap();
    render(cx, boot.window);
    click(cx, &boot, "settings-search-result-volume");
    assert_eq!(
        label_of(cx, boot.window, "settings-breadcrumb-section"),
        t(Locale::EnUs, "settings.playback.volume")
    );
    assert_eq!(
        label_of(cx, boot.window, "settings-breadcrumb-item"),
        t(Locale::EnUs, "settings.playback.volume")
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-active-tab").is_none());
        assert_eq!(window.find("settings-tab-playback").selected(), Some(true));
    })
    .unwrap();
    press(cx, &boot, "down");
    cx.update(|cx| assert_eq!(boot.state.read(cx).settings_tab(), SettingsTab::About));
    assert_highlight_cleared(cx, &boot);
    type_into(cx, boot.window, "settings-search-input", "volume");
    click(cx, &boot, "settings-search-result-volume");
    click(cx, &boot, "settings-tab-playback");
    assert_highlight_cleared(cx, &boot);
    assert_eq!(
        label_of(cx, boot.window, "settings-breadcrumb-section"),
        t(Locale::EnUs, "settings.section.playback")
    );
    type_into(cx, boot.window, "settings-search-input", "volume");
    click(cx, &boot, "settings-search-result-volume");
    cx.update_window(boot.window, |_, window, cx| {
        for _ in 0..20 {
            if window.find("settings-breadcrumb-root").focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(
            window.find("settings-breadcrumb-root").focused(),
            Some(true)
        );
        window.press("space", cx);
    })
    .unwrap();
    assert_highlight_cleared(cx, &boot);
    type_into(cx, boot.window, "settings-search-input", "volume");
    click(cx, &boot, "settings-search-result-volume");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-search-input", cx);
        window.input("theme", cx);
    })
    .unwrap();
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-search-results").is_some());
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, boot.window);
    cx.update(|cx| {
        assert!(boot.state.read(cx).settings_open());
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-tab-general").is_some());
        window.press("escape", cx);
    })
    .unwrap();
    render(cx, boot.window);
    cx.update(|cx| assert!(!boot.state.read(cx).settings_open()));
    open_tab(cx, &boot, SettingsTab::General);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click_at("dialog-0", gpui_kit::point(px(4.), px(4.)), cx);
    })
    .unwrap();
    render(cx, boot.window);
    cx.update(|cx| assert!(!boot.state.read(cx).settings_open()));
}

#[gpui_kit::test]
fn providers_crud_masked_key_models_and_reasoning(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "provider-preset-anthropic");
    click(cx, &boot, "provider-add-save");
    let id = cx.update(|cx| {
        let providers = boot.state.read(cx).app().providers_list().unwrap();
        assert_eq!(providers.len(), 1);
        assert!(providers[0].is_default);
        assert!(!providers[0].has_api_key);
        providers[0].id
    });
    click(cx, &boot, &format!("provider-row-{id}"));
    let preview = label_of(cx, boot.window, "provider-reasoning-preview");
    assert!(preview.contains("Thinking effort"), "{preview}");
    assert!(preview.contains("Low"), "{preview}");
    assert!(preview.contains("Medium"), "{preview}");
    assert!(preview.contains("High"), "{preview}");
    assert!(!preview.contains("Reasoning effort"), "{preview}");

    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("provider-key-input", cx);
        window.input("sk-test-key-value-123456", cx);
    })
    .unwrap();
    click(cx, &boot, "provider-save-key-btn");
    cx.update(|cx| {
        let providers = boot.state.read(cx).app().providers_list().unwrap();
        assert!(providers[0].has_api_key);
    });
    click(cx, &boot, "provider-clear-key-btn");
    cx.update(|cx| assert!(boot.state.read(cx).app().providers_list().unwrap()[0].has_api_key));
    press(cx, &boot, "escape");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("provider-clear-key-confirm").is_none());
        assert!(window.find("settings-dialog").visible());
    })
    .unwrap();
    click(cx, &boot, "provider-clear-key-btn");
    click(cx, &boot, "provider-clear-key-confirm");
    cx.update(|cx| {
        assert!(!boot.state.read(cx).app().providers_list().unwrap()[0].has_api_key);
    });
    click(cx, &boot, "provider-edit-btn");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("provider-custom-model", cx);
        window.input("custom-model", cx);
    })
    .unwrap();
    press(cx, &boot, "enter");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.editing);
        assert!(view.providers.custom_model.read(cx).value().is_empty());
        assert!(
            view.providers
                .edit_visible
                .iter()
                .any(|item| item == "custom-model")
        );
        assert!(
            !boot.state.read(cx).app().providers_list().unwrap()[0]
                .visible_models
                .iter()
                .any(|item| item == "custom-model")
        );
        view.providers.error = Some("Previous validation error".into());
        cx.notify();
    });
    click(cx, &boot, "provider-edit-insecure");
    with_providers(cx, &boot, |view, _, _| {
        assert!(view.providers.error.is_none())
    });
    click(cx, &boot, "provider-edit-save");
    cx.update(|cx| {
        let provider = &boot.state.read(cx).app().providers_list().unwrap()[0];
        assert!(
            provider
                .visible_models
                .iter()
                .any(|model| model == "custom-model")
        );
    });
    click(cx, &boot, "provider-model-star-custom-model");
    cx.update(|cx| {
        let provider = &boot.state.read(cx).app().providers_list().unwrap()[0];
        assert_eq!(provider.default_model, "custom-model");
        assert!(
            provider
                .visible_models
                .iter()
                .any(|model| model == "custom-model")
        );
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window
                .find("provider-model-visible-custom-model")
                .disabled(),
            Some(true)
        );
    })
    .unwrap();
    click(cx, &boot, "provider-edit-btn");
    with_providers(cx, &boot, |view, window, cx| {
        view.providers.edit_name.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
    });
    click(cx, &boot, "provider-edit-save");
    with_providers(cx, &boot, |view, _, _cx| {
        assert_eq!(view.providers.error.as_deref(), Some("Enter a name."));
        assert!(view.providers.editing);
    });
    with_providers(cx, &boot, |view, window, cx| {
        view.providers.edit_name.update(cx, |input, cx| {
            input.set_value("Anthropic", window, cx);
        });
        view.providers.edit_model.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
    });
    click(cx, &boot, "provider-edit-save");
    with_providers(cx, &boot, |view, _, _cx| {
        assert_eq!(
            view.providers.error.as_deref(),
            Some("Enter a default model.")
        );
        assert!(view.providers.editing);
    });
    with_providers(cx, &boot, |view, window, cx| {
        view.providers.edit_model.update(cx, |input, cx| {
            input.set_value("custom-model", window, cx);
        });
    });
    click(cx, &boot, "provider-edit-save");
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.message == "Provider saved.")
        );
    });
    with_providers(cx, &boot, |view, _, _cx| {
        assert!(!view.providers.editing);
    });
    click(cx, &boot, &format!("provider-toggle-{id}"));
    cx.update(|cx| assert!(!boot.state.read(cx).app().providers_list().unwrap()[0].enabled));
    cx.update_window(boot.window, |_, window, cx| {
        let detail = format!("provider-detail-{id}");
        window.scroll(
            detail.clone(),
            ScrollDelta::Pixels(point(px(0.), px(-1000.))),
            cx,
        );
        let delete = window.find("provider-delete-btn");
        assert!(
            delete.visible(),
            "Delete bounds {:?} after scrolling provider detail {:?}",
            delete.bounds(),
            window.find(detail).bounds()
        );
    })
    .unwrap();
    click(cx, &boot, "provider-delete-btn");
    let provider_name = cx.update(|cx| {
        boot.state.read(cx).app().providers_list().unwrap()[0]
            .name
            .clone()
    });
    assert_eq!(
        label_of(cx, boot.window, "provider-delete-confirm"),
        format!("Delete {provider_name}")
    );
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("provider-delete-cancel").focused(), Some(true));
    })
    .unwrap();
    click(cx, &boot, "provider-delete-cancel");
    click(cx, &boot, "provider-delete-btn");
    click(cx, &boot, "provider-delete-confirm");
    cx.update(|cx| {
        assert!(
            boot.state
                .read(cx)
                .app()
                .providers_list()
                .unwrap()
                .is_empty()
        )
    });
}

#[gpui_kit::test]
async fn skills_filter_toggle_install_and_remove(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SKILLS);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find("skill-row-builtin-tag-conventions")
                .is_some()
        );
    })
    .unwrap();
    click(cx, &boot, "skills-filter-builtin");
    click(cx, &boot, "skill-row-builtin-tag-conventions");
    wait_for_element(cx, &boot, "skill-body").await;
    let body = label_of(cx, boot.window, "skill-body");
    let detail = cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .skills_get(&rv_core::NameParams {
                name: "tag-conventions".into(),
            })
            .expect("skills.get")
    });
    assert_eq!(body, detail.body);
    assert!(body.contains("read_skill_resource"), "{body}");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("skill-meta-license").is_none());
    })
    .unwrap();
    assert_eq!(
        label_of(cx, boot.window, "skill-meta-allowed-tools"),
        t(Locale::EnUs, "skills.preview.allowedTools")
    );
    assert_eq!(
        label_of(cx, boot.window, "skill-meta-resources"),
        t(Locale::EnUs, "skills.preview.resources")
    );
    click(cx, &boot, "skill-toggle-builtin-tag-conventions");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        skills_page(&boot, cx)
            .read(cx)
            .skills
            .detail
            .as_ref()
            .is_some_and(|detail| !detail.summary.enabled)
    })
    .await;
    cx.update(|cx| {
        let skills = boot.state.read(cx).app().skills_list().unwrap();
        let skill = skills
            .iter()
            .find(|skill| skill.name == "tag-conventions")
            .unwrap();
        assert!(!skill.enabled);
    });
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demonstrate a user skill\nlicense: MIT\ncompatibility: \"Local audio libraries\"\n---\n\nDo the demo steps.\n",
    )
    .unwrap();
    click(cx, &boot, "skills-install-toggle");
    let path = folder.path().display().to_string();
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("skill-install-path", cx);
        window.input(&path, cx);
    })
    .unwrap();
    click(cx, &boot, "skill-install-submit");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        skills_page(&boot, cx)
            .read(cx)
            .skills
            .detail
            .as_ref()
            .is_some_and(|detail| detail.summary.name == "demo-skill")
    })
    .await;
    cx.update(|cx| {
        let skills = boot.state.read(cx).app().skills_list().unwrap();
        assert!(
            skills.iter().any(|skill| skill.name == "demo-skill"
                && skill.source == rv_core::SkillSourceKind::User)
        );
    });
    click(cx, &boot, "skills-filter-user");
    click(cx, &boot, "skill-row-user-demo-skill");
    wait_for_element(cx, &boot, "skill-body").await;
    let installed = label_of(cx, boot.window, "skill-body");
    assert!(installed.contains("Do the demo steps."), "{installed}");
    assert_eq!(
        label_of(cx, boot.window, "skill-meta-license"),
        t(Locale::EnUs, "skills.preview.license")
    );
    assert_eq!(
        label_of(cx, boot.window, "skill-meta-compatibility"),
        "Compatibility"
    );
    assert!(!label_of(cx, boot.window, "skill-meta-compatibility").contains('('));
    click(cx, &boot, "skill-remove-btn");
    click(cx, &boot, "skill-remove-confirm");
    cx.wait_for(boot.window, UI_WAIT, |window, cx| {
        skills_page(&boot, cx).read(cx).skills.selected.is_none()
            && window.try_find("skill-row-user-demo-skill").is_none()
    })
    .await;
    cx.update(|cx| {
        let skills = boot.state.read(cx).app().skills_list().unwrap();
        assert!(skills.iter().all(|skill| skill.name != "demo-skill"));
    });
}

#[gpui_kit::test]
async fn mcp_import_create_secret_prefix_and_delete(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-import-json-btn");
    let raw = r#"{"mcpServers":{"demo":{"url":"https://example.com/mcp","authKind":"token","token":"imported-token","headers":{"Authorization":"Bearer imported-header"}}}}"#;
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("mcp-import-textarea", cx);
        window.input(raw, cx);
    })
    .unwrap();
    render(cx, boot.window);
    let preview = label_of(cx, boot.window, "mcp-import-preview");
    assert!(preview.contains("demo"), "{preview}");
    assert!(!preview.contains("imported-token") && !preview.contains("imported-header"));
    click(cx, &boot, "mcp-import-submit");
    let id = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let servers = app.mcp_list().unwrap();
        assert_eq!(servers.len(), 1);
        let server = &servers[0];
        assert!(server.secret_configured);
        assert_eq!(server.auth_kind, McpAuthKind::Token);
        assert_eq!(server.header_names, ["Authorization"]);
        let namespace = format!("mcp:{}", server.id);
        assert_eq!(
            app.secrets()
                .get_secret(&namespace, "token")
                .unwrap()
                .as_deref(),
            Some("imported-token")
        );
        let headers = app
            .secrets()
            .get_secret(&namespace, "headers")
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&headers).unwrap(),
            serde_json::json!({"Authorization":"Bearer imported-header"})
        );
        server.id
    });
    click(cx, &boot, &format!("mcp-server-row-{id}"));
    let prefix = label_of(cx, boot.window, "mcp-tool-prefix");
    assert!(prefix.starts_with("mcp_demo"), "{prefix}");
    click(cx, &boot, &format!("mcp-toggle-{id}"));
    cx.update(|cx| assert!(!boot.state.read(cx).app().mcp_list().unwrap()[0].enabled));
    with_mcp(cx, &boot, |view, window, cx| {
        for input in [
            &view.mcp.edit_token,
            &view.mcp.edit_client_secret,
            &view.mcp.header_value,
        ] {
            input.update(cx, |input, cx| input.set_masked(false, window, cx));
        }
    });
    click(cx, &boot, "mcp-edit-btn");
    with_mcp(cx, &boot, |view, _, cx| {
        assert!(view.mcp.edit_token.read(cx).presentation().is_masked());
        assert!(
            view.mcp
                .edit_client_secret
                .read(cx)
                .presentation()
                .is_masked()
        );
        assert!(view.mcp.header_value.read(cx).presentation().is_masked());
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("mcp-edit-secret", cx);
        window.input("replaced-token", cx);
    })
    .unwrap();
    click(cx, &boot, "mcp-edit-save");
    cx.update(|cx| assert!(boot.state.read(cx).app().mcp_list().unwrap()[0].secret_configured));
    resize_settings(cx, &boot, 720., 530.);
    let (release, gate) = futures::channel::oneshot::channel();
    with_mcp(cx, &boot, |view, _, _| view.mcp.delete_gate = Some(gate));
    click(cx, &boot, "mcp-delete-btn");
    click(cx, &boot, "mcp-delete-confirm");
    click(cx, &boot, "settings-breadcrumb-root");
    click(cx, &boot, &format!("mcp-server-row-{id}-select"));
    cx.update(|cx| assert_eq!(mcp_page(&boot, cx).read(cx).mcp.selected, Some(id)));
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, cx| {
        boot.state.read(cx).app().mcp_list().unwrap().is_empty()
            && mcp_page(&boot, cx).read(cx).mcp.selected.is_none()
            && window
                .try_find("mcp-server-list")
                .is_some_and(|list| list.visible())
    })
    .await;
    cx.update(|cx| assert!(boot.state.read(cx).app().mcp_list().unwrap().is_empty()));
}

#[gpui_kit::test]
fn provider_changes_clear_the_model_filter_and_mask_add_fields(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let (first, second) = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let create = |name: &str, model: &str| {
            app.providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: name.into(),
                base_url: None,
                default_model: model.into(),
                visible_models: None,
                options: None,
                enabled: Some(true),
                is_default: Some(false),
                api_key: None,
            })
            .unwrap()
            .id
        };
        (create("Model filter", "filter"), create("Second", "second"))
    });
    open_tab(cx, &boot, PROVIDERS);
    with_providers(cx, &boot, |view, window, cx| {
        for input in [&view.providers.add_key, &view.providers.key] {
            input.update(cx, |input, cx| input.set_masked(false, window, cx));
        }
    });
    click(cx, &boot, "providers-primary-add");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.add_key.read(cx).presentation().is_masked());
        assert!(view.providers.key.read(cx).presentation().is_masked());
    });
    click(cx, &boot, "provider-add-cancel");
    click(cx, &boot, &format!("provider-row-{first}"));
    assert_eq!(
        label_of(cx, boot.window, "provider-model-item-filter"),
        "filter"
    );
    type_into(cx, boot.window, "provider-model-filter", "no-match");
    click(cx, &boot, &format!("provider-row-{second}"));
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.model_filter.read(cx).value().is_empty())
    });
    assert_eq!(
        label_of(cx, boot.window, "provider-model-item-second"),
        "second"
    );
}

#[gpui_kit::test]
async fn provider_responses_follow_the_originating_view(cx: &mut TestAppContext) {
    let (port, received, release) = serve_openai_models();
    let boot = boot(cx);
    let (a, b) = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let create = |name: &str| {
            app.providers_create(CreateProviderInput {
                kind: ProviderKind::OpenaiCompatible,
                name: name.into(),
                base_url: Some(format!("http://127.0.0.1:{port}/v1")),
                default_model: "manual".into(),
                visible_models: None,
                options: None,
                enabled: Some(true),
                is_default: None,
                api_key: Some("fixture-key".into()),
            })
            .unwrap()
            .id
        };
        (create("A"), create("B"))
    });
    open_tab(cx, &boot, PROVIDERS);
    let select =
        |cx: &mut TestAppContext, id| click(cx, &boot, &format!("provider-row-{id}-select"));
    select(cx, a);
    click(cx, &boot, "provider-test-btn");
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    select(cx, b);
    assert_eq!(
        label_of(cx, boot.window, "provider-test-btn"),
        t(Locale::EnUs, "providers.test.action")
    );
    select(cx, a);
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("provider-fetch-models-btn").disabled(),
            Some(true)
        );
        assert_eq!(
            window.find("provider-test-btn").label(),
            Some(t(Locale::EnUs, "providers.test.running"))
        );
    })
    .unwrap();
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.find("provider-fetch-models-btn").disabled() != Some(true)
    })
    .await;
    cx.update_window(boot.window, |_, window, _| {
        assert_ne!(
            window.find("provider-fetch-models-btn").disabled(),
            Some(true)
        );
        assert!(window.try_find("provider-test-result").is_none());
    })
    .unwrap();
    click(cx, &boot, "provider-fetch-models-btn");
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    click(cx, &boot, "settings-close");
    open_tab(cx, &boot, PROVIDERS);
    release.send(()).unwrap();
    select(cx, a);
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window.find("provider-fetch-models-btn").disabled() != Some(true)
    })
    .await;
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("provider-model-item-gpt-test").is_none());
        assert_eq!(window.find("provider-fetch-models-btn").disabled(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn settings_read_and_catalog_errors_can_be_retried(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let app = cx.update(|cx| boot.state.read(cx).app().clone());
    let sql = |statement| {
        app.db()
            .with_conn(|db| {
                db.execute_batch(statement)?;
                Ok(())
            })
            .unwrap();
    };
    sql("ALTER TABLE settings RENAME TO settings_retry_fixture;
         ALTER TABLE providers RENAME TO providers_retry_fixture;
         ALTER TABLE mcp_servers RENAME TO mcp_retry_fixture");
    open_tab(cx, &boot, SettingsTab::General);
    cx.wait_for(boot.window, UI_WAIT, |window, cx| {
        window.try_find("settings-read-error-retry").is_some()
            && providers_page(&boot, cx)
                .read(cx)
                .providers
                .list_error
                .is_some()
            && mcp_page(&boot, cx).read(cx).mcp.list_error.is_some()
            && skills_page(&boot, cx).read(cx).skills.error.is_some()
    })
    .await;
    open_tab(cx, &boot, SKILLS);
    wait_for_element(cx, &boot, "skills-list-error-retry").await;

    sql("ALTER TABLE settings_retry_fixture RENAME TO settings");
    let defaults = rv_core::AppSettings::default();
    let restored = app
        .settings_service()
        .set(SettingsPatch {
            locale: Some(Some(Locale::Es)),
            theme: Some(Some(ThemePreference::Dark)),
            library: Some(Some(rv_core::LibrarySettings {
                auto_size_columns: true,
                ..defaults.library
            })),
            startup: Some(Some(rv_core::StartupSettings {
                restore_workspace: false,
            })),
            playback: Some(Some(rv_core::PlaybackSettings {
                mode: PlaybackMode::Shuffle,
                volume: 0.37,
                transcode_fallback: false,
                ..defaults.playback
            })),
            ..SettingsPatch::default()
        })
        .unwrap()
        .settings;
    click(cx, &boot, "skills-list-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        skills_page(&boot, cx).read(cx).skills.error.is_none()
    })
    .await;
    open_tab(cx, &boot, SettingsTab::General);
    cx.update(|cx| assert_ne!(boot.state.read(cx).settings(), &restored));

    sql(
        "CREATE TEMP TRIGGER refuse_settings_recovery BEFORE UPDATE ON settings
         BEGIN SELECT RAISE(ABORT, 'settings apply fixture'); END",
    );
    click(cx, &boot, "settings-read-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        matches!(boot.dialog.read(cx).settings_read_for_test(), Some(Err(error)) if error.contains("settings apply fixture"))
    }).await;
    sql("DROP TRIGGER refuse_settings_recovery");
    click(cx, &boot, "settings-read-error-retry");
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        boot.dialog.read(cx).settings_read_for_test() == Some(Ok(()))
    })
    .await;
    cx.update(|cx| {
        let state = boot.state.read(cx);
        assert_eq!(state.settings(), &restored);
        assert!(state.mono_theme().is_dark);
        let player = app.audio_player().state();
        assert_eq!(player.mode, PlaybackMode::Shuffle);
        assert_eq!(player.volume, 0.37);
    });
    open_tab(cx, &boot, SettingsTab::Appearance);
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("settings-read-error-retry").is_none());
        let theme_tabs = window
            .within("settings-theme-options")
            .find_all_by_role(Role::Tab);
        assert_eq!(theme_tabs[2].selected(), Some(true));
    })
    .unwrap();

    for (tab, id, sql_restore) in [
        (
            PROVIDERS,
            "provider-list-error",
            "ALTER TABLE providers_retry_fixture RENAME TO providers",
        ),
        (
            MCP,
            "mcp-list-error",
            "ALTER TABLE mcp_retry_fixture RENAME TO mcp_servers",
        ),
    ] {
        open_tab(cx, &boot, tab);
        sql(sql_restore);
        click(cx, &boot, &format!("{id}-retry"));
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.try_find(id).is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_clears_credentials_errors_and_armed_actions(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "providers-primary-add");
    type_into(cx, boot.window, "provider-add-url", "invalid-url");
    with_providers(cx, &boot, |view, window, cx| {
        assert_eq!(
            view.providers.add_url.read(cx).value().as_ref(),
            "invalid-url"
        );
        assert!(
            view.providers
                .add_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    press(cx, &boot, "tab");
    with_providers(cx, &boot, |view, window, cx| {
        assert!(
            !view
                .providers
                .add_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert_eq!(
            view.providers.add_errors[1].as_deref(),
            Some(t(Locale::EnUs, "providers.form.baseUrl.invalid"))
        );
    });
    assert_eq!(
        painted_form_error(cx, &boot, "provider-add-url-error"),
        t(Locale::EnUs, "providers.form.baseUrl.invalid")
    );
    click(cx, &boot, "provider-add-save");
    for (field, key) in [
        ("name", "providers.form.name.required"),
        ("url", "providers.form.baseUrl.invalid"),
        ("model", "providers.form.model.required"),
    ] {
        assert_eq!(
            painted_form_error(cx, &boot, &format!("provider-add-{field}-error")),
            t(Locale::EnUs, key)
        );
    }
    type_into(cx, boot.window, "provider-add-key", "unsubmitted-key");
    click(cx, &boot, "toggle-mask");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(!view.providers.add_key.read(cx).presentation().is_masked())
    });
    scroll_into_view(cx, &boot, "provider-add-form", "provider-add-cancel");
    click(cx, &boot, "provider-add-cancel");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.add_key.read(cx).presentation().is_masked());
    });
    click(cx, &boot, "settings-tab-chat-mcp");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.add_key.read(cx).presentation().is_masked())
    });
    click(cx, &boot, "mcp-import-json-btn");
    type_into(
        cx,
        boot.window,
        "mcp-import-textarea",
        r#"[{"name":"x","url":"https://example.test","token":"draft"}]"#,
    );
    cx.update(|cx| boot.state.update(cx, |state, cx| state.close_settings(cx)));
    open_tab(cx, &boot, PROVIDERS);
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.add_key.read(cx).value().is_empty());
        assert!(view.providers.add_key.read(cx).presentation().is_masked());
        assert!(view.providers.add_errors.iter().all(Option::is_none));
    });
    with_mcp(cx, &boot, |view, _, cx| {
        assert!(!view.mcp.importing);
        assert!(view.mcp.import_text.read(cx).value().is_empty());
    });
    click(cx, &boot, "providers-primary-add");
    type_into(cx, boot.window, "provider-add-name", "Provider");
    type_into(cx, boot.window, "provider-add-url", "https://example.test");
    type_into(cx, boot.window, "provider-add-model", "model");
    press(cx, &boot, "enter");
    type_into(cx, boot.window, "provider-key-input", "another-key");
    click(cx, &boot, "toggle-mask");
    type_into(cx, boot.window, "provider-model-filter", "hidden-models");
    click(cx, &boot, "provider-delete-btn");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("provider-delete-cancel").focused(), Some(true))
    })
    .unwrap();
    press(cx, &boot, "space");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("provider-delete-btn").focused(), Some(true))
    })
    .unwrap();
    press(cx, &boot, "enter");
    click(cx, &boot, "settings-tab-general");
    click(cx, &boot, "settings-tab-chat-providers");
    with_providers(cx, &boot, |view, _, cx| {
        assert!(view.providers.key.read(cx).value().is_empty());
        assert!(view.providers.key.read(cx).presentation().is_masked());
        assert!(view.providers.model_filter.read(cx).value().is_empty());
        assert!(!view.providers.delete_armed);
    });
}

#[gpui_kit::test]
async fn providers_loopback_discovery_test_and_star(cx: &mut TestAppContext) {
    let (port, received, release) = serve_openai_models();
    let boot = boot(cx);
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "providers-primary-add");
    type_into(cx, boot.window, "provider-add-name", "Loopback");
    type_into(
        cx,
        boot.window,
        "provider-add-url",
        &format!("http://127.0.0.1:{port}/v1"),
    );
    type_into(cx, boot.window, "provider-add-model", "manual-model");
    type_into(cx, boot.window, "provider-add-key", "sk-loopback-key");
    click(cx, &boot, "provider-add-save");
    click(cx, &boot, "provider-edit-btn");
    click(cx, &boot, "provider-test-btn");
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    cx.update_window(boot.window, |_, window, _| {
        let busy = window.find("provider-test-btn");
        assert_eq!(busy.disabled(), Some(true));
        assert_eq!(
            busy.label(),
            Some(t(Locale::EnUs, "providers.test.running"))
        );
        for id in [
            "provider-fetch-models-btn",
            "provider-edit-save",
            "provider-delete-btn",
        ] {
            assert_eq!(window.find(id).disabled(), Some(true), "{id}");
        }
    })
    .unwrap();
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find("provider-test-result")
            .and_then(|result| result.label().map(str::to_owned))
            .is_some_and(|label| label.starts_with("Connected."))
    })
    .await;
    let tested = label_of(cx, boot.window, "provider-test-result");
    assert!(tested.contains("Connected. Latency:"), "{tested}");
    assert_eq!(
        tested.rsplit_once(" · ").map(|(_, count)| count),
        Some("2 models")
    );
    let detail_id = cx.update(|cx| {
        format!(
            "provider-detail-{}",
            boot.state.read(cx).app().providers_list().unwrap()[0].id
        )
    });
    scroll_into_view(cx, &boot, &detail_id, "provider-edit-cancel");
    click(cx, &boot, "provider-edit-cancel");
    click(cx, &boot, "provider-fetch-models-btn");
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    cx.update_window(boot.window, |_, window, cx| {
        assert_eq!(window.find("provider-test-btn").disabled(), Some(true));
        assert_eq!(window.find("provider-delete-btn").disabled(), Some(true));
        assert_eq!(
            window.find("provider-fetch-models-btn").label(),
            Some(t(Locale::EnUs, "providers.form.models.fetching"))
        );
        window.click("provider-test-btn", cx);
        assert_eq!(
            window.find("provider-fetch-models-btn").label(),
            Some(t(Locale::EnUs, "providers.form.models.fetching"))
        );
    })
    .unwrap();
    release.send(()).unwrap();
    wait_for_element(cx, &boot, "provider-model-item-gpt-test").await;
    assert_eq!(
        label_of(cx, boot.window, "provider-fetch-models-btn"),
        "Fetch models"
    );
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("provider-model-item-gpt-test").is_some());
        assert!(window.try_find("provider-model-item-gpt-other").is_some());
        assert_ne!(
            window.find("provider-fetch-models-btn").disabled(),
            Some(true)
        );
    })
    .unwrap();
    click(cx, &boot, "provider-edit-btn");
    let edit_url = |cx: &mut TestAppContext, value: &str| {
        with_providers(cx, &boot, |view, window, cx| {
            view.providers.edit_url.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        });
        cx.update_window(boot.window, |_, window, cx| window.input(value, cx))
            .unwrap();
    };
    edit_url(cx, "invalid");
    press(cx, &boot, "enter");
    assert_eq!(
        label_of(cx, boot.window, "provider-detail-error"),
        t(Locale::EnUs, "providers.form.baseUrl.invalid"),
    );
    edit_url(cx, &format!("http://127.0.0.1:{port}/v1"));
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("provider-detail-error").is_none())
    })
    .unwrap();
    click(cx, &boot, "provider-suggest-gpt-test");
    with_providers(cx, &boot, |view, _, cx| {
        assert_eq!(
            view.providers.edit_model.read(cx).value().as_ref(),
            "gpt-test"
        );
    });
    scroll_into_view(cx, &boot, &detail_id, "provider-edit-cancel");
    click(cx, &boot, "provider-edit-cancel");
    click(cx, &boot, "provider-model-star-gpt-other");
    cx.update(|cx| {
        let provider = &boot.state.read(cx).app().providers_list().unwrap()[0];
        assert_eq!(provider.default_model, "gpt-other");
        assert!(
            provider
                .visible_models
                .iter()
                .any(|model| model == "gpt-other")
        );
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("provider-model-visible-gpt-other").disabled(),
            Some(true)
        );
    })
    .unwrap();
    assert_eq!(
        label_of(cx, boot.window, "provider-model-default-gpt-other"),
        "Default"
    );
    click(cx, &boot, "provider-model-item-gpt-test");
    cx.update(|cx| {
        let providers = boot.state.read(cx).app().providers_list().unwrap();
        assert_eq!(providers[0].default_model, "gpt-test");
    });
}

#[gpui_kit::test]
fn reopened_mcp_settings_can_cancel_pending_oauth(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let id = cx.read(|cx| {
        boot.state
            .read(cx)
            .app()
            .mcp_create(CreateMcpServerInput {
                name: "pending-oauth".into(),
                url: format!("http://{}/mcp", listener.local_addr().unwrap()),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Oauth),
                client_id: None,
                allow_insecure_http: None,
                secret: None,
            })
            .unwrap()
            .id
    });
    open_tab(cx, &boot, MCP);
    click(cx, &boot, &format!("mcp-server-row-{id}-select"));
    click(cx, &boot, "mcp-oauth-start-btn");
    let page = cx.read(|cx| mcp_page(&boot, cx).downgrade());
    click(cx, &boot, "settings-close");
    assert!(
        page.upgrade().is_none(),
        "Settings should release the original page"
    );
    open_tab(cx, &boot, MCP);
    click(cx, &boot, &format!("mcp-server-row-{id}-select"));
    assert_eq!(
        label_of(cx, boot.window, "mcp-oauth-note"),
        t(Locale::EnUs, "mcp.oauth.waiting")
    );
    click(cx, &boot, "mcp-oauth-cancel-btn");
    until(cx, |cx| {
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find("mcp-oauth-start-btn")
                .is_some_and(|button| button.disabled() != Some(true))
        })
        .unwrap()
    });
    assert_eq!(
        label_of(cx, boot.window, "mcp-oauth-note"),
        t(Locale::EnUs, "mcp.oauth.cancelled")
    );
    cx.read(|cx| {
        let statuses = boot.state.read(cx).app().mcp_statuses().unwrap();
        assert!(statuses.iter().any(|status| {
            status.server_id == id
                && status.last_error.as_deref() == Some("OAuth authorization cancelled")
        }));
    });
}

#[gpui_kit::test]
async fn mcp_headers_connect_toggle_and_oauth_cancel(cx: &mut TestAppContext) {
    let (arrived, received) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let server = serve_mcp_lookup(Some((arrived, gate)));
    let port = server.port;
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "headers-demo");
    type_into(
        cx,
        boot.window,
        "mcp-add-url",
        &format!("http://127.0.0.1:{port}/mcp"),
    );
    click(cx, &boot, "mcp-add-save");
    let id = cx.update(|cx| boot.state.read(cx).app().mcp_list().unwrap()[0].id);
    click(cx, &boot, "mcp-edit-btn");
    click(cx, &boot, "mcp-auth-headers");
    type_into(cx, boot.window, "mcp-header-name", "X-Trace");
    type_into(cx, boot.window, "mcp-header-value", "alpha");
    click(cx, &boot, "mcp-header-add");
    assert_eq!(
        label_of(cx, boot.window, "mcp-header-remove-X-Trace"),
        format!("{} X-Trace", t(Locale::EnUs, "mcp.form.headers.remove"))
    );
    click(cx, &boot, "mcp-header-remove-X-Trace");
    type_into(cx, boot.window, "mcp-header-name", "Invalid Header");
    type_into(cx, boot.window, "mcp-header-value", "alpha");
    click(cx, &boot, "mcp-edit-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-card-error"),
        t(Locale::EnUs, "mcp.form.headers.invalid")
    );
    cx.update(|cx| {
        assert_eq!(
            boot.state.read(cx).app().mcp_list().unwrap()[0].auth_kind,
            McpAuthKind::None
        )
    });
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp.header_name.update(cx, |input, cx| {
            input.set_value("X-Saved-Directly", window, cx)
        });
    });
    click(cx, &boot, "mcp-edit-save");
    cx.update(|cx| {
        let server = &boot.state.read(cx).app().mcp_list().unwrap()[0];
        assert_eq!(server.auth_kind, McpAuthKind::Headers);
        assert!(
            server
                .header_names
                .iter()
                .any(|name| name == "X-Saved-Directly")
        );
        assert!(
            boot.state
                .read(cx)
                .toasts()
                .iter()
                .any(|toast| toast.message == "Secret saved.")
        );
    });
    with_mcp(cx, &boot, |view, _, _cx| {
        assert!(!view.mcp.editing);
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let shown = window.find("mcp-configured-headers");
        let shown = shown.label().unwrap_or_default();
        assert_eq!(shown, "X-Saved-Directly");
        assert!(window.try_find("mcp-connect-btn").is_some());
        assert!(window.try_find("mcp-disconnect-btn").is_none());
        assert_ne!(window.find("mcp-connect-btn").disabled(), Some(true));
    })
    .unwrap();
    click(cx, &boot, &format!("mcp-detail-enabled-{id}"));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("mcp-connect-btn").disabled(), Some(true));
    })
    .unwrap();
    cx.update(|cx| assert!(!boot.state.read(cx).app().mcp_list().unwrap()[0].enabled));
    click(cx, &boot, &format!("mcp-detail-enabled-{id}"));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.find("mcp-connect-btn").disabled(), Some(true));
        assert!(window.try_find("mcp-disconnect-btn").is_none());
    })
    .unwrap();
    assert_eq!(label_of(cx, boot.window, "mcp-connect-btn"), "Connect");
    click(cx, &boot, "mcp-edit-btn");
    click(cx, &boot, "mcp-connect-btn");
    received.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        label_of(cx, boot.window, "mcp-connect-btn"),
        t(Locale::EnUs, "mcp.connect.running")
    );
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("mcp-delete-btn").disabled(), Some(true));
        assert_eq!(window.find("mcp-edit-save").disabled(), Some(true));
        assert_eq!(
            window.find(format!("mcp-detail-enabled-{id}")).disabled(),
            Some(true)
        );
        assert!(window.try_find("mcp-disconnect-btn").is_none());
    })
    .unwrap();
    release.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find("mcp-disconnect-btn")
            .is_some_and(|button| button.disabled() != Some(true))
    })
    .await;
    assert_eq!(
        label_of(cx, boot.window, "mcp-disconnect-btn"),
        "Disconnect"
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-connect-btn").is_none());
    })
    .unwrap();
    click(cx, &boot, "mcp-disconnect-btn");
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find("mcp-connect-btn")
            .is_some_and(|button| button.disabled() != Some(true))
    })
    .await;
    assert_eq!(label_of(cx, boot.window, "mcp-connect-btn"), "Connect");

    click(cx, &boot, "mcp-add-btn");
    type_into(cx, boot.window, "mcp-add-name", "oauth-demo");
    let pending_oauth = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    type_into(
        cx,
        boot.window,
        "mcp-add-url",
        &format!("http://{}/mcp", pending_oauth.local_addr().unwrap()),
    );
    click(cx, &boot, "mcp-auth-oauth");
    click(cx, &boot, "mcp-add-url");
    press(cx, &boot, "enter");
    click(cx, &boot, "mcp-oauth-start-btn");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("mcp-oauth-cancel-btn").is_some());
        assert!(window.try_find("mcp-oauth-start-btn").is_none());
    })
    .unwrap();
    let oauth_id = with_mcp(cx, &boot, |view, _, _| view.mcp.selected.unwrap());
    click(cx, &boot, &format!("mcp-server-row-{id}-select"));
    click(cx, &boot, "settings-tab-general");
    click(cx, &boot, "settings-tab-chat-mcp");
    click(cx, &boot, &format!("mcp-server-row-{oauth_id}-select"));
    assert_eq!(
        label_of(cx, boot.window, "mcp-oauth-note"),
        t(Locale::EnUs, "mcp.oauth.waiting")
    );
    click(cx, &boot, "mcp-oauth-cancel-btn");
    drop(pending_oauth);
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find("mcp-oauth-start-btn")
            .is_some_and(|button| button.disabled() != Some(true))
    })
    .await;
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-oauth-cancel-btn").is_none());
        assert_eq!(window.find("mcp-oauth-start-btn").disabled(), None);
        assert!(window.try_find("mcp-card-error").is_none());
    })
    .unwrap();
    assert_eq!(
        label_of(cx, boot.window, "mcp-oauth-note"),
        t(Locale::EnUs, "mcp.oauth.cancelled")
    );

    // Reply after A -> B -> A so the error is from the earlier selection generation.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let (arrived, waiting) = std::sync::mpsc::channel();
    let (respond, response) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(&mut socket);
        let mut content_length = 0;
        loop {
            let mut line = String::new();
            assert!(std::io::BufRead::read_line(&mut reader, &mut line).unwrap() > 0);
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                content_length = value.trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
        }
        std::io::Read::read_exact(&mut reader, &mut vec![0; content_length]).unwrap();
        arrived
            .send(())
            .expect("test is waiting for MCP initialize");
        response.recv_timeout(Duration::from_secs(5)).unwrap();
        let _ = std::io::Write::write_all(
            &mut socket,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 14\r\nConnection: close\r\n\r\nOAuth rejected",
        );
    });
    let oauth = cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .mcp_create(CreateMcpServerInput {
                name: "late-oauth".into(),
                url: endpoint,
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Oauth),
                client_id: None,
                allow_insecure_http: None,
                secret: None,
            })
            .unwrap()
            .id
    });
    with_mcp(cx, &boot, |view, _, cx| {
        reload(view, cx);
        cx.notify();
    });
    render(cx, boot.window);
    click(cx, &boot, &format!("mcp-server-row-{oauth}-select"));
    click(cx, &boot, "mcp-oauth-start-btn");
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    click(cx, &boot, &format!("mcp-server-row-{id}-select"));
    click(cx, &boot, &format!("mcp-server-row-{oauth}-select"));
    respond.send(()).unwrap();
    cx.wait_for(boot.window, UI_WAIT, |window, cx| {
        !mcp_page(&boot, cx).read(cx).mcp.loading
            && window.try_find("mcp-oauth-start-btn").is_some()
            && boot
                .state
                .read(cx)
                .app()
                .mcp_statuses()
                .unwrap()
                .iter()
                .any(|item| item.server_id == oauth && item.state == McpConnectionState::Error)
    })
    .await;
    cx.update(|cx| {
        let statuses = boot.state.read(cx).app().mcp_statuses().unwrap();
        let status = statuses
            .iter()
            .find(|item| item.server_id == oauth)
            .unwrap();
        assert_eq!(status.state, McpConnectionState::Error);
        assert!(
            status
                .last_error
                .as_deref()
                .is_some_and(|message| message.contains("OAuth rejected"))
        );
    });
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-oauth-cancel-btn").is_none());
        assert!(window.try_find("mcp-card-error").is_none());
        assert!(window.find("mcp-last-error").visible());
    })
    .unwrap();
    with_mcp(cx, &boot, |view, _, cx| {
        view.mcp.hold_finished_oauth_for_test(oauth, cx);
        view.mcp.card_error = Some("Worker failed".into());
        cx.notify();
    });
    click(cx, &boot, "mcp-oauth-cancel-btn");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-oauth-note").is_none());
        assert!(window.find("mcp-last-error").visible());
        assert!(window.find("mcp-card-error").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn verifier_mcp_provider_and_live_inputs(cx: &mut TestAppContext) {
    let server = serve_mcp_lookup(None);
    let port = server.port;
    let boot = boot(cx);
    let (policy_id, locked_id, default_id, extra_id) = cx.update(|cx| {
        let app = boot.state.read(cx).app().clone();
        let policy = app
            .mcp_create(CreateMcpServerInput {
                name: "policy-demo".into(),
                url: format!("http://127.0.0.1:{port}/mcp"),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::None),
                client_id: None,
                allow_insecure_http: Some(true),
                secret: None,
            })
            .expect("mcp");
        let locked = app
            .mcp_create(CreateMcpServerInput {
                name: "locked".into(),
                url: "https://example.com/mcp".into(),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Token),
                client_id: None,
                allow_insecure_http: Some(false),
                secret: None,
            })
            .expect("locked");
        let default_provider = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Anthropic,
                name: "Anthropic".into(),
                base_url: None,
                default_model: "claude-sonnet-4-6".into(),
                visible_models: Some(vec!["claude-sonnet-4-6".into()]),
                options: None,
                enabled: Some(true),
                is_default: Some(true),
                api_key: None,
            })
            .expect("provider");
        let extra = app
            .providers_create(CreateProviderInput {
                kind: ProviderKind::Ollama,
                name: "Local".into(),
                base_url: Some("http://127.0.0.1:11434".into()),
                default_model: "llama".into(),
                visible_models: Some(vec!["llama".into()]),
                options: None,
                enabled: Some(true),
                is_default: Some(false),
                api_key: None,
            })
            .expect("extra");
        (policy.id, locked.id, default_provider.id, extra.id)
    });

    open_tab(cx, &boot, MCP);
    assert_eq!(
        label_of(cx, boot.window, &format!("mcp-secret-{locked_id}")),
        "No key configured"
    );
    click(cx, &boot, &format!("mcp-server-row-{policy_id}"));
    assert_eq!(
        label_of(cx, boot.window, &format!("mcp-status-{policy_id}")),
        "Disconnected"
    );
    let (app, tokio) = cx.update(|cx| {
        boot.state.update(cx, |state, cx| state.start_bridges(cx));
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    tokio
        .block_on(app.mcp_connect(&IdParams { id: policy_id }))
        .expect("background MCP connection");
    cx.wait_for(boot.window, UI_WAIT, |window, cx| {
        matches!(boot.state.read(cx).last_backend_event(), Some(BackendEvent::McpStatus(status))
            if status.server_id == policy_id && status.state == McpConnectionState::Connected)
            && window.find(format!("mcp-status-{policy_id}")).label() == Some("Connected")
    })
    .await;
    assert_eq!(
        label_of(cx, boot.window, &format!("mcp-status-{policy_id}")),
        "Connected"
    );
    let tool_slug = "mcp_policy_demo__lookup";
    let switch_id = format!("mcp-tool-{policy_id}-{tool_slug}");
    let details = format!("mcp-tool-details-{policy_id}-{tool_slug}");
    click(cx, &boot, &details);
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find(details.clone()).expanded(), Some(true));
        let schema_id = format!("mcp-tool-schema-{policy_id}-{tool_slug}");
        assert!(window.find(schema_id.clone()).visible());
        assert_eq!(
            painted_text(window, &schema_id).join(""),
            serde_json::to_string_pretty(&serde_json::json!({"type": "object", "properties": {}}))
                .unwrap(),
        );
        assert_eq!(
            window.find("mcp-refresh-btn").label(),
            Some("Refresh tools")
        );
    })
    .unwrap();
    click(cx, &boot, &details);
    let fresh = format!("mcp-tool-row-{policy_id}-mcp_policy_demo__fresh_tool");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find(fresh.clone()).is_none())
    })
    .unwrap();
    click(cx, &boot, "mcp-refresh-btn");
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        // Enabled AccessKit switches omit the disabled flag.
        window.try_find(fresh.clone()).is_some()
            && window
                .try_find(switch_id.clone())
                .is_some_and(|switch| switch.disabled() != Some(true))
    })
    .await;
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find(fresh).is_some())
    })
    .unwrap();
    assert_eq!(
        app.mcp_tools(&rv_core::McpToolsParams {
            id: Some(policy_id)
        })
        .unwrap()
        .len(),
        2
    );
    click(cx, &boot, &switch_id);
    cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let server = app
            .mcp_list()
            .unwrap()
            .into_iter()
            .find(|server| server.id == policy_id)
            .unwrap();
        assert_eq!(server.tool_policy.get("lookup"), Some(&false));
        assert!(!server.tool_policy.contains_key("mcp_policy_demo__lookup"));
        let tools = app
            .mcp_tools(&McpToolsParams {
                id: Some(policy_id),
            })
            .unwrap();
        let tool = tools.iter().find(|tool| tool.raw_name == "lookup").unwrap();
        assert!(!tool.enabled);
        assert!(tool.qualified_name.contains("lookup"));
    });

    click(cx, &boot, &format!("mcp-server-row-{locked_id}"));
    click(cx, &boot, "mcp-edit-btn");
    type_into(cx, boot.window, "mcp-edit-name", "Renamed");
    let renamed = label_of(cx, boot.window, "mcp-tool-prefix");
    assert!(renamed.to_lowercase().contains("renamed"), "{renamed}");
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp.edit_name.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
    });
    click(cx, &boot, "mcp-edit-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-edit-name-error"),
        "Enter a name."
    );
    with_mcp(cx, &boot, |view, _, _| {
        assert!(view.mcp.card_error.is_none());
        assert!(view.mcp.editing);
    });
    let edited = label_of(cx, boot.window, "mcp-tool-prefix");
    assert!(edited.starts_with("mcp_"), "{edited}");

    click(cx, &boot, "mcp-edit-cancel");
    with_mcp(cx, &boot, |view, _, _| {
        assert!(!view.mcp.editing);
        assert!(view.mcp.card_error.is_none());
    });
    click(cx, &boot, "mcp-import-json-btn");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("mcp-import-submit").disabled(), Some(true));
    })
    .unwrap();
    type_into(cx, boot.window, "mcp-import-textarea", "{");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("mcp-import-submit").disabled(), Some(true));
        let preview = window.find("mcp-import-preview");
        let preview = preview.label().unwrap_or_default();
        assert!(!preview.is_empty(), "{preview}");
    })
    .unwrap();
    click(cx, &boot, "mcp-import-cancel");

    click(cx, &boot, "mcp-add-btn");
    type_into(cx, boot.window, "mcp-add-name", "Live Name");
    let prefix = label_of(cx, boot.window, "mcp-prefix-preview");
    assert!(prefix.contains("mcp_live_name"), "{prefix}");

    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, &format!("provider-row-{default_id}"));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("provider-set-default-btn").disabled(),
            Some(true)
        );
        assert_eq!(
            window.find("provider-reasoning-label").label(),
            Some("Thinking effort")
        );
        assert_eq!(window.find("provider-effort-low").label(), Some("Low"));
        assert_eq!(window.find("provider-effort-high").label(), Some("High"));
        assert_eq!(
            window.find("provider-effort-medium").label(),
            Some("Medium")
        );
    })
    .unwrap();
    click(cx, &boot, &format!("provider-row-{extra_id}"));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(
            window.find("provider-set-default-btn").disabled(),
            Some(true)
        );
    })
    .unwrap();
    click(cx, &boot, &format!("provider-toggle-{extra_id}"));
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("provider-set-default-btn").disabled(),
            Some(true)
        );
    })
    .unwrap();
    type_into(cx, boot.window, "provider-model-filter", "zzzz-none");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("provider-model-item-llama").is_none());
    })
    .unwrap();

    open_tab(cx, &boot, SKILLS);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("skill-row-builtin-album-cleanup").is_some());
    })
    .unwrap();
    type_into(cx, boot.window, "skills-filter-input", "zzzz-none");
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("skill-row-builtin-album-cleanup").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn all_settings_form_placeholders_follow_the_locale(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    for locale in SUPPORTED_LOCALES {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        let text = |key| t(locale, key);
        open_tab(cx, &boot, MCP);
        with_mcp(cx, &boot, |view, _, cx| {
            let mcp = &view.mcp;
            let id = client_id_placeholder(locale);
            let optional = client_secret_placeholder(locale);
            for (input, expected) in [
                (&mcp.add_name, text("mcp.form.name.placeholder")),
                (&mcp.edit_name, text("mcp.form.name.placeholder")),
                (&mcp.add_url, text("mcp.form.url.placeholder")),
                (&mcp.edit_url, text("mcp.form.url.placeholder")),
                (&mcp.add_token, text("mcp.form.token.placeholder")),
                (&mcp.edit_token, text("mcp.form.token.placeholder")),
                (&mcp.header_name, text("mcp.form.headers.name")),
                (&mcp.header_value, text("mcp.form.headers.value")),
                (&mcp.client_id, id),
                (&mcp.edit_client_id, id),
                (&mcp.client_secret, optional),
                (&mcp.edit_client_secret, optional),
            ] {
                let input = input.read(cx).presentation();
                assert!(!expected.is_empty());
                assert_eq!(input.placeholder().as_str(), expected, "{locale:?}");
            }
            assert_eq!(
                mcp.import_text
                    .read(cx)
                    .presentation()
                    .placeholder()
                    .as_str(),
                import_placeholder(locale)
            );
        });
        open_tab(cx, &boot, PROVIDERS);
        with_providers(cx, &boot, |view, _, cx| {
            let providers = &view.providers;
            let url = base_url_placeholder(providers.kind, locale);
            for (input, expected) in [
                (&providers.add_name, text("providers.form.name.placeholder")),
                (
                    &providers.edit_name,
                    text("providers.form.name.placeholder"),
                ),
                (&providers.add_url, url),
                (&providers.edit_url, url),
                (
                    &providers.add_model,
                    text("providers.form.model.placeholder"),
                ),
                (
                    &providers.edit_model,
                    text("providers.form.model.placeholder"),
                ),
                (
                    &providers.add_key,
                    text("providers.form.key.placeholderAdd"),
                ),
                (&providers.key, text("providers.form.key.placeholderEdit")),
                (
                    &providers.custom_model,
                    text("providers.models.addPlaceholder"),
                ),
                (
                    &providers.model_filter,
                    text("providers.models.sectionTitle"),
                ),
            ] {
                let input = input.read(cx).presentation();
                assert!(!expected.is_empty());
                assert_eq!(input.placeholder().as_str(), expected, "{locale:?}");
            }
        });
        open_tab(cx, &boot, SKILLS);
        with_skills(cx, &boot, |view, _, cx| {
            let search = view.skills.search.read(cx).presentation();
            assert_eq!(
                search.placeholder().as_str(),
                text("skills.search.placeholder")
            );
        });
    }
    open_tab(cx, &boot, MCP);

    let locale = Locale::Fr;
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(locale, cx))
    });
    click(cx, &boot, "mcp-primary-add");
    for (auth, fields) in [
        (
            "token",
            &[
                ("mcp-add-token-label", "mcp.form.token.label"),
                ("mcp-add-token-hint", "mcp.form.token.hintAdd"),
            ][..],
        ),
        (
            "headers",
            &[
                ("mcp-header-name-label", "mcp.form.headers.name"),
                ("mcp-header-value-label", "mcp.form.headers.value"),
            ],
        ),
        (
            "oauth",
            &[
                ("mcp-client-id-label", "mcp.form.oauth.clientId.label"),
                ("mcp-client-id-hint", "mcp.form.oauth.clientId.hint"),
                (
                    "mcp-client-secret-label",
                    "mcp.form.oauth.clientSecret.label",
                ),
                ("mcp-client-secret-hint", "mcp.form.oauth.clientSecret.hint"),
            ],
        ),
    ] {
        click(cx, &boot, &format!("mcp-auth-{auth}"));
        for (id, key) in fields {
            assert_eq!(label_of(cx, boot.window, id), t(locale, key));
        }
    }
    for (id, key) in [
        ("mcp-add-name-label", "mcp.form.name.label"),
        ("mcp-add-url-label", "mcp.form.url.label"),
        ("mcp-form-auth-label", "mcp.form.auth.label"),
    ] {
        assert_eq!(label_of(cx, boot.window, id), t(locale, key));
    }

    type_into(cx, boot.window, "mcp-add-name", "Direct headers");
    type_into(cx, boot.window, "mcp-add-url", "https://example.test/mcp");
    click(cx, &boot, "mcp-auth-headers");
    type_into(cx, boot.window, "mcp-header-name", "X-Direct");
    type_into(cx, boot.window, "mcp-header-value", "value");
    click(cx, &boot, "mcp-add-save");
    cx.update(|cx| {
        let servers = boot.state.read(cx).app().mcp_list().unwrap();
        assert_eq!(servers[0].header_names, ["X-Direct"]);
    });

    click(cx, &boot, "mcp-edit-btn");
    for (auth, fields) in [
        (
            "headers",
            &[("mcp-headers-hint", "mcp.form.headers.hint")][..],
        ),
        (
            "token",
            &[
                ("mcp-edit-secret-label", "mcp.form.token.label"),
                ("mcp-edit-secret-hint", "mcp.form.token.hintEdit"),
            ],
        ),
        (
            "oauth",
            &[
                ("mcp-edit-client-id-label", "mcp.form.oauth.clientId.label"),
                ("mcp-edit-client-id-hint", "mcp.form.oauth.clientId.hint"),
                ("mcp-edit-secret-label", "mcp.form.oauth.clientSecret.label"),
                ("mcp-edit-secret-hint", "mcp.form.oauth.clientSecret.hint"),
            ],
        ),
    ] {
        click(cx, &boot, &format!("mcp-auth-{auth}"));
        for (id, key) in fields {
            assert_eq!(label_of(cx, boot.window, id), t(locale, key));
        }
    }
    for (id, key) in [
        ("mcp-edit-name-label", "mcp.form.name.label"),
        ("mcp-edit-url-label", "mcp.form.url.label"),
        ("mcp-form-auth-label", "mcp.form.auth.label"),
    ] {
        assert_eq!(label_of(cx, boot.window, id), t(locale, key));
    }
}

#[gpui_kit::test]
async fn provider_detail_parity_and_missing_provider_errors(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let locale = Locale::Fr;
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(locale, cx))
    });
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "provider-preset-ollama");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window.find("provider-allow-insecure").checked(),
            Some(false)
        );
        assert_eq!(
            window.find("provider-add-url").placeholder(),
            Some("http://127.0.0.1:11434")
        );
    })
    .unwrap();
    click(cx, &boot, "provider-add-save");
    let ollama = cx.update(|cx| {
        let providers = boot.state.read(cx).app().providers_list().unwrap();
        assert_ne!(
            providers[0].options.get("allowInsecureHttp"),
            Some(&serde_json::Value::Bool(true))
        );
        providers[0].id
    });
    assert_eq!(
        label_of(cx, boot.window, "provider-reasoning-preview"),
        t(locale, "agent.effort.unsupported")
    );
    assert_eq!(
        label_of(
            cx,
            boot.window,
            &format!("provider-detail-default-{ollama}")
        )
        .as_str(),
        t(locale, "providers.default.badge")
    );
    click(cx, &boot, "provider-preset-openai");
    click(cx, &boot, "provider-dialect-responses");
    click(cx, &boot, "provider-add-save");
    let openai = cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .providers_list()
            .unwrap()
            .into_iter()
            .find(|provider| provider.kind == ProviderKind::Openai)
            .unwrap()
            .id
    });
    assert_eq!(
        label_of(cx, boot.window, &format!("provider-detail-kind-{openai}")),
        "OpenAI"
    );
    assert_eq!(
        label_of(
            cx,
            boot.window,
            &format!("provider-detail-dialect-{openai}")
        ),
        t(locale, "providers.protocol.openai-responses")
    );
    assert_eq!(
        label_of(cx, boot.window, "provider-effective-base-url"),
        "https://api.openai.com/v1"
    );

    click(cx, &boot, &format!("provider-detail-enabled-{openai}"));
    cx.update(|cx| {
        let app = boot.state.read(cx).app();
        assert!(
            !app.providers_list()
                .unwrap()
                .iter()
                .find(|provider| provider.id == openai)
                .unwrap()
                .enabled
        );
    });
    click(cx, &boot, &format!("provider-detail-enabled-{openai}"));
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("provider-save-key-btn").disabled(), Some(true));
    })
    .unwrap();
    type_into(cx, boot.window, "provider-key-input", "   ");
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("provider-save-key-btn").disabled(), Some(true));
    })
    .unwrap();
    type_into(cx, boot.window, "provider-key-input", "test-key");
    render(cx, boot.window);
    cx.update_window(boot.window, |_, window, _| {
        assert_ne!(window.find("provider-save-key-btn").disabled(), Some(true));
    })
    .unwrap();
    click(cx, &boot, "provider-edit-btn");
    with_providers(cx, &boot, |view, window, cx| {
        view.providers
            .edit_name
            .update(cx, |input, cx| input.set_value("", window, cx));
    });
    click(cx, &boot, "provider-edit-save");
    assert_eq!(
        label_of(cx, boot.window, "provider-detail-error"),
        t(locale, "providers.form.name.required")
    );
    click(cx, &boot, "provider-edit-cancel");
    with_providers(cx, &boot, |view, _, _| {
        assert!(!view.providers.editing);
        assert!(view.providers.error.is_none());
        view.providers.discovered.push("secondary-model".into());
    });
    cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .providers_delete(&IdParams { id: openai })
            .unwrap();
    });
    click(cx, &boot, &format!("provider-detail-enabled-{openai}"));
    assert!(
        label_of(cx, boot.window, "provider-detail-error")
            .contains(t(locale, "providers.error.not-found"))
    );
    click(cx, &boot, "provider-model-visible-secondary-model");
    assert!(
        label_of(cx, boot.window, "provider-detail-error")
            .contains(t(locale, "providers.error.not-found"))
    );
    click(cx, &boot, "provider-test-btn");
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find("provider-test-result")
            .and_then(|result| result.label().map(str::to_owned))
            .is_some_and(|label| label.starts_with(t(locale, "providers.test.failure")))
    })
    .await;
    let test_error = label_of(cx, boot.window, "provider-test-result");
    assert!(
        test_error.starts_with(t(locale, "providers.test.failure")),
        "{test_error}"
    );
    assert!(
        test_error.contains(t(locale, "providers.error.not-found")),
        "{test_error}"
    );
}

#[gpui_kit::test]
fn mcp_import_covers_shell_and_keeps_errors_in_the_modal(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let locale = Locale::Fr;
    cx.update(|cx| {
        boot.state
            .update(cx, |state, cx| state.set_locale(locale, cx))
    });
    open_tab(cx, &boot, MCP);
    assert_eq!(
        label_of(cx, boot.window, "mcp-empty"),
        t(locale, "mcp.empty.title")
    );
    assert_eq!(
        label_of(cx, boot.window, "mcp-import-json-btn"),
        "Importer un fichier JSON"
    );
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            state.set_theme(rv_core::ThemePreference::Dark, cx)
        })
    });
    click(cx, &boot, "mcp-import-json-btn");
    cx.update_window(boot.window, |_, window, cx| {
        let dialog = window.find("dialog-0").bounds();
        let backdrop = window.find("dialog-1");
        assert_eq!(backdrop.bounds(), dialog);
        assert!(window.find("mcp-import-card").visible());
        assert_eq!(
            window.find("mcp-import-textarea").label(),
            Some("Importer depuis le JSON de Claude ou Cursor")
        );
        let theme = boot.state.read(cx).mono_theme();
        assert!(theme.is_dark);
        assert_eq!(
            gpui_kit::component::theme::Theme::global(cx).mode,
            gpui_kit::component::theme::ThemeMode::Dark
        );
    })
    .unwrap();
    type_into(
        cx,
        boot.window,
        "mcp-import-textarea",
        r#"[{"name":"Duplicate","url":"https://one.example/mcp"},{"name":"Duplicate","url":"https://two.example/mcp"}]"#,
    );
    click(cx, &boot, "mcp-import-submit");
    let error = label_of(cx, boot.window, "mcp-import-error");
    assert!(error.contains("Duplicate"), "{error}");
    cx.update(|cx| {
        let state = boot.state.read(cx);
        assert_eq!(state.app().mcp_list().unwrap().len(), 1);
        assert!(
            state
                .toasts()
                .iter()
                .any(|toast| toast.message.starts_with("Serveurs MCP importés : 1"))
        );
    });
    with_mcp(cx, &boot, |view, window, cx| {
        let mut remaining: serde_json::Value =
            serde_json::from_str(&view.mcp.import_text.read(cx).value()).unwrap();
        assert_eq!(
            remaining,
            serde_json::json!([{"name":"Duplicate","url":"https://two.example/mcp"}])
        );
        remaining[0]["name"] = "Retried".into();
        view.mcp.import_text.update(cx, |input, cx| {
            input.set_value(remaining.to_string(), window, cx)
        });
    });
    click(cx, &boot, "mcp-import-submit");
    cx.update(|cx| {
        let servers = boot.state.read(cx).app().mcp_list().unwrap();
        assert_eq!(
            servers
                .into_iter()
                .map(|server| server.name)
                .collect::<Vec<_>>(),
            ["Duplicate", "Retried"]
        );
    });
    click(cx, &boot, "mcp-import-json-btn");
    with_mcp(cx, &boot, |view, _, cx| {
        assert!(view.mcp.import_text.read(cx).value().is_empty())
    });
    press(cx, &boot, "escape");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("dialog-1").is_none());
        assert!(window.try_find("mcp-import-card").is_none());
        assert!(window.try_find("settings-dialog").is_some());
        assert_eq!(window.find("mcp-import-json-btn").focused(), Some(true));
    })
    .unwrap();
    press(cx, &boot, "escape");
    cx.update(|cx| assert!(!boot.state.read(cx).settings_open()));
}

#[gpui_kit::test]
fn mcp_secret_failure_reloads_metadata_and_preserves_edit_mode(cx: &mut TestAppContext) {
    use rv_secrets::{KeyringError, SecretCipher, SecretDecryptResult};

    struct ReadOnlyCipher;
    impl SecretCipher for ReadOnlyCipher {
        fn is_available(&self) -> bool {
            true
        }
        fn encrypt(&self, _: &str) -> Result<String, KeyringError> {
            Err(KeyringError::keyring("Cannot write to fixture keychain"))
        }
        fn decrypt(&self, _: &str) -> Result<SecretDecryptResult, KeyringError> {
            Err(KeyringError::keyring("No fixture keychain entry"))
        }
    }

    let boot = boot_with_config(cx, |config| {
        config.secret_cipher = Some(Arc::new(ReadOnlyCipher))
    });
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "Metadata only");
    type_into(cx, boot.window, "mcp-add-url", "https://example.test/mcp");
    click(cx, &boot, "mcp-add-save");
    click(cx, &boot, "mcp-edit-btn");
    click(cx, &boot, "mcp-auth-token");
    type_into(cx, boot.window, "mcp-edit-secret", "fixture-token");
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp.edit_name.update(cx, |input, cx| {
            input.set_value("Metadata changed", window, cx)
        });
    });
    click(cx, &boot, "mcp-edit-save");
    let error = label_of(cx, boot.window, "mcp-card-error");
    assert!(
        error.starts_with(t(Locale::EnUs, "mcp.form.secretError")),
        "{error}"
    );
    assert!(
        error.contains("Cannot write to fixture keychain"),
        "{error}"
    );
    with_mcp(cx, &boot, |view, _, cx| {
        assert!(view.mcp.editing);
        let server = &view.mcp.servers[0];
        assert_eq!(server.name, "Metadata changed");
        assert_eq!(server.auth_kind, McpAuthKind::Token);
        assert!(!server.secret_configured);
        assert_eq!(
            boot.state.read(cx).app().mcp_list().unwrap(),
            view.mcp.servers
        );
    });
}

#[gpui_kit::test]
fn mcp_header_name_without_a_value_validates_and_omits_the_secret(cx: &mut TestAppContext) {
    let boot = boot(cx);
    cx.update_window(boot.window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "Header parity");
    type_into(cx, boot.window, "mcp-add-url", "https://example.test/mcp");
    click(cx, &boot, "mcp-auth-headers");
    type_into(cx, boot.window, "mcp-header-value", "value with no name");
    click(cx, &boot, "mcp-add-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-add-error"),
        t(Locale::EnUs, "mcp.form.headers.invalid")
    );
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp
            .header_value
            .update(cx, |input, cx| input.set_value("", window, cx));
    });
    type_into(cx, boot.window, "mcp-header-name", "Invalid Name");
    click(cx, &boot, "mcp-add-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-add-error"),
        t(Locale::EnUs, "mcp.form.headers.invalid")
    );
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp
            .header_name
            .update(cx, |input, cx| input.set_value("X-Optional", window, cx));
        view.mcp
            .add_url
            .update(cx, |input, cx| input.set_value("invalid-url", window, cx));
    });
    click(cx, &boot, "mcp-add-url");
    with_mcp(cx, &boot, |view, window, cx| {
        assert!(
            view.mcp
                .add_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
        assert!(view.mcp.field_errors[1].is_none());
    });
    press(cx, &boot, "tab");
    with_mcp(cx, &boot, |view, window, cx| {
        assert!(
            !view
                .mcp
                .add_url
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    assert_eq!(
        label_of(cx, boot.window, "mcp-add-url-error"),
        t(Locale::EnUs, "mcp.form.url.invalid")
    );
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp.add_url.update(cx, |input, cx| {
            input.set_value("https://example.test/mcp", window, cx)
        });
    });
    click(cx, &boot, "mcp-add-save");
    cx.update(|cx| {
        let servers = boot.state.read(cx).app().mcp_list().unwrap();
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].auth_kind, McpAuthKind::Headers);
        assert!(!servers[0].secret_configured);
        assert!(servers[0].header_names.is_empty());
    });

    click(cx, &boot, "mcp-edit-btn");
    type_into(cx, boot.window, "mcp-header-name", "X-Saved");
    type_into(cx, boot.window, "mcp-header-value", "local-test");
    click(cx, &boot, "mcp-edit-save");
    click(cx, &boot, "mcp-edit-btn");
    type_into(cx, boot.window, "mcp-header-name", "X-Optional");
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp.edit_url.update(cx, |input, cx| {
            input.set_value("https://example.test/new", window, cx)
        });
    });
    click(cx, &boot, "mcp-edit-save");
    cx.update(|cx| {
        let servers = boot.state.read(cx).app().mcp_list().unwrap();
        assert_eq!(servers[0].url, "https://example.test/new");
        assert!(servers[0].secret_configured);
        assert_eq!(servers[0].header_names, ["X-Saved"]);
    });
}

#[gpui_kit::test]
fn mcp_invalid_resubmit_replaces_stale_add_and_edit_errors(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let (alpha, beta) = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let create = |name: &str| {
            app.mcp_create(CreateMcpServerInput {
                name: name.into(),
                url: "https://example.test/mcp".into(),
                enabled: Some(false),
                tool_policy: None,
                auth_kind: None,
                client_id: None,
                allow_insecure_http: None,
                secret: None,
            })
            .unwrap()
            .id
        };
        (create("alpha"), create("beta"))
    });
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "alpha");
    type_into(cx, boot.window, "mcp-add-url", "https://example.test/mcp");
    click(cx, &boot, "mcp-add-save");
    assert!(label_of(cx, boot.window, "mcp-add-error").contains("alpha"));
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp
            .add_url
            .update(cx, |input, cx| input.set_value("invalid-url", window, cx));
    });
    click(cx, &boot, "mcp-add-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-add-url-error"),
        t(Locale::EnUs, "mcp.form.url.invalid")
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-add-error").is_none())
    })
    .unwrap();
    click(cx, &boot, "mcp-add-cancel");
    click(cx, &boot, "mcp-primary-add");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("mcp-add-name").value(), Some(""));
        assert!(window.try_find("mcp-add-url-error").is_none());
        assert!(window.try_find("mcp-add-error").is_none());
    })
    .unwrap();
    click(cx, &boot, "mcp-add-cancel");

    click(cx, &boot, &format!("mcp-server-row-{beta}"));
    click(cx, &boot, "mcp-edit-btn");
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp
            .edit_name
            .update(cx, |input, cx| input.set_value("alpha", window, cx));
    });
    click(cx, &boot, "mcp-edit-save");
    assert!(label_of(cx, boot.window, "mcp-card-error").contains("alpha"));
    with_mcp(cx, &boot, |view, window, cx| {
        view.mcp
            .edit_url
            .update(cx, |input, cx| input.set_value("invalid-url", window, cx));
    });
    click(cx, &boot, "mcp-edit-save");
    assert_eq!(
        label_of(cx, boot.window, "mcp-edit-url-error"),
        t(Locale::EnUs, "mcp.form.url.invalid")
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-card-error").is_none())
    })
    .unwrap();
    type_into(cx, boot.window, "mcp-edit-url", "x");
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("mcp-edit-url-error").is_none());
    })
    .unwrap();
    click(cx, &boot, "mcp-edit-cancel");
    click(cx, &boot, "mcp-edit-btn");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("mcp-edit-name").value(), Some("beta"));
        assert!(window.try_find("mcp-edit-url-error").is_none());
        assert!(window.try_find("mcp-card-error").is_none());
    })
    .unwrap();
    cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let mut names: Vec<_> = app
            .mcp_list()
            .unwrap()
            .into_iter()
            .map(|server| (server.id, server.name))
            .collect();
        names.sort_by_key(|(id, _)| *id);
        assert_eq!(
            names,
            [(alpha, "alpha".to_owned()), (beta, "beta".to_owned())]
        );
    });
}

#[gpui_kit::test]
fn provider_and_mcp_edit_toggles_expose_expanded_state(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "provider-preset-anthropic");
    click(cx, &boot, "provider-add-save");
    let id = cx.update(|cx| boot.state.read(cx).app().providers_list().unwrap()[0].id);
    click(cx, &boot, &format!("provider-row-{id}"));
    for (tab, toggle, form) in [
        (PROVIDERS, "provider-edit-btn", "provider-edit-form"),
        (MCP, "mcp-edit-btn", "mcp-edit-form"),
    ] {
        open_tab(cx, &boot, tab);
        if tab == MCP {
            click(cx, &boot, "mcp-primary-add");
            type_into(cx, boot.window, "mcp-add-name", "Expansion test");
            type_into(cx, boot.window, "mcp-add-url", "https://example.test/mcp");
            click(cx, &boot, "mcp-add-save");
        }
        cx.update_window(boot.window, |_, window, _| {
            assert_eq!(window.find(toggle).expanded(), Some(false));
            assert!(window.try_find(form).is_none());
        })
        .unwrap();
        for expanded in [true, false] {
            click(cx, &boot, toggle);
            cx.update_window(boot.window, |_, window, _| {
                assert_eq!(window.find(toggle).expanded(), Some(expanded));
                assert_eq!(window.try_find(form).is_some(), expanded);
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn skills_install_toggle_exposes_expanded_state(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SKILLS);
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(window.find("skills-install-toggle").expanded(), Some(false));
    })
    .unwrap();
    for expanded in [true, false] {
        click(cx, &boot, "skills-install-toggle");
        cx.update_window(boot.window, |_, window, _| {
            assert_eq!(
                window.find("skills-install-toggle").expanded(),
                Some(expanded)
            );
            assert_eq!(window.try_find("skill-install-path").is_some(), expanded);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_radio_groups_select_and_move_focus_with_navigation_keys(cx: &mut TestAppContext) {
    let boot = boot(cx);
    for (tab, group, first, last) in [
        (
            SettingsTab::Appearance,
            "settings-theme-options",
            "settings-theme-system",
            "settings-theme-dark",
        ),
        (
            SettingsTab::Playback,
            "settings-playback-mode-options",
            "settings-playback-mode-sequential",
            "settings-playback-mode-shuffle",
        ),
        (
            SettingsTab::About,
            "about-log-level-options",
            "about-log-level-info",
            "about-log-level-debug",
        ),
        (
            SKILLS,
            "skills-filter-options",
            "skills-filter-all",
            "skills-filter-user",
        ),
    ] {
        open_tab(cx, &boot, tab);
        click(cx, &boot, first);
        cx.update_window(boot.window, |_, window, cx| {
            assert!(
                window
                    .find(group)
                    .label()
                    .is_some_and(|label| !label.is_empty())
            );
            assert_eq!(window.find(first).role(), Some(Role::Tab));
            for (key, chosen, other) in [
                ("end", last, first),
                ("home", first, last),
                ("up", last, first),
                ("right", first, last),
            ] {
                window.press(if key == "up" { "left" } else { key }, cx);
                window.press("enter", cx);
                let node = window.find(chosen);
                assert_eq!(node.selected(), Some(true));
                assert_eq!(node.focused(), Some(true));
                assert_eq!(window.find(other).selected(), Some(false));
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn settings_form_radio_groups_expose_checked_state_and_keyboard_navigation(
    cx: &mut TestAppContext,
) {
    fn navigate(
        cx: &mut TestAppContext,
        boot: &Boot,
        group: &'static str,
        options: &[&'static str],
    ) {
        click(cx, boot, options[0]);
        cx.update_window(boot.window, |_, window, cx| {
            assert_eq!(
                window.within(group).find_all_by_role(Role::Tab).len(),
                options.len()
            );
            assert!(
                window
                    .find(group)
                    .label()
                    .is_some_and(|label| !label.is_empty())
            );
            for (key, selected) in [
                ("home", 0),
                ("right", 1),
                ("left", 0),
                ("up", options.len() - 1),
                ("down", 0),
                ("end", options.len() - 1),
                ("home", 0),
            ] {
                window.press(
                    match key {
                        "up" => "left",
                        "down" => "right",
                        _ => key,
                    },
                    cx,
                );
                window.press("enter", cx);
                for (index, option) in options.iter().enumerate() {
                    let node = window.find(*option);
                    assert_eq!(node.role(), Some(Role::Tab));
                    assert_eq!(
                        node.selected(),
                        Some(index == selected),
                        "{group}: {key}: {option}"
                    );
                    if index == selected {
                        assert_eq!(node.focused(), Some(true));
                    }
                }
            }
        })
        .unwrap();
    }

    let boot = boot(cx);
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "provider-preset-openai");
    navigate(
        cx,
        &boot,
        "provider-kind-options",
        &[
            "provider-kind-openai",
            "provider-kind-openai-compatible",
            "provider-kind-anthropic",
            "provider-kind-gemini",
            "provider-kind-ollama",
        ],
    );
    click(cx, &boot, "provider-kind-openai-compatible");
    navigate(
        cx,
        &boot,
        "provider-dialect-options",
        &["provider-dialect-chat", "provider-dialect-responses"],
    );
    with_providers(cx, &boot, |view, _, _| {
        assert_eq!(view.providers.kind, ProviderKind::OpenaiCompatible);
        assert_eq!(view.providers.dialect, ApiDialect::ChatCompletions);
    });

    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    navigate(
        cx,
        &boot,
        "mcp-auth-options",
        &[
            "mcp-auth-none",
            "mcp-auth-token",
            "mcp-auth-headers",
            "mcp-auth-oauth",
        ],
    );
    with_mcp(cx, &boot, |view, _, _| {
        assert_eq!(view.mcp.auth, McpAuthKind::None)
    });

    open_tab(cx, &boot, SettingsTab::Playback);
    click(cx, &boot, "settings-cache-limit-512mb");
    cx.update(|cx| {
        boot.state.update(cx, |state, cx| {
            let mut playback = state.settings().playback;
            playback.cache_limit_bytes = Some(123);
            state.patch_settings(
                SettingsPatch {
                    playback: Some(Some(playback)),
                    ..SettingsPatch::default()
                },
                cx,
            );
        })
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let badge = window.find("settings-cache-limit-custom");
        assert!(badge.visible());
        assert!(badge.label().is_some_and(|label| label.contains("123 B")));
        assert_ne!(badge.role(), Some(Role::Tab));
        for id in [
            "settings-cache-limit-512mb",
            "settings-cache-limit-1gb",
            "settings-cache-limit-2gb",
            "settings-cache-limit-5gb",
            "settings-cache-limit-unlimited",
        ] {
            assert_eq!(window.find(id).role(), Some(Role::Tab));
            assert_eq!(window.find(id).selected(), Some(false));
        }
        window.focus_prev(cx);
        window.press("tab", cx);
        assert!(
            window
                .within("settings-cache-limit-options")
                .find_all_by_role(Role::Tab)
                .iter()
                .any(|tab| tab.focused() == Some(true))
        );
        assert!(window.find("settings-cache-limit-custom").visible());
        assert_eq!(
            boot.state.read(cx).settings().playback.cache_limit_bytes,
            Some(123)
        );
    })
    .unwrap();
    navigate(
        cx,
        &boot,
        "settings-cache-limit-options",
        &[
            "settings-cache-limit-512mb",
            "settings-cache-limit-1gb",
            "settings-cache-limit-2gb",
            "settings-cache-limit-5gb",
            "settings-cache-limit-unlimited",
        ],
    );
    cx.update_window(boot.window, |_, window, cx| {
        assert!(window.try_find("settings-cache-limit-custom").is_none());
        assert_eq!(
            boot.state.read(cx).settings().playback.cache_limit_bytes,
            Some(512 * 1024 * 1024)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_tabs_link_active_panel_in_accesskit(cx: &mut TestAppContext) {
    let boot = boot(cx);
    for tab in [SettingsTab::General, MCP] {
        open_tab(cx, &boot, tab);
        cx.update_window(boot.window, |_, window, cx| {
            window.render_frame(cx);
            {
                let nodes = settings_accesskit();
                let tabs = &nodes["settings-tabs"];
                let panel = &nodes["settings-content-scroll"];
                assert_eq!(tabs.role(), Role::TabList);
                assert_eq!(
                    tabs.orientation(),
                    Some(gpui_kit::accesskit::Orientation::Vertical)
                );
                assert_eq!(tabs.children().len(), TABS.len());
                assert_eq!(window.find("settings-tabs").role(), Some(tabs.role()));
                for item in TABS {
                    let snapshot = window.find(tab_id(item));
                    assert_eq!(snapshot.role(), Some(Role::Tab));
                    assert_eq!(snapshot.selected(), Some(item == tab));
                    assert_eq!(snapshot.label(), Some(t(Locale::EnUs, section_key(item))));
                }
                let index = TABS.iter().position(|item| *item == tab).unwrap();
                let id = tabs.children()[index];
                assert_ne!(id.0, 0);
                assert_eq!(panel.role(), Role::TabPanel);
                assert_eq!(panel.labelled_by(), &[id]);
                let active = window.find(tab_id(tab));
                let snapshot = window.find("settings-content-scroll");
                assert_eq!(snapshot.role(), Some(panel.role()));
                assert_eq!(snapshot.label(), panel.label());
                assert_eq!(panel.label(), active.label());
                assert_eq!(
                    panel.author_id(),
                    Some(format!("{}-panel", tab_id(tab)).as_str())
                );
            }
            if window.is_a11y_active() && std::env::var("GPUI_A11Y_ACTIVE").as_deref() == Ok("1") {
                let tree = window.debug_a11y_tree_json().expect("AccessKit tree");
                let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
                let nodes = tree["nodes"].as_object().unwrap();
                let tabs = nodes
                    .values()
                    .find(|node| node["aria"]["role"] == "TabList")
                    .unwrap();
                assert_eq!(tabs["aria"]["orientation"], "Vertical");
                let active = tabs["children"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| &nodes[id.as_str().unwrap()])
                    .find(|node| node["aria"]["role"] == "Tab" && node["aria"]["selected"] == true)
                    .unwrap();
                let id = active["accesskit_id"].as_str().unwrap().parse().unwrap();
                let panel = nodes
                    .values()
                    .find(|node| node["aria"]["role"] == "TabPanel")
                    .unwrap();
                assert_eq!(panel["aria"]["label"], active["aria"]["label"]);
                {
                    let nodes = settings_accesskit();
                    assert_eq!(
                        nodes["settings-content-scroll"].labelled_by(),
                        &[gpui_kit::accesskit::NodeId(id)]
                    );
                }
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn mcp_import_blocks_settings_escape_before_the_next_frame(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    cx.update_window(boot.window, |_, window, cx| {
        // Dispatch against the previous frame, as if Escape arrived before the modal was drawn.
        mcp_page(&boot, cx).update(cx, |page, _| page.mcp.importing = true);
        window.dispatch_action(Box::new(gpui_kit::component::input::Escape), cx);
    })
    .unwrap();
    cx.read(|cx| {
        assert!(
            boot.state.read(cx).settings_open(),
            "Escape closed Settings during MCP import"
        );
    });
}

#[gpui_kit::test]
fn mcp_import_cycles_keyboard_focus_and_escape_respects_composition(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-import-json-btn");
    let json = r#"[{"name":"Server","url":"https://example.test/mcp"}]"#;
    type_into(cx, boot.window, "mcp-import-textarea", json);
    cx.update_window(boot.window, |_, window, cx| {
        let page = mcp_page(&boot, cx);
        let view = page.read(cx);
        let editor = view.mcp.import_text.read(cx).focus_handle(cx);
        let cancel = view.mcp.import_cancel.clone();
        let submit = view.mcp.import_submit.clone();
        let trigger = view.mcp.import_trigger.clone();
        assert!(editor.is_focused(window));
        for (key, sequence) in [
            ("tab", [&cancel, &submit, &editor]),
            ("shift-tab", [&submit, &cancel, &editor]),
        ] {
            for expected in sequence {
                window.press(key, cx);
                assert!(
                    expected.is_focused(window),
                    "{key} did not reach the expected control"
                );
            }
        }
        let input = mcp_page(&boot, cx).read(cx).mcp.import_text.clone();
        assert_eq!(input.read(cx).value().as_ref(), json);
        let bounds = window.find("mcp-import-textarea").bounds();
        TestInput::new(ElementInputHandler::new(bounds, input.clone()), window).compose_text(
            None,
            "語",
            Some(1..1),
            cx,
        );
        window.press("escape", cx);
        assert!(window.find("mcp-import-card").visible());
        assert!(editor.is_focused(window));
        input.update(cx, |input, cx| {
            assert!(input.marked_text_range(window, cx).is_none())
        });
        window.press("tab", cx);
        assert!(cancel.is_focused(window));
        window.press("enter", cx);
        assert!(window.try_find("mcp-import-card").is_none());
        assert!(trigger.is_focused(window));
        window.press("escape", cx);
        assert!(!boot.state.read(cx).settings_open());
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn mcp_status_fallback_and_import_errors_are_localized() {
    let mut server = rv_core::McpServerSummary {
        id: 1,
        name: "Example".into(),
        transport: rv_core::McpTransport::StreamableHttp,
        url: "https://example.test/mcp".into(),
        enabled: false,
        tool_policy: Default::default(),
        auth_kind: McpAuthKind::None,
        client_id: None,
        allow_insecure_http: false,
        secret_configured: false,
        header_names: vec![],
    };
    assert_eq!(status_of(&[], &server), McpConnectionState::Disabled);
    server.enabled = true;
    assert_eq!(status_of(&[], &server), McpConnectionState::Disconnected);
    for input in [
        "",
        "{",
        "{}",
        "[]",
        r#"{"mcpServers":null}"#,
        r#"{"mcpServers":{"server":{"url":"https://example.test","headers":{"X-Key":123}}}}"#,
        r#"{"mcpServers":{"server":{"url":"https://example.test","toolPolicy":{"tool":123}}}}"#,
        r#"{"mcpServers":{"server":{"url":"https://example.test","authKind":"unexpected"}}}"#,
    ] {
        let english = parse_claude_cursor_mcp_json(input, Locale::EnUs).unwrap_err();
        for locale in SUPPORTED_LOCALES
            .into_iter()
            .filter(|locale| *locale != Locale::EnUs)
        {
            let translated = parse_claude_cursor_mcp_json(input, locale).unwrap_err();
            assert_ne!(translated, english, "{input}: {locale:?}");
        }
    }
}

#[gpui_kit::test]
async fn skill_override_selection_raw_markdown_and_errors(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let name = "album-cleanup";
    open_tab(cx, &boot, SKILLS);
    wait_for_element(cx, &boot, "skill-row-builtin-album-cleanup").await;
    assert_eq!(
        label_of(cx, boot.window, "skills-intro"),
        t(Locale::EnUs, "skills.description")
    );
    type_into(cx, boot.window, "skills-filter-input", "no matching skill");
    assert_eq!(
        label_of(cx, boot.window, "skills-list-empty"),
        t(Locale::EnUs, "skills.preview.noMatches")
    );
    click(cx, &boot, "skills-search-clear");
    with_skills(cx, &boot, |view, _, cx| {
        assert!(view.skills.search.read(cx).value().is_empty());
        view.skills.items.clear();
        cx.notify();
    });
    assert_eq!(
        label_of(cx, boot.window, "skills-list-empty"),
        t(Locale::EnUs, "skills.empty.body")
    );

    click(cx, &boot, "skills-install-toggle");
    click(cx, &boot, "skill-install-submit");
    assert_eq!(
        label_of(cx, boot.window, "skill-install-error"),
        t(Locale::EnUs, "skills.error.invalid-argument")
    );
    click(cx, &boot, "skill-install-cancel");
    with_skills(cx, &boot, |view, _, _| {
        assert!(!view.skills.installing);
        assert!(view.skills.install_error.is_none());
    });

    let temp = tempfile::tempdir().unwrap();
    let raw = "---\nname: album-cleanup\ndescription: User override\n---\n\n# New heading\n\n~~Old~~ **Current**\n";
    std::fs::write(temp.path().join("SKILL.md"), raw).unwrap();
    click(cx, &boot, "skills-install-toggle");
    click(cx, &boot, "skill-install-overwrite");
    click(cx, &boot, "skill-install-submit");
    wait_for_element(cx, &boot, "skill-install-error").await;
    assert!(!label_of(cx, boot.window, "skill-install-error").is_empty());
    type_into(
        cx,
        boot.window,
        "skill-install-path",
        temp.path().to_str().unwrap(),
    );
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("skill-install-error").is_none())
    })
    .unwrap();
    press(cx, &boot, "enter");
    wait_for_element(cx, &boot, "skill-body").await;
    with_skills(cx, &boot, |view, _, cx| {
        assert!(view.skills.install_path.read(cx).value().is_empty());
        assert!(!view.skills.overwrite);
        assert_eq!(
            view.skills.selected,
            Some((SkillSourceKind::User, name.to_owned()))
        );
        assert!(view.skills.show_raw);
    });
    cx.update_window(boot.window, |_, window, cx| {
        for id in [
            "skill-row-user-album-cleanup",
            "skill-row-builtin-album-cleanup",
        ] {
            assert_eq!(window.find(id).selected(), None);
            let action = window.find(format!("{id}-select"));
            assert_eq!(action.role(), Some(Role::Button));
            assert_eq!(action.selected(), None);
            assert_eq!(action.checked(), None);
        }
        assert!(window.try_find("skill-meta-allowed-tools").is_none());
        assert!(window.try_find("skill-meta-resources").is_none());
        let origin = window.find("skill-body").bounds().origin;
        window.drag(
            origin + point(px(9.), px(14.)),
            origin + point(px(85.), px(14.)),
            cx,
        );
        let selection = gpui_kit::base::TextSelection::selected_text(window, cx);
        assert!(
            selection.contains("heading") || selection.contains("# New"),
            "{selection}"
        );
    })
    .unwrap();
    let body = label_of(cx, boot.window, "skill-body");
    assert!(body.contains("# New heading"));
    cx.update_window(boot.window, |_, window, _| {
        let tabs = window
            .within("skill-body-toggle")
            .find_all_by_role(Role::Tab);
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0].label(), Some("Raw"));
        assert_eq!(tabs[0].selected(), Some(true));
        assert_eq!(tabs[1].label(), Some("Rendered"));
        assert_eq!(tabs[1].selected(), Some(false));
    })
    .unwrap();
    click(cx, &boot, "skill-body-rendered");
    cx.update_window(boot.window, |_, window, _| {
        let tabs = window
            .within("skill-body-toggle")
            .find_all_by_role(Role::Tab);
        assert_eq!(tabs[1].selected(), Some(true));
    })
    .unwrap();
    cx.update_window(boot.window, |_, window, cx| {
        assert!(!skills_page(&boot, cx).read(cx).skills.show_raw);
        let rendered = window.find("skill-body");
        assert_ne!(rendered.label(), Some(body.as_str()));
        let bounds = rendered.bounds();
        window.drag(
            bounds.origin + point(px(8.), px(14.)),
            point(bounds.right() - px(9.), bounds.bottom() - px(10.)),
            cx,
        );
        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
        assert_eq!(text.trim(), "New heading\nOld Current");
    })
    .unwrap();
    click(cx, &boot, "skill-body-raw");
    with_skills(cx, &boot, |view, _, _| assert!(view.skills.show_raw));
    click(cx, &boot, "skill-row-builtin-album-cleanup");
    wait_for_element(cx, &boot, "skill-body").await;
    let builtin_body = label_of(cx, boot.window, "skill-body");
    assert!(builtin_body.contains("# Album cleanup"), "{builtin_body}");
    assert_ne!(builtin_body, body);
    with_skills(cx, &boot, |view, _, _| {
        let detail = view.skills.detail.as_ref().unwrap();
        assert_eq!(detail.summary.source, SkillSourceKind::Builtin);
        assert!(!detail.raw_markdown.contains("User override"));
    });
    click(cx, &boot, "skill-row-user-album-cleanup");
    wait_for_element(cx, &boot, "skill-body").await;
    assert_eq!(label_of(cx, boot.window, "skill-body"), body);

    let dir = cx.update(|cx| boot.state.read(cx).app().skills().user_dir().to_owned());
    let saved_dir = dir.with_extension("fixture");
    std::fs::rename(&dir, &saved_dir).unwrap();
    std::fs::write(&dir, "").unwrap();
    with_skills(cx, &boot, |view, window, cx| {
        view.skills.loaded = false;
        focus_skill(view, SkillSourceKind::Builtin, name.into(), window, cx);
        assert!(view.skills.detail.is_none());
    });
    wait_for_element(cx, &boot, "skills-detail-error").await;
    cx.update_window(boot.window, |_, window, _| {
        assert!(window.try_find("skill-remove-btn").is_none());
        assert!(window.try_find("skill-body").is_none());
    })
    .unwrap();
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(&saved_dir, &dir).unwrap();
    click(cx, &boot, "skill-row-user-album-cleanup");
    wait_for_element(cx, &boot, "skill-body").await;

    with_skills(cx, &boot, |view, _, cx| {
        let mut stale = view.skills.items[0].clone();
        stale.name = "stale-fixture".into();
        stale.source = SkillSourceKind::Builtin;
        stale.warnings.push("Fixture warning".into());
        view.skills.items.insert(0, stale);
        cx.notify();
    });
    assert_eq!(
        label_of(cx, boot.window, "skill-warnings-builtin-stale-fixture"),
        "1 · Warning"
    );
    click(cx, &boot, "skill-toggle-builtin-stale-fixture");
    wait_for_element(cx, &boot, "skills-list-error").await;
    assert!(label_of(cx, boot.window, "skills-list-error").contains("stale-fixture"));
    click(cx, &boot, "skill-remove-btn");
    cx.update(|cx| {
        boot.state
            .read(cx)
            .app()
            .skills_remove(&NameParams {
                name: name.to_owned(),
            })
            .unwrap()
    });
    click(cx, &boot, "skill-remove-confirm");
    wait_for_element(cx, &boot, "skills-detail-error").await;
    assert!(!label_of(cx, boot.window, "skills-detail-error").is_empty());
    assert!(!label_of(cx, boot.window, "skills-list-error").is_empty());
}

#[gpui_kit::test]
fn split_workbench_scroll_keeps_the_right_header_fixed(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, PROVIDERS);
    with_providers(cx, &boot, |view, _, cx| {
        view.providers.items = (1..=20)
            .map(|id| rv_core::ProviderSummary {
                id,
                kind: ProviderKind::Openai,
                name: format!("Provider {id}"),
                base_url: String::new(),
                default_model: "gpt-4o-mini".into(),
                visible_models: vec!["gpt-4o-mini".into()],
                options: Default::default(),
                enabled: true,
                is_default: id == 1,
                has_api_key: false,
                created_at: None,
            })
            .collect();
        cx.notify();
    });
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let header = window.find("settings-header").bounds();
        let sidebar = window.find("settings-sidebar").bounds();
        let content = window.find("settings-content-scroll").bounds();
        let first_row = window.find("provider-row-1").bounds();
        assert_eq!(header.origin.x, content.origin.x);
        assert_eq!(sidebar.origin.y, header.origin.y);
        assert_eq!(sidebar.size.width, px(216.));
        assert_eq!(header.size.height, px(44.));
        assert_eq!(header.origin.y + header.size.height, content.origin.y);
        assert_eq!(
            sidebar.origin.y + sidebar.size.height,
            content.origin.y + content.size.height
        );
        window.scroll(
            "providers-list",
            ScrollDelta::Pixels(point(px(0.), px(-180.))),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(window.find("settings-header").bounds(), header);
        assert_eq!(window.find("settings-content-scroll").bounds(), content);
        assert!(window.find("provider-row-1").bounds().origin.y < first_row.origin.y);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn search_jumps_reveal_offscreen_entities_and_narrow_details_have_back(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let skill_source = tempfile::tempdir().unwrap();
    let (provider, mcp) = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        let create = |label: &str| {
            let provider = app
                .providers_create(CreateProviderInput {
                    kind: ProviderKind::Openai,
                    name: format!("Provider {label}"),
                    base_url: None,
                    default_model: "gpt-4o-mini".into(),
                    visible_models: None,
                    options: None,
                    enabled: None,
                    is_default: None,
                    api_key: None,
                })
                .unwrap()
                .id;
            let mcp = app
                .mcp_create(CreateMcpServerInput {
                    name: format!("Server {label}"),
                    url: "https://example.test/mcp".into(),
                    enabled: Some(false),
                    tool_policy: None,
                    auth_kind: None,
                    client_id: None,
                    allow_insecure_http: None,
                    secret: None,
                })
                .unwrap()
                .id;
            let name = format!("settings-{label}");
            std::fs::write(
                skill_source.path().join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {name} fixture\n---\n\nSkill body.\n"),
            )
            .unwrap();
            app.skills_install(&rv_core::InstallSkillParams {
                source_path: skill_source.path().display().to_string(),
                overwrite: None,
            })
            .unwrap();
            (provider, mcp)
        };
        for index in 0..16 {
            create(&format!("filler-{index:02}"));
        }
        create("ziggurat")
    });
    resize_settings(cx, &boot, 1280., 420.);
    open_tab(cx, &boot, SettingsTab::General);
    cx.wait_for(boot.window, UI_WAIT, |_, cx| {
        skills_page(&boot, cx).read(cx).skills.loaded
    })
    .await;
    type_into(cx, boot.window, "settings-search-input", "ziggurat");
    cx.update_window(boot.window, |_, window, _| {
        assert_eq!(
            window
                .within("settings-search-results")
                .find_all_by_role(Role::Button)
                .len(),
            3
        );
    })
    .unwrap();
    press(cx, &boot, "escape");
    for (tab, list, query, hit, row, section) in [
        (
            PROVIDERS,
            "providers-list",
            "provider ziggurat",
            format!("provider-{provider}"),
            format!("provider-row-{provider}"),
            "providers",
        ),
        (
            MCP,
            "mcp-server-list",
            "server ziggurat",
            format!("mcp-{mcp}"),
            format!("mcp-server-row-{mcp}"),
            "mcp",
        ),
        (
            SKILLS,
            "skills-list",
            "settings-ziggurat",
            "skill-user-settings-ziggurat".into(),
            "skill-row-user-settings-ziggurat".into(),
            "skills",
        ),
    ] {
        open_tab(cx, &boot, tab);
        cx.update_window(boot.window, |_, window, _| {
            assert!(!window.find(row.clone()).visible())
        })
        .unwrap();
        if tab == SKILLS {
            click(cx, &boot, "skills-install-toggle");
            cx.update_window(boot.window, |_, window, _| {
                assert!(window.find("skill-install-path").visible());
            })
            .unwrap();
        }
        type_into(cx, boot.window, "settings-search-input", query);
        click(
            cx,
            &boot,
            &format!("settings-search-result-chat-{}-{hit}", tab.as_str()),
        );
        cx.update_window(boot.window, |_, window, _| {
            let active = window.find(row.clone());
            assert!(active.visible(), "{row} is still clipped");
            assert!(
                window
                    .find(list)
                    .bounds()
                    .contains(&active.bounds().center())
            );
            assert_eq!(active.selected(), None);
            let action = window.find(format!("{row}-select"));
            assert_eq!(action.role(), Some(Role::Button));
            assert_eq!(action.selected(), None);
            assert_eq!(action.checked(), None);
        })
        .unwrap();
        cx.update(|cx| match tab {
            PROVIDERS => assert_eq!(
                providers_page(&boot, cx).read(cx).providers.selected,
                Some(provider)
            ),
            MCP => assert_eq!(mcp_page(&boot, cx).read(cx).mcp.selected, Some(mcp)),
            SKILLS => assert_eq!(
                skills_page(&boot, cx)
                    .read(cx)
                    .skills
                    .selected
                    .as_ref()
                    .map(|item| item.1.as_str()),
                Some("settings-ziggurat")
            ),
            _ => unreachable!(),
        });
        // A section search takes the user back to its list, even on the same tab.
        type_into(cx, boot.window, "settings-search-input", section);
        click(
            cx,
            &boot,
            &format!("settings-search-result-chat-{section}-{section}"),
        );
        cx.update_window(boot.window, |_, window, _| {
            assert_eq!(window.find(row.clone()).selected(), None);
            assert!(window.find(list).visible());
        })
        .unwrap();
    }
    resize_settings(cx, &boot, 720., 530.);
    for (tab, list, query, hit, detail) in [
        (
            PROVIDERS,
            "providers-list",
            "provider ziggurat",
            format!("provider-{provider}"),
            format!("provider-detail-{provider}"),
        ),
        (
            MCP,
            "mcp-server-list",
            "server ziggurat",
            format!("mcp-{mcp}"),
            format!("mcp-server-detail-{mcp}"),
        ),
        (
            SKILLS,
            "skills-list",
            "settings-ziggurat",
            "skill-user-settings-ziggurat".into(),
            "skill-preview-panel".into(),
        ),
    ] {
        open_tab(cx, &boot, tab);
        cx.update_window(boot.window, |_, window, _| {
            assert_eq!(window.viewport_size().width, px(720.));
            assert_eq!(
                window.find("settings-dialog").bounds().size.height,
                px((530.0_f32 * 0.86).round())
            );
            assert!(window.find(list).bounds().size.width > px(350.));
            assert!(window.try_find(detail.clone()).is_none());
        })
        .unwrap();
        if tab == SKILLS {
            click(cx, &boot, "skills-install-toggle");
            cx.update_window(boot.window, |_, window, _| {
                assert!(window.find("skill-install-path").visible());
            })
            .unwrap();
        }
        type_into(cx, boot.window, "settings-search-input", query);
        click(
            cx,
            &boot,
            &format!("settings-search-result-chat-{}-{hit}", tab.as_str()),
        );
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.try_find(list).is_none());
            let detail = window.find(detail.clone());
            assert!(detail.visible());
            assert!(detail.bounds().size.width > px(350.));
            assert!(window.try_find("skill-install-path").is_none());
        })
        .unwrap();
        click(cx, &boot, "settings-breadcrumb-root");
        assert_highlight_cleared(cx, &boot);
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.find(list).visible());
            assert!(window.try_find(detail.clone()).is_none());
        })
        .unwrap();
        type_into(cx, boot.window, "settings-search-input", query);
        click(
            cx,
            &boot,
            &format!("settings-search-result-chat-{}-{hit}", tab.as_str()),
        );
        click(cx, &boot, "settings-close");
        open_tab(cx, &boot, tab);
        cx.update_window(boot.window, |_, window, _| {
            assert!(window.find(list).visible());
            assert!(window.try_find(detail.clone()).is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn provider_control_labels_scope_names_and_models_in_every_locale(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let providers = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        ["Alpha provider", "Beta provider"].map(|name| {
            app.providers_create(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: name.into(),
                base_url: None,
                default_model: "primary".into(),
                visible_models: Some(vec![
                    "primary".into(),
                    "model/one".into(),
                    "model:two".into(),
                ]),
                options: None,
                enabled: Some(true),
                is_default: Some(false),
                api_key: None,
            })
            .unwrap()
        })
    });
    open_tab(cx, &boot, PROVIDERS);
    for locale in SUPPORTED_LOCALES {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx))
        });
        assert_eq!(
            label_of(cx, boot.window, "providers-list"),
            t(locale, "providers.list.label")
        );
        click(cx, &boot, "providers-primary-add");
        assert_eq!(
            label_of(cx, boot.window, "provider-add-form"),
            t(locale, "providers.form.addTitle")
        );
        assert_eq!(
            label_of(cx, boot.window, "provider-kind-options"),
            t(locale, "providers.protocol.label")
        );
        click(cx, &boot, "provider-add-cancel");
        for provider in &providers {
            assert_eq!(
                label_of(cx, boot.window, &format!("provider-toggle-{}", provider.id)),
                format!(
                    "{} {}",
                    t(locale, "providers.enabled.toggle"),
                    provider.name
                )
            );
            click(cx, &boot, &format!("provider-row-{}-select", provider.id));
            assert_eq!(
                label_of(cx, boot.window, "provider-edit-btn"),
                format!("{} {}", t(locale, "providers.edit"), provider.name)
            );
            assert_eq!(
                label_of(
                    cx,
                    boot.window,
                    &format!("provider-detail-enabled-{}", provider.id)
                ),
                t(locale, "providers.enabled.toggle")
            );
            for model in ["model/one", "model:two"] {
                let slug = entity_id_suffix(model);
                for (control, key) in [
                    ("star", "providers.models.starDefault"),
                    ("visible", "providers.models.visibleToggle"),
                ] {
                    assert_eq!(
                        label_of(cx, boot.window, &format!("provider-model-{control}-{slug}")),
                        format!("{}: {model}", t(locale, key))
                    );
                }
                assert_eq!(
                    label_of(
                        cx,
                        boot.window,
                        &format!("provider-model-item-{slug}-select")
                    ),
                    model
                );
            }
            click(cx, &boot, "provider-edit-btn");
            assert_eq!(
                label_of(cx, boot.window, "provider-edit-form"),
                t(locale, "providers.edit")
            );
            let models =
                with_providers(cx, &boot, |view, _, _| view.providers.edit_visible.clone());
            for (index, model) in models
                .iter()
                .enumerate()
                .filter(|(_, model)| model.as_str() != "primary")
            {
                assert_eq!(
                    label_of(cx, boot.window, &format!("provider-edit-remove-{index}")),
                    format!("{} {model}", t(locale, "providers.delete"))
                );
            }
            click(cx, &boot, "provider-edit-cancel");
            scroll_to_bottom(cx, &boot, &format!("provider-detail-{}", provider.id));
            click(cx, &boot, "provider-delete-btn");
            assert_eq!(
                label_of(cx, boot.window, "provider-delete-confirm"),
                format!("{} {}", t(locale, "providers.delete"), provider.name)
            );
            click(cx, &boot, "provider-delete-cancel");
            cx.update_window(boot.window, |_, window, _| {
                assert_eq!(
                    window.find("providers-add-btn").bounds().size.height,
                    px(28.)
                );
            })
            .unwrap();
            click(cx, &boot, "settings-breadcrumb-root");
        }
    }
}

#[gpui_kit::test]
fn mcp_control_labels_scope_servers_tools_and_headers_in_every_locale(cx: &mut TestAppContext) {
    let boot = boot(cx);
    let servers = cx.update(|cx| {
        let app = boot.state.read(cx).app();
        ["Alpha server", "Beta server"].map(|name| {
            app.mcp_create(CreateMcpServerInput {
                name: name.into(),
                url: "https://example.test/mcp".into(),
                enabled: Some(true),
                tool_policy: None,
                auth_kind: Some(McpAuthKind::Headers),
                client_id: None,
                allow_insecure_http: Some(false),
                secret: None,
            })
            .unwrap()
        })
    });
    open_tab(cx, &boot, MCP);
    for locale in SUPPORTED_LOCALES {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx))
        });
        assert_eq!(
            label_of(cx, boot.window, "mcp-server-list"),
            t(locale, "mcp.list.label")
        );
        click(cx, &boot, "mcp-primary-add");
        assert_eq!(
            label_of(cx, boot.window, "mcp-add-form"),
            t(locale, "mcp.form.addTitle")
        );
        click(cx, &boot, "mcp-add-cancel");
        for server in &servers {
            assert_eq!(
                label_of(cx, boot.window, &format!("mcp-toggle-{}", server.id)),
                format!("{} {}", t(locale, "mcp.enabled.toggle"), server.name)
            );
            click(cx, &boot, &format!("mcp-server-row-{}-select", server.id));
            assert_eq!(
                label_of(
                    cx,
                    boot.window,
                    &format!("mcp-detail-enabled-{}", server.id)
                ),
                t(locale, "mcp.enabled.toggle")
            );
            assert_eq!(
                label_of(cx, boot.window, "mcp-edit-btn"),
                format!("{} {}", t(locale, "mcp.edit"), server.name)
            );
            with_mcp(cx, &boot, |view, _, cx| {
                view.mcp.tools = ["lookup/one", "lookup:two"]
                    .map(|raw| rv_core::McpToolInfo {
                        server_id: server.id,
                        qualified_name: format!(
                            "mcp_{}__{raw}",
                            rv_ai::normalize_mcp_prefix(&server.name)
                        ),
                        raw_name: raw.into(),
                        description: String::new(),
                        enabled: true,
                        input_schema: serde_json::json!({}),
                    })
                    .to_vec();
                cx.notify();
            });
            for raw in ["lookup/one", "lookup:two"] {
                let qualified = format!("mcp_{}__{raw}", rv_ai::normalize_mcp_prefix(&server.name));
                let slug = entity_id_suffix(&qualified);
                for id in [
                    format!("mcp-tool-{}-{slug}", server.id),
                    format!("mcp-tool-details-{}-{slug}", server.id),
                ] {
                    assert_eq!(label_of(cx, boot.window, &id), qualified);
                }
            }
            click(cx, &boot, "mcp-edit-btn");
            assert_eq!(
                label_of(cx, boot.window, "mcp-edit-form"),
                t(locale, "mcp.form.editTitle")
            );
            with_mcp(cx, &boot, |view, _, cx| {
                view.mcp.headers = vec![
                    ("X-First".into(), "one".into()),
                    ("X-Second".into(), "two".into()),
                ];
                cx.notify();
            });
            for name in ["X-First", "X-Second"] {
                assert_eq!(
                    label_of(cx, boot.window, &format!("mcp-header-remove-{name}")),
                    format!("{} {name}", t(locale, "mcp.form.headers.remove"))
                );
            }
            scroll_into_view(
                cx,
                &boot,
                &format!("mcp-server-detail-{}", server.id),
                "mcp-edit-cancel",
            );
            click(cx, &boot, "mcp-edit-cancel");
            assert_eq!(
                label_of(cx, boot.window, "mcp-delete-btn"),
                format!("{} {}", t(locale, "mcp.delete"), server.name)
            );
            click(cx, &boot, "mcp-delete-btn");
            assert_eq!(
                label_of(cx, boot.window, "mcp-delete-confirm"),
                format!("{} {}", t(locale, "mcp.delete.action"), server.name)
            );
            click(cx, &boot, "mcp-delete-cancel");
            cx.update_window(boot.window, |_, window, _| {
                assert_eq!(window.find("mcp-add-btn").bounds().size.height, px(28.));
            })
            .unwrap();
            click(cx, &boot, "settings-breadcrumb-root");
        }
    }
}

#[gpui_kit::test]
async fn skill_control_labels_scope_list_detail_and_remove_in_every_locale(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    for name in ["aria-alpha", "aria-beta"] {
        let source = tempfile::tempdir().unwrap();
        std::fs::write(
            source.path().join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Label fixture\n---\n\nInstructions.\n"),
        )
        .unwrap();
        cx.update(|cx| {
            boot.state
                .read(cx)
                .app()
                .skills_install(&rv_core::InstallSkillParams {
                    source_path: source.path().display().to_string(),
                    overwrite: Some(false),
                })
                .unwrap()
        });
    }
    open_tab(cx, &boot, SKILLS);
    wait_for_element(cx, &boot, "skill-row-user-aria-alpha").await;
    for locale in SUPPORTED_LOCALES {
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx))
        });
        assert_eq!(
            label_of(cx, boot.window, "skills-list"),
            t(locale, "skills.list.label")
        );
        assert_eq!(
            label_of(cx, boot.window, "skills-filter-options"),
            t(locale, "skills.filter.label")
        );
        click(cx, &boot, "skills-install-toggle");
        assert_eq!(
            label_of(cx, boot.window, "skills-install-form"),
            t(locale, "skills.install.inlineTitle")
        );
        click(cx, &boot, "skill-install-cancel");
        for name in ["aria-alpha", "aria-beta"] {
            let enabled_label = format!("{} {name}", t(locale, "skills.enabled.toggle"));
            assert_eq!(
                label_of(cx, boot.window, &format!("skill-toggle-user-{name}")),
                enabled_label
            );
            click(cx, &boot, &format!("skill-row-user-{name}-select"));
            cx.wait_for(boot.window, UI_WAIT, |_, cx| {
                skills_page(&boot, cx)
                    .read(cx)
                    .skills
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.name == name)
            })
            .await;
            assert_eq!(
                label_of(cx, boot.window, "skill-preview-enabled"),
                enabled_label
            );
            assert_eq!(
                label_of(cx, boot.window, "skill-remove-btn"),
                format!("{} {name}", t(locale, "skills.remove.action"))
            );
            click(cx, &boot, "skill-remove-btn");
            assert_eq!(
                label_of(cx, boot.window, "skill-remove-confirm"),
                format!("{} {name}", t(locale, "skills.remove.confirm"))
            );
            click(cx, &boot, "skill-remove-cancel");
        }
    }
}

#[gpui_kit::test]
fn mcp_header_name_enter_does_not_submit_server_form(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "Header server");
    type_into(cx, boot.window, "mcp-add-url", "https://example.com/mcp");
    click(cx, &boot, "mcp-auth-headers");
    type_into(cx, boot.window, "mcp-header-name", "X-Test");
    press(cx, &boot, "enter");
    cx.update(|cx| assert!(boot.state.read(cx).app().mcp_list().unwrap().is_empty()));
    type_into(cx, boot.window, "mcp-header-value", "test");
    press(cx, &boot, "enter");
    cx.update(|cx| assert!(boot.state.read(cx).app().mcp_list().unwrap().is_empty()));
    assert!(with_mcp(cx, &boot, |view, _, _| view.mcp.adding));
    click(cx, &boot, "mcp-add-save");
    click(cx, &boot, "mcp-edit-btn");
    type_into(cx, boot.window, "mcp-header-name", "X-Edit");
    press(cx, &boot, "enter");
    assert!(with_mcp(cx, &boot, |view, _, _| view.mcp.editing));
    type_into(cx, boot.window, "mcp-header-value", "edit value");
    press(cx, &boot, "enter");
    assert!(with_mcp(cx, &boot, |view, _, _| view.mcp.editing));
}

#[gpui_kit::test]
async fn provider_and_mcp_save_runs_asynchronously_without_blocking_render(
    cx: &mut TestAppContext,
) {
    use rv_secrets::{AesGcmCipher, KeyringError, SecretCipher, SecretDecryptResult};
    use std::sync::{
        Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    struct GatedCipher {
        ui_thread: std::thread::ThreadId,
        cipher: AesGcmCipher,
        gate: Arc<(Mutex<bool>, Condvar)>,
        writes: Arc<AtomicUsize>,
    }
    impl SecretCipher for GatedCipher {
        fn is_available(&self) -> bool {
            true
        }
        fn encrypt(&self, text: &str) -> Result<String, KeyringError> {
            assert_ne!(
                std::thread::current().id(),
                self.ui_thread,
                "keyring work ran on the UI thread"
            );
            self.writes.fetch_add(1, Ordering::SeqCst);
            let (lock, ready) = &*self.gate;
            let (_guard, timeout) = ready
                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |released| {
                    !*released
                })
                .unwrap();
            assert!(!timeout.timed_out(), "test did not release keyring worker");
            self.cipher.encrypt(text)
        }
        fn decrypt(&self, text: &str) -> Result<SecretDecryptResult, KeyringError> {
            self.cipher.decrypt(text)
        }
    }
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let writes = Arc::new(AtomicUsize::new(0));
    let cipher = Arc::new(GatedCipher {
        ui_thread: std::thread::current().id(),
        cipher: AesGcmCipher::from_bytes([9; 32]),
        gate: gate.clone(),
        writes: writes.clone(),
    });
    let boot = boot_with_config(cx, |config| config.secret_cipher = Some(cipher));
    open_tab(cx, &boot, PROVIDERS);
    click(cx, &boot, "providers-primary-add");
    type_into(cx, boot.window, "provider-add-name", "Async provider");
    type_into(cx, boot.window, "provider-add-model", "model");
    type_into(
        cx,
        boot.window,
        "provider-add-url",
        "https://example.com/v1",
    );
    type_into(cx, boot.window, "provider-add-key", "fixture-provider-key");
    cx.update_window(boot.window, |_, window, cx| {
        window.click("provider-add-save", cx);
        assert!(
            providers_page(&boot, cx).read(cx).providers.adding,
            "save must return before completion"
        );
        window.render_frame(cx);
        assert!(providers_page(&boot, cx).read(cx).providers.saving);
        window.click("provider-add-save", cx);
    })
    .unwrap();
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    cx.wait_for(boot.window, Duration::from_secs(5), |_, cx| {
        !providers_page(&boot, cx).read(cx).providers.adding
    })
    .await;
    *gate.0.lock().unwrap() = false;
    open_tab(cx, &boot, MCP);
    click(cx, &boot, "mcp-primary-add");
    type_into(cx, boot.window, "mcp-add-name", "Async MCP");
    type_into(cx, boot.window, "mcp-add-url", "https://example.com/mcp");
    click(cx, &boot, "mcp-auth-token");
    type_into(cx, boot.window, "mcp-add-token", "fixture-mcp-token");
    cx.update_window(boot.window, |_, window, cx| {
        window.click("mcp-add-save", cx);
        assert!(
            mcp_page(&boot, cx).read(cx).mcp.adding,
            "save must return before completion"
        );
        window.render_frame(cx);
        assert!(mcp_page(&boot, cx).read(cx).mcp.saving);
        window.click("mcp-add-save", cx);
    })
    .unwrap();
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    cx.wait_for(boot.window, Duration::from_secs(5), |_, cx| {
        !mcp_page(&boot, cx).read(cx).mcp.adding
    })
    .await;
    assert_eq!(writes.load(Ordering::SeqCst), 2);
    cx.update(|cx| {
        assert_eq!(boot.state.read(cx).app().providers_list().unwrap().len(), 1);
        assert_eq!(boot.state.read(cx).app().mcp_list().unwrap().len(), 1);
    });
}

#[gpui_kit::test]
fn settings_list_intro_aligns_add_button_with_rtl_reading_edge(cx: &mut TestAppContext) {
    let boot = boot(cx);
    for locale in [Locale::EnUs, Locale::Ar] {
        let rtl = locale == Locale::Ar;
        cx.update(|cx| {
            boot.state
                .update(cx, |state, cx| state.set_locale(locale, cx));
        });
        for (tab, section) in [(PROVIDERS, "providers"), (MCP, "mcp")] {
            open_tab(cx, &boot, tab);
            cx.update_window(boot.window, |_, window, _| {
                let desc = window.find(format!("{section}-description")).bounds();
                let add = window.find(format!("{section}-primary-add")).bounds();
                if rtl {
                    assert!(
                        add.right() >= desc.right() - px(4.) && add.center().x > desc.center().x,
                        "in RTL ({section}), add button {add:?} must align to right reading edge of description {desc:?}"
                    );
                } else {
                    assert!(
                        add.left() <= desc.left() + px(4.) && add.center().x < desc.center().x,
                        "in LTR ({section}), add button {add:?} must align to left reading edge of description {desc:?}"
                    );
                }
            })
            .unwrap();
        }
    }
    open_tab(cx, &boot, PROVIDERS);
    cx.update_window(boot.window, |_, window, cx| {
        window.render_frame(cx);
        let list = window.find("providers-list").bounds();
        let content = window.find("settings-content-scroll").bounds();
        assert_eq!(list.size.width, content.size.width);
        assert!(window.try_find("providers-detail-empty").is_none());
    })
    .unwrap();
}

fn painted_form_error(cx: &mut TestAppContext, boot: &Boot, id: &str) -> String {
    cx.update_window(boot.window, |_, window, _| {
        painted_text(window, id).join("")
    })
    .expect("read the painted form error")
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
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = [0_u8; 8192];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            if request.send(()).is_err() || proceed.recv_timeout(Duration::from_secs(15)).is_err() {
                break;
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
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
        let mut lists = 0;
        while let Ok((mut stream, _)) = listener.accept() {
            if stopped.try_recv().is_ok() {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let mut buf = Vec::new();
            let mut tmp = [0_u8; 8192];
            let header_end = loop {
                match std::io::Read::read(&mut stream, &mut tmp) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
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
                        .and_then(|value| value.trim().parse::<usize>().ok())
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
            let method = value
                .get("method")
                .and_then(|item| item.as_str())
                .unwrap_or("");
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
                    arrived
                        .send(())
                        .expect("test is waiting for MCP initialize");
                    proceed
                        .recv_timeout(Duration::from_secs(5))
                        .expect("test releases MCP initialize");
                }
                let version = value
                    .pointer("/params/protocolVersion")
                    .and_then(|item| item.as_str())
                    .unwrap_or("2025-03-26");
                serde_json::json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "loop", "version": "1"}
                })
            } else if method == "tools/list" {
                lists += 1;
                let mut tools = vec![serde_json::json!({
                    "name": "lookup",
                    "description": "find a track",
                    "inputSchema": {"type": "object", "properties": {}}
                })];
                if lists > 1 {
                    tools.push(serde_json::json!({
                        "name": "fresh_tool",
                        "description": "added on refresh",
                        "inputSchema": {"type": "object"}
                    }));
                }
                serde_json::json!({"tools": tools})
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

#[gpui_kit::test]
fn leaving_skills_page_resets_filter_and_query(cx: &mut TestAppContext) {
    let boot = boot(cx);
    open_tab(cx, &boot, SKILLS);
    click(cx, &boot, "skills-filter-builtin");
    type_into(cx, boot.window, "skills-filter-input", "temporary query");
    open_tab(cx, &boot, SettingsTab::About);
    with_skills(cx, &boot, |view, _, cx| {
        assert!(view.skills.search.read(cx).value().is_empty());
        assert_eq!(view.skills.filter, SkillFilter::All);
    });
}

#[gpui_kit::test]
async fn mcp_tool_toggle_surfaces_not_found_when_server_removed_concurrently(
    cx: &mut TestAppContext,
) {
    let boot = boot(cx);
    let server = serve_mcp_lookup(None);
    let (app, tokio) = cx.read(|cx| {
        let state = boot.state.read(cx);
        (state.app().clone(), state.tokio_handle().clone())
    });
    let created = app
        .mcp_create(CreateMcpServerInput {
            name: "AsyncToggle".into(),
            url: format!("http://127.0.0.1:{}/mcp", server.port),
            enabled: Some(true),
            tool_policy: None,
            auth_kind: Some(McpAuthKind::None),
            client_id: None,
            allow_insecure_http: Some(true),
            secret: None,
        })
        .expect("create mcp server");
    tokio
        .block_on(app.mcp_connect(&IdParams { id: created.id }))
        .expect("connect mcp server");

    open_tab(cx, &boot, MCP);
    click(cx, &boot, &format!("mcp-server-row-{}", created.id));
    let switch_id = format!("mcp-tool-{}-mcp_asynctoggle__lookup", created.id);
    cx.wait_for(boot.window, UI_WAIT, |window, _| {
        window
            .try_find(switch_id.clone())
            .is_some_and(|switch| switch.disabled() != Some(true))
    })
    .await;

    // Delete the server behind the UI's back so the async `set_tool_enabled` hits NotFound.
    tokio
        .block_on(app.mcp_delete(&IdParams { id: created.id }))
        .expect("delete mcp server");

    let catalog_bumps = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let _sub = cx.update(|cx| {
        let events = rv_ui::test_support::plugin_host(boot.state.read(cx), None)
            .services()
            .events(cx);
        let bumps = std::rc::Rc::clone(&catalog_bumps);
        cx.subscribe(&events, move |_, event, _| {
            if matches!(event, rv_plugin_api::HostEvent::AiCatalogChanged) {
                bumps.set(bumps.get() + 1);
            }
        })
    });

    click(cx, &boot, &switch_id);
    with_mcp(cx, &boot, |view, _, _| {
        assert!(!view.mcp.saving, "saving flag must clear after NotFound");
        assert_eq!(
            view.mcp.card_error.as_deref(),
            Some(rv_i18n::t(Locale::EnUs, "mcp.error.not-found"))
        );
    });
    assert_eq!(
        catalog_bumps.get(),
        0,
        "NotFound error must not bump the AI catalog"
    );
}
