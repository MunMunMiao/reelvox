//! The chat plugin's provider, skill, and MCP settings pages.

mod mcp;
mod mcp_helpers;
mod provider_helpers;
mod providers;
mod skills;

use std::cell::Cell;
use std::future::Future;

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt};
use gpui_kit::component::input::{Enter, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext, Context, Entity, EntityInputHandler, FocusHandle,
    Focusable, IntoElement, ScrollHandle, SharedString, WeakEntity, Window, div, px,
};
use rv_core::{RpcErrorCode, RpcErrorPayload, SkillSourceKind};
use rv_plugin_api::settings::SettingsPage;
use rv_plugin_api::tasks::{spawn_blocking_with_app, spawn_task_with_app};
use rv_plugin_api::{PluginHost, SettingsSearchContribution};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone};
use rv_ui_kit::components::{FieldLabel, MonoInput, MonoInputSize};
use rv_ui_kit::theme::MonoTheme;

use mcp::page::McpPage;
use providers::page::ProvidersPage;
use skills::page::SkillsPage;
use tokio::task::JoinError;

#[cfg(feature = "test-support")]
pub(crate) mod test_support {
    pub use super::mcp::{McpPane, page::McpPage, reload, status_of};
    pub use super::mcp_helpers::{
        client_id_placeholder, client_secret_placeholder, import_action, import_placeholder,
        import_title, parse_claude_cursor_mcp_json, validate_mcp_url_input,
    };
    pub use super::provider_helpers::{
        ApiDialect, PROVIDER_PRESETS, ProviderPreset, ReasoningPreview, base_url_placeholder,
        base_url_problem, reasoning_preview, validate_base_url_input,
    };
    pub use super::providers::{ProviderPane, page::ProvidersPage};
    pub use super::skills::{SkillFilter, SkillsPane, focus_skill, page::SkillsPage};
    pub use rv_ai::UrlProblem;
}

pub(crate) fn page(
    id: &str,
    host: PluginHost,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyView> {
    fn wrap<V: rv_plugin_api::settings::SettingsPageView>(
        view: Entity<V>,
        focus: FocusHandle,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| SettingsPage::new(view, focus, cx)).into()
    }
    let focus = cx.focus_handle();
    Some(match id {
        "providers" => {
            let v = cx.new(|cx| ProvidersPage::new(host, focus.clone(), window, cx));
            wrap(v, focus, cx)
        }
        "skills" => {
            let v = cx.new(|cx| SkillsPage::new(host, focus.clone(), window, cx));
            wrap(v, focus, cx)
        }
        "mcp" => {
            let v = cx.new(|cx| McpPage::new(host, focus.clone(), window, cx));
            wrap(v, focus, cx)
        }
        _ => return None,
    })
}

macro_rules! debug_non_exhaustive {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl std::fmt::Debug for $ty {
                fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.debug_struct(stringify!($ty)).finish_non_exhaustive()
                }
            }
        )+
    };
}
use debug_non_exhaustive;

fn input_field<V: 'static>(
    placeholder: impl Into<SharedString>,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .masked(masked)
    })
}

fn input_text(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

fn set_input_text(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| input.set_value(value, window, cx));
}

fn clear_masked_input(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| {
        input.set_value("", window, cx);
        input.set_masked(true, window, cx);
    });
}

fn sync_input_placeholders<'a>(
    pairs: impl IntoIterator<Item = (&'a Entity<InputState>, &'a str)>,
    window: &mut Window,
    cx: &mut App,
) {
    for (input, prompt) in pairs {
        input.update(cx, |state, cx| state.set_placeholder(prompt, window, cx));
    }
}

fn err_banner(id: &'static str, message: impl Into<SharedString>, theme: &MonoTheme) -> AnyElement {
    AlertBanner::new(id, AlertTone::Err, message, "", *theme)
        .compact()
        .into_any_element()
}

fn form_field(
    id: &'static str,
    label: String,
    input: &Entity<InputState>,
    masked: bool,
    hint: Option<String>,
    theme: &MonoTheme,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .gap_1()
        .child(FieldLabel::new(label.clone(), *theme).id(format!("{id}-label")))
        .child(
            MonoInput::new(input, *theme)
                .size(MonoInputSize::Lg)
                .id(id)
                .aria_label(label)
                .when(masked, MonoInput::mask_toggle),
        )
        .children(hint.map(|hint| FieldLabel::new(hint, *theme).id(format!("{id}-hint"))))
}

fn master_detail_workbench(
    id: &'static str,
    narrow: bool,
    detail: bool,
    list: impl FnOnce(bool) -> AnyElement,
    pane: impl FnOnce() -> AnyElement,
    cx: &App,
) -> AnyElement {
    div()
        .id(id)
        .flex_row_dir(cx)
        .flex_1()
        .min_h(px(0.))
        .when(!narrow || !detail, |body| {
            body.child(list(narrow || !detail))
        })
        .when(detail, |body| body.child(pane()))
        .test_support()
        .into_any_element()
}

pub(crate) fn search_entries(
    host: &PluginHost,
    views: &[(&'static str, AnyView)],
    cx: &App,
) -> Vec<SettingsSearchContribution> {
    let mut entries = [
        (
            "providers",
            "providers.section",
            "providers.description",
            &["ai", "model", "api", "keychain"][..],
        ),
        (
            "skills",
            "skills.section",
            "skills.description",
            &["extensions", "tools", "skill"][..],
        ),
        (
            "mcp",
            "mcp.section",
            "mcp.description",
            &["server", "extensions", "oauth"][..],
        ),
    ]
    .into_iter()
    .map(
        |(page_id, title, description, keywords)| SettingsSearchContribution {
            page_id,
            item_id: page_id.to_owned(),
            title: host.t(title, cx),
            subtitle: Some(host.t(description, cx)),
            keywords: keywords.iter().map(|word| (*word).to_owned()).collect(),
        },
    )
    .collect::<Vec<_>>();
    let page = |id| {
        views
            .iter()
            .find_map(|(page, view)| (*page == id).then_some(view))
    };
    if let Some(view) =
        page("providers").and_then(|view| view.clone().downcast::<ProvidersPage>().ok())
    {
        entries.extend(view.read(cx).providers.items.iter().map(|provider| {
            SettingsSearchContribution {
                page_id: "providers",
                item_id: format!("provider-{}", provider.id),
                title: provider.name.clone(),
                subtitle: Some(format!(
                    "{} {} {}",
                    provider_helpers::kind_label(provider.kind, host.services().locale(cx)),
                    provider.default_model,
                    provider_helpers::effective_endpoint(provider).unwrap_or(""),
                )),
                keywords: vec!["provider".to_owned(), provider.kind.as_str().to_owned()],
            }
        }));
    }
    if let Some(view) = page("skills").and_then(|view| view.clone().downcast::<SkillsPage>().ok()) {
        entries.extend(view.read(cx).skills.items.iter().map(|skill| {
            let source = skills::source_slug(skill.source);
            SettingsSearchContribution {
                page_id: "skills",
                item_id: format!("skill-{source}-{}", skill.name),
                title: skill.name.clone(),
                subtitle: Some(skill.description.clone()),
                keywords: vec!["skill".to_owned(), source.to_owned()],
            }
        }));
    }
    if let Some(view) = page("mcp").and_then(|view| view.clone().downcast::<McpPage>().ok()) {
        entries.extend(
            view.read(cx)
                .mcp
                .servers
                .iter()
                .map(|server| SettingsSearchContribution {
                    page_id: "mcp",
                    item_id: format!("mcp-{}", server.id),
                    title: server.name.clone(),
                    subtitle: Some(server.url.clone()),
                    keywords: vec!["mcp".to_owned(), "server".to_owned()],
                }),
        );
    }
    entries
}

struct Navigation {
    focus: FocusHandle,
    scroll: ScrollHandle,
    pending_reveal: Cell<bool>,
    narrow: bool,
}

impl Navigation {
    fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            scroll: ScrollHandle::new(),
            pending_reveal: Cell::new(false),
            narrow: false,
        }
    }

    fn reset(&self) {
        self.clear_reveal();
        self.scroll.set_offset(gpui_kit::Point::default());
    }

    fn clear_reveal(&self) {
        self.pending_reveal.set(false);
    }

    fn reveal_row(&self, selected: bool, index: usize) {
        if selected && self.pending_reveal.replace(false) {
            self.scroll.scroll_to_item(index);
        }
    }
}

fn focused_input<'a>(
    inputs: impl IntoIterator<Item = &'a Entity<InputState>>,
    window: &Window,
    cx: &App,
) -> Option<Entity<InputState>> {
    inputs
        .into_iter()
        .find(|input| input.read(cx).focus_handle(cx).is_focused(window))
        .cloned()
}

fn submit_on_enter(
    action: &Enter,
    input: Option<Entity<InputState>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    !action.shift
        && !action.secondary
        && input.is_some_and(|input| {
            input.update(cx, |input, cx| {
                input.marked_text_range(window, cx).is_none()
            })
        })
}

fn focus_skill_item(item: &str) -> Option<(SkillSourceKind, &str)> {
    if let Some(name) = item.strip_prefix("skill-builtin-") {
        Some((SkillSourceKind::Builtin, name))
    } else {
        item.strip_prefix("skill-user-")
            .map(|name| (SkillSourceKind::User, name))
    }
}

fn blocking_rpc<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    writes_catalog: bool,
    work: impl FnOnce() -> Result<T, RpcErrorPayload> + Send + 'static,
    then: impl FnOnce(&mut V, Result<T, RpcErrorPayload>, &mut Context<V>) + 'static,
) {
    spawn_blocking_with_app(host, cx, work, rpc_completion(host, writes_catalog, then));
}

fn catalog_task<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    cx: &mut Context<V>,
    future: impl Future<Output = Result<T, RpcErrorPayload>> + Send + 'static,
    then: impl FnOnce(&mut V, Result<T, RpcErrorPayload>, &mut Context<V>) + 'static,
) {
    spawn_task_with_app(host, cx, future, rpc_completion(host, true, then));
}

fn rpc_completion<V: 'static, T: 'static>(
    host: &PluginHost,
    writes_catalog: bool,
    then: impl FnOnce(&mut V, Result<T, RpcErrorPayload>, &mut Context<V>) + 'static,
) -> impl FnOnce(WeakEntity<V>, Result<Result<T, RpcErrorPayload>, JoinError>, &mut App) + 'static {
    let host = host.clone();
    move |view, result, cx| {
        let result = result.unwrap_or_else(|error| {
            Err(RpcErrorPayload::new(
                RpcErrorCode::Internal,
                error.to_string(),
                None,
            ))
        });
        let changed = writes_catalog && result.is_ok();
        if view.update(cx, |view, cx| then(view, result, cx)).is_err() && changed {
            // A write can commit after the settings session has discarded the originating view.
            host.services().bump_ai_catalog(cx);
        }
    }
}

fn blocking_rpc_in<V: 'static, T: Send + 'static>(
    host: &PluginHost,
    window: &Window,
    cx: &mut Context<V>,
    work: impl FnOnce() -> Result<T, RpcErrorPayload> + Send + 'static,
    then: impl FnOnce(&mut V, Result<T, RpcErrorPayload>, &mut Window, &mut Context<V>) + 'static,
) {
    let window = window.window_handle();
    let completion_host = host.clone();
    blocking_rpc(host, cx, true, work, move |_, result, cx| {
        let view = cx.weak_entity();
        cx.defer(move |cx| {
            let changed = result.is_ok();
            let delivered = window.update(cx, |_, window, cx| {
                view.update(cx, |view, cx| then(view, result, window, cx))
                    .is_ok()
            });
            if changed && !delivered.unwrap_or(false) {
                completion_host.services().bump_ai_catalog(cx);
            }
        });
    });
}
