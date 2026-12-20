//! The chat plugin's 4-level provider, skill, and MCP settings pages.

mod mcp;
mod mcp_helpers;
mod provider_helpers;
mod providers;
mod skills;

use std::cell::Cell;
use std::future::Future;

use gpui_kit::base::input::{Enter, InputEvent, InputState};
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext, Context, Entity, EntityInputHandler, FocusHandle,
    Focusable, IntoElement, Role, ScrollHandle, SharedString, Subscription, WeakEntity, Window,
    div, px,
};
use rv_components::badges::{AlertBanner, AlertTone};
use rv_components::{ControlSize, FormField, MonoInput};
use rv_core::{RpcErrorCode, RpcErrorPayload, SkillSourceKind};
use rv_plugin_api::settings::SettingsPage;
use rv_plugin_api::tasks::{spawn_blocking_with_app, spawn_task_with_app};
use rv_plugin_api::{PluginHost, SettingsSearchContribution};
use rv_ui_kit::theme::{MonoTheme, metrics};

use mcp::page::McpPage;
use providers::page::ProvidersPage;
use skills::page::SkillsPage;
use tokio::task::JoinError;

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unused_imports,
        unreachable_pub,
        reason = "Re-exported under test-support for external settings integration tests"
    )
)]
pub(crate) mod test_support {
    pub use super::mcp::{McpDetailTab, McpPane, page::McpPage, reload, status_of};
    pub use super::mcp_helpers::{
        AUTH_OPTIONS, McpProxyMode, client_id_placeholder, client_secret_placeholder,
        validate_mcp_url_input,
    };
    pub use super::provider_helpers::{
        ReasoningPreview, base_url_placeholder, base_url_problem, models_url_placeholder,
        reasoning_preview, validate_base_url_input,
    };
    pub use super::providers::{ProviderDetailTab, ProviderPane, page::ProvidersPage};
    pub use super::skills::{
        RemoteSkillTab, SkillFilter, SkillsPane, UserSkillTab, focus_skill, page::SkillsPage,
    };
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

use rv_core::impl_debug_non_exhaustive as debug_non_exhaustive;

type ExitDetailCallback = Box<dyn Fn(&mut Window, &mut App)>;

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

fn clear_inputs<'a>(
    inputs: impl IntoIterator<Item = &'a Entity<InputState>>,
    window: &mut Window,
    cx: &mut App,
) {
    for input in inputs {
        set_input_text(input, "", window, cx);
    }
}

fn clear_masked_inputs<'a>(
    inputs: impl IntoIterator<Item = &'a Entity<InputState>>,
    window: &mut Window,
    cx: &mut App,
) {
    for input in inputs {
        clear_masked_input(input, window, cx);
    }
}

fn subscribe_input_changes<'a, V: 'static>(
    inputs: impl IntoIterator<Item = &'a Entity<InputState>>,
    on_change: impl Fn(&mut V) + Copy + 'static,
    cx: &mut Context<V>,
) -> Vec<Subscription> {
    inputs
        .into_iter()
        .map(|input| {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    on_change(this);
                    cx.notify();
                }
            })
        })
        .collect()
}

fn cancel_confirm<V: 'static>(
    armed: &mut bool,
    focus: &FocusHandle,
    window: &mut Window,
    cx: &mut Context<V>,
) -> bool {
    let was_armed = std::mem::take(armed);
    if was_armed {
        focus.focus(window, cx);
        cx.notify();
    }
    was_armed
}

fn info_line(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &MonoTheme,
    cx: &App,
) -> impl IntoElement {
    div()
        .flex_row_dir(cx)
        .flex_wrap()
        .gap(metrics::SPACE_8)
        .text_size(metrics::FONT_SIZE_SM)
        .child(div().text_color(theme.fg_2).child(label.into()))
        .child(div().text_color(theme.fg).child(value.into()))
}

fn full_width_list_shell(
    id: &'static str,
    aria_label: String,
    scroll: &ScrollHandle,
    rows: Vec<AnyElement>,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(aria_label)
        .flex_1()
        .w_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .children(rows)
        .into_any_element()
}

fn labeled_input(
    id: &'static str,
    label: String,
    input: &Entity<InputState>,
    masked: bool,
    error: Option<(&'static str, &Option<String>)>,
    theme: &MonoTheme,
) -> impl IntoElement {
    labeled_input_required(id, label, input, masked, false, error, theme)
}

fn labeled_input_required(
    id: &'static str,
    label: String,
    input: &Entity<InputState>,
    masked: bool,
    required: bool,
    error: Option<(&'static str, &Option<String>)>,
    theme: &MonoTheme,
) -> impl IntoElement {
    let err_msg = error.and_then(|(_, msg)| msg.clone());
    let has_err = err_msg.is_some();
    let mut field = FormField::new(label.clone(), *theme)
        .id(format!("{id}-field"))
        .required(required)
        .control(
            MonoInput::new(input, *theme)
                .size(ControlSize::Default)
                .id(id)
                .error(has_err)
                .aria_label(label)
                .when(masked, MonoInput::mask_toggle),
        );
    if let Some(err) = err_msg {
        field = field.error(err);
    }
    field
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
    theme: &MonoTheme,
) -> impl IntoElement {
    FormField::new(label.clone(), *theme)
        .id(format!("{id}-field"))
        .control(
            MonoInput::new(input, *theme)
                .size(ControlSize::Default)
                .id(id)
                .aria_label(label)
                .when(masked, MonoInput::mask_toggle),
        )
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
        let locale = host.services().locale(cx);
        entries.extend(view.read(cx).providers.items.iter().map(|provider| {
            SettingsSearchContribution {
                page_id: "providers",
                item_id: format!("provider-{}", provider.id),
                title: provider.name.clone(),
                subtitle: Some(format!(
                    "{} · {}",
                    provider_helpers::kind_label(provider.kind, locale),
                    provider_helpers::effective_endpoint(provider),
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
                title: skill
                    .display_name
                    .clone()
                    .unwrap_or_else(|| skill.name.clone()),
                subtitle: Some(skill.description.clone()),
                keywords: vec!["skill".to_owned(), source.to_owned(), skill.name.clone()],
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
    } else if let Some(name) = item.strip_prefix("skill-remote-") {
        Some((SkillSourceKind::Remote, name))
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
