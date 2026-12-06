//! Providers workbench: list, presets, add form, and detail pane.

use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::theme::metrics;
use std::collections::{BTreeMap, HashMap};

use gpui_kit::FontWeight;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable;
use gpui_kit::component::button::ButtonRounded;
use gpui_kit::component::input::{Enter, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, Focusable, IntoElement, Role, ScrollHandle, SharedString,
    Window, div, px,
};
use rv_core::{
    CreateProviderInput, IdParams, Locale, ProviderKind, ProviderSummary, ReasoningEffort,
    RpcErrorCode, RpcErrorPayload, SetApiKeyParams, UpdateProviderInput,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::badges::{
    AlertBanner, AlertTone, BadgeVariant, MonoTagChip, StatusBadge,
};
use rv_ui_kit::components::empty_state::EmptyDensity;
use rv_ui_kit::components::{FieldLabel, MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::theme::MonoTheme;
use serde_json::{Value, json};

/// Width of the provider list pane.
const LIST_PANE_W: gpui_kit::Pixels = px(264.);

pub(super) mod page;
use page::ProvidersPage;
mod detail;
mod ops;
mod reasoning;
use detail::provider_detail;
pub(super) use ops::reload;
use ops::*;

use super::provider_helpers::{
    self, ApiDialect, PROVIDER_PRESETS, ProviderPreset, base_url_placeholder, effective_endpoint,
    format_provider_error, key_badge_key, kind_label, model_count_label, model_suggestions,
    pick_api_dialect, reasoning_preview, supports_api_dialect, validate_base_url_input,
};
use rv_plugin_api::settings::{
    EntityRow, entity_id_suffix, retry_banner, segmented_tabs_control, settings_empty_state,
    settings_entity_row, settings_loading_row,
};

/// Provider master-detail state. API key inputs are always created empty.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub struct ProviderPane {
    pub items: Vec<ProviderSummary>,
    pub loading: bool,
    pub saving: bool,
    list_generation: u64,
    pub adding: bool,
    pub selected: Option<i64>,
    pub editing: bool,
    pub delete_armed: bool,
    pub(super) delete_focus: FocusHandle,
    pub(super) clear_key_focus: FocusHandle,
    detail_scroll: ScrollHandle,
    pub(super) clear_key_armed: bool,
    pub kind: ProviderKind,
    pub dialect: ApiDialect,
    pub allow_insecure: bool,
    pub make_default: bool,
    pub error: Option<String>,
    pub add_errors: [Option<String>; 3],
    pub list_error: Option<String>,
    pub test_message: Option<Result<String, String>>,
    probes: HashMap<i64, (u64, ProviderProbe)>,
    generation: u64,
    pub discovered: Vec<String>,
    pub fetched_empty: bool,
    pub edit_visible: Vec<String>,
    pub add_name: Entity<InputState>,
    pub add_url: Entity<InputState>,
    pub add_model: Entity<InputState>,
    pub add_key: Entity<InputState>,
    pub edit_name: Entity<InputState>,
    pub edit_url: Entity<InputState>,
    pub edit_model: Entity<InputState>,
    pub custom_model: Entity<InputState>,
    pub key: Entity<InputState>,
    pub model_filter: Entity<InputState>,
    placeholders_for: (Locale, ProviderKind),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProviderProbe {
    TestConnection,
    FetchModels,
}

impl std::fmt::Debug for ProviderPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderPane")
            .finish_non_exhaustive()
    }
}

impl ProviderPane {
    pub(super) fn new(
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<ProvidersPage>,
    ) -> Self {
        let field = |placeholder, masked, window: &mut Window, cx: &mut Context<ProvidersPage>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
            })
        };
        let kind = ProviderKind::Openai;
        let text = |key| t(locale, key);
        Self {
            items: Vec::new(),
            loading: false,
            saving: false,
            list_generation: 0,
            adding: false,
            selected: None,
            editing: false,
            delete_armed: false,
            delete_focus: cx.focus_handle(),
            clear_key_focus: cx.focus_handle(),
            detail_scroll: ScrollHandle::new(),
            clear_key_armed: false,
            kind,
            dialect: ApiDialect::ChatCompletions,
            allow_insecure: false,
            make_default: false,
            error: None,
            add_errors: Default::default(),
            list_error: None,
            test_message: None,
            probes: HashMap::new(),
            generation: 0,
            discovered: Vec::new(),
            fetched_empty: false,
            edit_visible: Vec::new(),
            add_name: field(text("providers.form.name.placeholder"), false, window, cx),
            add_url: field(base_url_placeholder(kind, locale), false, window, cx),
            add_model: field(text("providers.form.model.placeholder"), false, window, cx),
            add_key: field(text("providers.form.key.placeholderAdd"), true, window, cx),
            edit_name: field(text("providers.form.name.placeholder"), false, window, cx),
            edit_url: field(base_url_placeholder(kind, locale), false, window, cx),
            edit_model: field(text("providers.form.model.placeholder"), false, window, cx),
            custom_model: field(text("providers.models.addPlaceholder"), false, window, cx),
            key: field(text("providers.form.key.placeholderEdit"), true, window, cx),
            model_filter: field(text("providers.models.sectionTitle"), false, window, cx),
            placeholders_for: (locale, kind),
        }
    }

    fn busy(&self) -> bool {
        self.loading
            || self.saving
            || self
                .selected
                .is_some_and(|id| self.probes.contains_key(&id))
    }

    fn probe_for(&self, id: i64) -> Option<ProviderProbe> {
        self.probes.get(&id).map(|&(_, kind)| kind)
    }

    fn finish_probe(&mut self, id: i64, generation: u64) -> bool {
        if self
            .probes
            .get(&id)
            .is_some_and(|&(request, _)| request == generation)
        {
            self.probes.remove(&id);
            return self.matches(id, generation);
        }
        false
    }

    pub(super) fn reset_view(&mut self) {
        self.generation += 1;
        self.delete_armed = false;
        self.clear_key_armed = false;
        self.error = None;
        self.add_errors = Default::default();
        self.test_message = None;
        self.discovered.clear();
        self.fetched_empty = false;
    }

    fn matches(&self, id: i64, generation: u64) -> bool {
        self.selected == Some(id) && self.generation == generation
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        if self.placeholders_for == (locale, self.kind) {
            return;
        }
        self.placeholders_for = (locale, self.kind);
        let endpoint = base_url_placeholder(self.kind, locale);
        let text = |key| t(locale, key);
        for (input, prompt) in [
            (&self.add_name, text("providers.form.name.placeholder")),
            (&self.add_url, endpoint),
            (&self.add_model, text("providers.form.model.placeholder")),
            (&self.add_key, text("providers.form.key.placeholderAdd")),
            (&self.edit_name, text("providers.form.name.placeholder")),
            (&self.edit_url, endpoint),
            (&self.edit_model, text("providers.form.model.placeholder")),
            (&self.custom_model, text("providers.models.addPlaceholder")),
            (&self.key, text("providers.form.key.placeholderEdit")),
            (&self.model_filter, text("providers.models.sectionTitle")),
        ] {
            input.update(cx, |state, cx| state.set_placeholder(prompt, window, cx));
        }
    }
}

fn text_of(input: &Entity<InputState>, cx: &App) -> String {
    input.read(cx).value().to_string()
}

fn set_text(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| input.set_value(value, window, cx));
}

fn provider_error(view: &ProvidersPage, error: &RpcErrorPayload, cx: &App) -> String {
    format_provider_error(error, |key| view.host.t(key, cx))
}

fn stored_dialect(provider: &ProviderSummary) -> ApiDialect {
    for key in ["api", "apiStyle", "wireApi"] {
        if let Some(raw) = provider.options.get(key).and_then(Value::as_str) {
            return pick_api_dialect(Some(raw));
        }
    }
    ApiDialect::ChatCompletions
}

fn allow_flag(provider: &ProviderSummary) -> bool {
    provider
        .options
        .get("allowInsecureHttp")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn with_options(
    base: &BTreeMap<String, Value>,
    kind: ProviderKind,
    dialect: ApiDialect,
    allow: bool,
) -> BTreeMap<String, Value> {
    let mut options = base.clone();
    options.insert("allowInsecureHttp".to_owned(), Value::Bool(allow));
    if supports_api_dialect(kind) {
        options.insert("api".to_owned(), json!(dialect.as_str()));
    }
    options
}

pub(super) fn begin_add(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.navigation.clear_reveal();
    view.providers.reset_view();
    view.providers
        .detail_scroll
        .set_offset(gpui_kit::Point::default());
    view.providers.adding = true;
    view.providers.selected = None;
    view.providers.editing = false;
    view.providers.kind = ProviderKind::OpenaiCompatible;
    view.providers.dialect = ApiDialect::ChatCompletions;
    view.providers.allow_insecure = false;
    view.providers.make_default = false;
    set_text(&view.providers.add_name, "", window, cx);
    set_text(&view.providers.add_url, "", window, cx);
    set_text(&view.providers.add_model, "", window, cx);
    set_text(&view.providers.model_filter, "", window, cx);
    for input in [&view.providers.add_key, &view.providers.key] {
        input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
    }
}

pub(super) fn apply_preset(
    view: &mut ProvidersPage,
    preset: &ProviderPreset,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    begin_add(view, window, cx);
    view.providers.kind = preset.kind;
    set_text(&view.providers.add_name, preset.name, window, cx);
    set_text(&view.providers.add_url, preset.base_url, window, cx);
    set_text(&view.providers.add_model, preset.default_model, window, cx);
    set_text(&view.providers.add_key, "", window, cx);
}

fn select_provider(
    view: &mut ProvidersPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.navigation.clear_reveal();
    let changed = view.providers.selected != Some(id);
    if changed || view.providers.adding {
        view.providers.reset_view();
        set_text(&view.providers.model_filter, "", window, cx);
        set_text(&view.providers.add_key, "", window, cx);
        view.providers.key.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
        });
    }
    view.providers.adding = false;
    view.providers.editing = false;
    if changed {
        view.providers
            .detail_scroll
            .set_offset(gpui_kit::Point::default());
    }
    view.providers.selected = Some(id);
}

fn provider_by_id(items: &[ProviderSummary], id: i64) -> Option<&ProviderSummary> {
    items.iter().find(|item| item.id == id)
}

/// Master-detail body for the Providers tab.
pub(super) fn render(
    view: &mut ProvidersPage,
    cx: &mut Context<ProvidersPage>,
    narrow: bool,
) -> AnyElement {
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let detail = view.providers.adding || view.providers.selected.is_some();
    div()
        .id("providers-workbench")
        .flex_row_dir(cx)
        .flex_1()
        .min_h(px(0.))
        .when(!narrow || !detail, |body| {
            body.child(list_pane(view, &theme, &text, cx, narrow || !detail))
        })
        .when(detail, |body| {
            body.child(detail_pane(view, &theme, &text, &state, cx))
        })
        .test_support()
        .into_any_element()
}

fn list_pane(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    cx: &mut Context<ProvidersPage>,
    narrow: bool,
) -> AnyElement {
    let items = view.providers.items.clone();
    let selected = view.providers.selected;
    let locale = view.host.services().locale(cx);
    let mut children: Vec<AnyElement> = Vec::new();
    if view.providers.selected.is_none() && !view.providers.adding {
        children.push(
            rv_plugin_api::settings::settings_list_intro(
                "providers",
                text("providers.description"),
                text("providers.form.addTitle"),
                theme,
                cx,
                cx.listener(|view, _, window, cx| {
                    begin_add(view, window, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    children.push(
        div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .px_4()
            .pb_3()
            .border_b(px(1.))
            .border_color(theme.border)
            .children(PROVIDER_PRESETS.iter().map(|preset| {
                let preset = *preset;
                MonoButton::new(
                    format!("provider-preset-{}", preset.id),
                    preset.label.to_owned(),
                )
                .size(MonoButtonSize::Xs)
                .build(theme, cx)
                .rounded(ButtonRounded::Size(metrics::RADIUS_FULL))
                .on_click(cx.listener(move |this, _event, window, cx| {
                    apply_preset(this, &preset, window, cx);
                    cx.notify();
                }))
            }))
            .into_any_element(),
    );
    if let Some(error) = view.providers.list_error.as_ref().or_else(|| {
        (selected.is_none() && !view.providers.adding)
            .then_some(view.providers.error.as_ref())
            .flatten()
    }) {
        children.push(
            retry_banner(
                "provider-list-error",
                text("providers.section"),
                error.clone(),
                text("settings.retry"),
                theme,
                cx,
                cx.listener(|view, _, _, cx| {
                    reload(view, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    if view.providers.loading {
        children.push(settings_loading_row(
            "providers-loading",
            text("providers.loading"),
            theme,
            cx,
        ));
    }
    if items.is_empty() && !view.providers.loading {
        children.push(settings_empty_state(
            "providers-empty",
            IconName::Cpu,
            text("providers.empty.title"),
            "",
            EmptyDensity::Compact,
            *theme,
        ));
    }
    for provider in &items {
        let id = provider.id;
        let active = selected == Some(id);
        view.navigation.reveal_row(active, children.len());
        let badges = provider_badges("provider", provider, theme, locale, cx);
        let subtitle = if let Some(endpoint) = effective_endpoint(provider) {
            format!("{} · {endpoint}", provider.default_model)
        } else {
            provider.default_model.clone()
        };
        children.push(
            settings_entity_row(
                EntityRow {
                    id: format!("provider-row-{id}").into(),
                    title: provider.name.clone().into(),
                    subtitle: subtitle.into(),
                    selected: active,
                    icon: None,
                },
                theme,
                cx,
                badges,
                enabled_switch(
                    format!("provider-toggle-{id}"),
                    provider,
                    view.providers.loading
                        || view.providers.saving
                        || view.providers.probes.contains_key(&id),
                    text,
                    theme,
                    cx,
                )
                .accessibility_label(format!(
                    "{} {}",
                    text("providers.enabled.toggle"),
                    provider.name
                )),
                cx.listener(move |this, _event, window, cx| {
                    select_provider(this, id, window, cx);
                    cx.notify();
                }),
            )
            .into_any_element(),
        );
    }
    div()
        .id("providers-list")
        .min_w(px(0.))
        .role(Role::Group)
        .aria_label(text("providers.list.label"))
        .when(narrow, |list| list.flex_1())
        .when(!narrow, |list| {
            list.w(LIST_PANE_W).flex_shrink_0().border_e(px(1.), cx)
        })
        .h_full()
        .flex()
        .flex_col()
        .border_color(theme.border)
        .overflow_y_scroll()
        .track_scroll(&view.navigation.scroll)
        .children(children)
        .test_support()
        .into_any_element()
}

fn provider_badges(
    prefix: &str,
    provider: &ProviderSummary,
    theme: &MonoTheme,
    locale: Locale,
    cx: &App,
) -> impl IntoElement {
    let id = provider.id;
    div()
        .flex_row_dir(cx)
        .flex_wrap()
        .gap_1()
        .child(StatusBadge::new(
            format!("{prefix}-kind-{id}"),
            kind_label(provider.kind, locale),
            BadgeVariant::Neutral,
            *theme,
        ))
        .when(supports_api_dialect(provider.kind), |this| {
            this.child(StatusBadge::new(
                format!("{prefix}-dialect-{id}"),
                t(locale, stored_dialect(provider).label_key()),
                BadgeVariant::Cue,
                *theme,
            ))
        })
        .when(provider.is_default, |this| {
            this.child(StatusBadge::new(
                format!("{prefix}-default-{id}"),
                t(locale, "providers.default.badge"),
                BadgeVariant::Ok,
                *theme,
            ))
        })
        .child(StatusBadge::new(
            format!("{prefix}-key-{id}"),
            t(locale, key_badge_key(provider)),
            if provider.has_api_key {
                BadgeVariant::Ok
            } else {
                BadgeVariant::Warn
            },
            *theme,
        ))
}

fn enabled_switch(
    element_id: String,
    provider: &ProviderSummary,
    busy: bool,
    text: &impl Fn(&str) -> String,
    theme: &MonoTheme,
    cx: &Context<ProvidersPage>,
) -> MonoSwitch {
    let id = provider.id;
    MonoSwitch::new(SharedString::from(element_id), *theme)
        .checked(provider.enabled)
        .disabled(busy)
        .accessibility_label(text("providers.enabled.toggle"))
        .on_click(cx.listener(move |view, checked, _window, cx| {
            update_provider(
                view,
                UpdateProviderInput {
                    enabled: Some(*checked),
                    ..empty_update(id)
                },
                cx,
            );
        }))
}

fn empty_update(id: i64) -> UpdateProviderInput {
    UpdateProviderInput {
        id,
        name: None,
        base_url: None,
        default_model: None,
        visible_models: None,
        options: None,
        enabled: None,
    }
}

fn detail_pane(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let items = view.providers.items.clone();
    let adding = view.providers.adding;
    let selected = view.providers.selected;
    if adding {
        return add_form(view, theme, text, state, cx);
    }
    let Some(provider) = selected.and_then(|id| provider_by_id(&items, id)).cloned() else {
        return div()
            .id("providers-detail-missing")
            .flex_1()
            .min_w(px(0.))
            .test_support()
            .into_any_element();
    };
    provider_detail(view, &provider, theme, text, state, cx)
}

fn kind_chips(
    current: ProviderKind,
    locale: Locale,
    theme: &MonoTheme,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let entity = cx.entity().clone();
    segmented_tabs_control(
        (
            "provider-kind-options",
            t(locale, "providers.protocol.label").to_owned(),
        ),
        [
            ("provider-kind-openai", ProviderKind::Openai),
            (
                "provider-kind-openai-compatible",
                ProviderKind::OpenaiCompatible,
            ),
            ("provider-kind-anthropic", ProviderKind::Anthropic),
            ("provider-kind-gemini", ProviderKind::Gemini),
            ("provider-kind-ollama", ProviderKind::Ollama),
        ]
        .map(|(id, kind)| (id, kind_label(kind, locale).to_owned(), kind)),
        current,
        theme,
        move |kind, cx| {
            entity.update(cx, |this, cx| {
                this.providers.kind = kind;
                this.providers.add_errors[1] = None;
                cx.notify();
            })
        },
    )
}

fn dialect_chips(
    current: ApiDialect,
    text: &impl Fn(&str) -> String,
    theme: &MonoTheme,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let entity = cx.entity().clone();
    segmented_tabs_control(
        (
            "provider-dialect-options",
            text("providers.form.apiDialect.label"),
        ),
        [
            ("provider-dialect-chat", ApiDialect::ChatCompletions),
            ("provider-dialect-responses", ApiDialect::Responses),
        ]
        .map(|(id, dialect)| (id, text(dialect.label_key()), dialect)),
        current,
        theme,
        move |dialect, cx| {
            entity.update(cx, |this, cx| {
                this.providers.dialect = dialect;
                cx.notify();
            })
        },
    )
}

fn suggestion_chips(
    models: impl IntoIterator<Item = String>,
    target: Entity<InputState>,
    theme: &MonoTheme,
    cx: &mut Context<ProvidersPage>,
) -> impl IntoElement {
    div()
        .flex_row_dir(cx)
        .flex_wrap()
        .gap_1()
        .children(models.into_iter().map(|model| {
            let target = target.clone();
            MonoButton::new(
                format!("provider-suggest-{}", entity_id_suffix(model.as_str())),
                model.clone(),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click(cx.listener(move |view, _event, window, cx| {
                set_text(&target, &model, window, cx);
                if view.providers.adding {
                    view.providers.add_errors[2] = None;
                }
                view.providers.error = None;
                cx.notify();
            }))
        }))
}

fn add_form(
    view: &mut ProvidersPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    state: &PluginHost,
    cx: &mut Context<ProvidersPage>,
) -> AnyElement {
    let kind = view.providers.kind;
    let dialect = view.providers.dialect;
    let allow = view.providers.allow_insecure;
    let make_default = view.providers.make_default;
    let error = view.providers.error.clone();
    let name = view.providers.add_name.clone();
    let url = view.providers.add_url.clone();
    let model = view.providers.add_model.clone();
    let key = view.providers.add_key.clone();
    let state = state.clone();
    let save_state = state.clone();
    div()
        .id("provider-add-form")
        .role(Role::Form)
        .aria_label(text("providers.form.addTitle"))
        .capture_action(cx.listener(move |this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                save_provider(this, &save_state, window, cx);
                cx.stop_propagation();
            }
        }))
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap_2()
        .p(metrics::SPACE_24)
        .overflow_y_scroll()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_LG)
                .text_color(theme.fg)
                .child(text("providers.form.addTitle")),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(text("providers.form.description")),
        )
        .child(kind_chips(kind, state.services().locale(cx), theme, cx))
        .child(FieldLabel::new(text("providers.form.name.label"), *theme))
        .child(
            MonoInput::new(&name, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-add-name")
                .error(view.providers.add_errors[0].is_some())
                .aria_label(text("providers.form.name.label")),
        )
        .children(field_error(
            "provider-add-name-error",
            &view.providers.add_errors[0],
            theme,
        ))
        .child(FieldLabel::new(
            text("providers.form.baseUrl.label"),
            *theme,
        ))
        .child(
            MonoInput::new(&url, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-add-url")
                .error(view.providers.add_errors[1].is_some())
                .aria_label(text("providers.form.baseUrl.label")),
        )
        .children(field_error(
            "provider-add-url-error",
            &view.providers.add_errors[1],
            theme,
        ))
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(match provider_helpers::default_endpoint(kind) {
                    Some(endpoint) => {
                        text("providers.form.baseUrl.hintOptional").replace("{endpoint}", endpoint)
                    }
                    None => text("providers.form.baseUrl.hintRequired"),
                }),
        )
        .child(FieldLabel::new(text("providers.form.model.label"), *theme))
        .child(
            MonoInput::new(&model, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-add-model")
                .error(view.providers.add_errors[2].is_some())
                .aria_label(text("providers.form.model.label")),
        )
        .children(field_error(
            "provider-add-model-error",
            &view.providers.add_errors[2],
            theme,
        ))
        .child(suggestion_chips(
            model_suggestions(kind)
                .iter()
                .map(|model| (*model).to_owned()),
            model.clone(),
            theme,
            cx,
        ))
        .when(supports_api_dialect(kind), |this| {
            this.child(FieldLabel::new(
                text("providers.form.apiDialect.label"),
                *theme,
            ))
            .child(dialect_chips(dialect, text, theme, cx))
        })
        .child(
            MonoSwitch::new("provider-allow-insecure", *theme)
                .checked(allow)
                .label(text("providers.form.allowInsecureHttp"))
                .on_click(cx.listener(|this, checked, _window, cx| {
                    this.providers.allow_insecure = *checked;
                    if this.providers.add_errors[1].is_some() {
                        validate_add_url(this, cx);
                    }
                    cx.notify();
                })),
        )
        .child(FieldLabel::new(text("providers.form.key.label"), *theme))
        .child(
            MonoInput::new(&key, *theme)
                .size(MonoInputSize::Lg)
                .id("provider-add-key")
                .aria_label(text("providers.form.key.label"))
                .mask_toggle(),
        )
        .child(
            MonoSwitch::new("provider-is-default", *theme)
                .checked(make_default)
                .label(text("providers.default.setAction"))
                .on_click(cx.listener(|this, checked, _window, cx| {
                    this.providers.make_default = *checked;
                    cx.notify();
                })),
        )
        .children(error.as_ref().map(|error| {
            AlertBanner::new(
                "provider-add-error",
                AlertTone::Err,
                error.clone(),
                "",
                *theme,
            )
            .compact()
        }))
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new(
                        "provider-add-save",
                        text(if view.providers.saving {
                            "providers.form.saving"
                        } else {
                            "providers.form.save"
                        }),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .build(theme, cx)
                    .disabled(view.providers.busy())
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        save_provider(this, &state, window, cx);
                    })),
                )
                .child(
                    MonoButton::new("provider-add-cancel", text("providers.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, window, cx| {
                            this.providers.adding = false;
                            this.providers.reset_view();
                            set_text(&this.providers.add_key, "", window, cx);
                            this.providers
                                .add_key
                                .update(cx, |input, cx| input.set_masked(true, window, cx));
                            this.navigation.focus.focus(window, cx);
                            cx.notify();
                        })),
                ),
        )
        .test_support()
        .into_any_element()
}

fn field_error(id: &'static str, error: &Option<String>, theme: &MonoTheme) -> Option<AnyElement> {
    error.as_ref().map(|error| {
        div()
            .id(id)
            .test_support()
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.err)
            .child(error.clone().test_text(error.clone()))
            .into_any_element()
    })
}

pub(super) fn validate_add_url(view: &mut ProvidersPage, cx: &Context<ProvidersPage>) {
    let raw = text_of(&view.providers.add_url, cx);
    view.providers.add_errors[1] = validate_base_url_input(
        view.providers.kind,
        &raw,
        view.providers.allow_insecure,
        |key| view.host.t(key, cx),
    );
}
