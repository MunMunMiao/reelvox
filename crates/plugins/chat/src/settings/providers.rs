//! 4-level Providers settings page: Level-3 collection list and Level-4 tabbed detail (`接口配置 | 模型列表`).

use std::collections::{BTreeMap, HashMap};

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Enter, InputState};
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, Focusable, IntoElement, Role, ScrollHandle, SharedString,
    Window, div, px,
};
use rv_components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_components::empty_state::EmptyDensity;
use rv_components::{
    CollectionCard, CollectionToolbar, ControlSize, DetailPageScaffold, EntityListRow, FieldLabel,
    FormField, Icon, InlineConfirm, LoadingRow, ModalDialog, ModalFooter, ModalHeader, MonoButton,
    MonoButtonVariant, MonoDropdownSelect, MonoInput, MonoSwitch, MonoToggleChip, SelectOption,
    StatusDot, SurfaceCard, ToastTone, UnderlineTab,
};
use rv_core::{
    CreateProviderInput, DeleteProviderModelParams, IdParams, Locale, ModelSource, OpenaiApiMode,
    ProviderKind, ProviderModelEntry, ProviderSummary, ReasoningEffort, RpcErrorCode,
    RpcErrorPayload, SetApiKeyParams, UpdateProviderInput, UpsertProviderModelInput,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_plugin_api::settings::{
    entity_id_suffix, retry_banner, segmented_tabs_control, settings_empty_state,
};
use rv_ui_kit::theme::{MonoTheme, metrics};
use serde_json::Value;

mod list;
mod modals;
mod models;
pub(super) mod ops;
mod overview;
pub(super) mod page;

pub(in crate::settings) use modals::{render_add_provider_modal, render_manual_model_modal};
pub(super) use ops::reload;
use ops::*;
use page::ProvidersPage;

use super::provider_helpers::{
    base_url_placeholder, effective_endpoint, format_provider_error, key_badge_key, kind_label,
    model_count_label, models_url_placeholder, openai_mode_label, validate_base_url_input,
};
use crate::settings::{
    clear_inputs, clear_masked_input, clear_masked_inputs, debug_non_exhaustive, err_banner,
    full_width_list_shell, input_field, input_text, labeled_input, labeled_input_required,
    set_input_text, sync_input_placeholders,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum ProviderDetailTab {
    #[default]
    Overview,
    Models,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ProviderProbe {
    TestConnection,
    FetchModels,
}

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
    pub detail_tab: ProviderDetailTab,
    pub delete_armed: bool,
    pub(super) delete_focus: FocusHandle,
    pub(super) clear_key_focus: FocusHandle,
    pub(super) add_modal_focus: FocusHandle,
    pub(super) model_modal_focus: FocusHandle,
    detail_scroll: ScrollHandle,
    pub(super) clear_key_armed: bool,
    pub kind: ProviderKind,
    pub add_openai_mode: OpenaiApiMode,
    pub edit_openai_mode: OpenaiApiMode,
    pub allow_insecure: bool,
    pub error: Option<String>,
    pub add_errors: [Option<String>; 2],
    pub list_error: Option<String>,
    pub test_message: Option<Result<String, String>>,
    probes: HashMap<i64, (u64, ProviderProbe)>,
    generation: u64,
    pub fetched_empty: bool,
    pub search: Entity<InputState>,
    pub add_name: Entity<InputState>,
    pub add_url: Entity<InputState>,
    pub add_key: Entity<InputState>,
    pub edit_name: Entity<InputState>,
    pub edit_api_url: Entity<InputState>,
    pub edit_models_url: Entity<InputState>,
    pub key: Entity<InputState>,
    pub model_filter: Entity<InputState>,
    pub manual_modal_open: bool,
    pub manual_original_id: Option<String>,
    pub manual_is_auto: bool,
    pub manual_model_id: Entity<InputState>,
    pub manual_display_name: Entity<InputState>,
    pub manual_reasoning_enabled: bool,
    pub manual_efforts: Vec<ReasoningEffort>,
    pub manual_enabled: bool,
    pub manual_error: Option<String>,
    placeholders_for: Option<(Locale, ProviderKind, String)>,
}

debug_non_exhaustive!(ProviderPane);

impl ProviderPane {
    pub(super) fn new(
        locale: Locale,
        window: &mut Window,
        cx: &mut Context<ProvidersPage>,
    ) -> Self {
        let kind = ProviderKind::Anthropic;
        let text = |key| t(locale, key);
        Self {
            items: Vec::new(),
            loading: false,
            saving: false,
            list_generation: 0,
            adding: false,
            selected: None,
            detail_tab: ProviderDetailTab::Overview,
            delete_armed: false,
            delete_focus: cx.focus_handle(),
            clear_key_focus: cx.focus_handle(),
            add_modal_focus: cx.focus_handle(),
            model_modal_focus: cx.focus_handle(),
            detail_scroll: ScrollHandle::new(),
            clear_key_armed: false,
            kind,
            add_openai_mode: OpenaiApiMode::Responses,
            edit_openai_mode: OpenaiApiMode::Responses,
            allow_insecure: false,
            error: None,
            add_errors: Default::default(),
            list_error: None,
            test_message: None,
            probes: HashMap::new(),
            generation: 0,
            fetched_empty: false,
            search: input_field(text("providers.search.placeholder"), false, window, cx),
            add_name: input_field(text("providers.form.name.placeholder"), false, window, cx),
            add_url: input_field(base_url_placeholder(kind, locale), false, window, cx),
            add_key: input_field(text("providers.form.key.placeholderAdd"), true, window, cx),
            edit_name: input_field(text("providers.form.name.placeholder"), false, window, cx),
            edit_api_url: input_field(base_url_placeholder(kind, locale), false, window, cx),
            edit_models_url: input_field(models_url_placeholder(kind, None), false, window, cx),
            key: input_field(text("providers.form.key.placeholderEdit"), true, window, cx),
            model_filter: input_field(
                text("providers.models.searchPlaceholder"),
                false,
                window,
                cx,
            ),
            manual_modal_open: false,
            manual_original_id: None,
            manual_is_auto: false,
            manual_model_id: input_field(
                text("providers.models.addPlaceholder"),
                false,
                window,
                cx,
            ),
            manual_display_name: input_field(
                text("providers.field.displayName"),
                false,
                window,
                cx,
            ),
            manual_reasoning_enabled: false,
            manual_efforts: Vec::new(),
            manual_enabled: true,
            manual_error: None,
            placeholders_for: None,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.loading
            || self.saving
            || self
                .selected
                .is_some_and(|id| self.probes.contains_key(&id))
    }

    pub(super) fn probe_for(&self, id: i64) -> Option<ProviderProbe> {
        self.probes.get(&id).map(|&(_, kind)| kind)
    }

    pub(super) fn finish_probe(&mut self, id: i64, generation: u64) -> bool {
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
        self.fetched_empty = false;
        self.manual_modal_open = false;
        self.manual_error = None;
        self.manual_original_id = None;
        self.manual_is_auto = false;
        self.manual_reasoning_enabled = false;
    }

    pub(super) fn matches(&self, id: i64, generation: u64) -> bool {
        self.selected == Some(id) && self.generation == generation
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        let active_kind = self
            .selected
            .and_then(|id| provider_by_id(&self.items, id))
            .map_or(self.kind, |p| p.kind);
        let custom_api = input_text(&self.edit_api_url, cx);
        let key_tuple = (locale, active_kind, custom_api.clone());
        if self.placeholders_for.as_ref() == Some(&key_tuple) {
            return;
        }
        self.placeholders_for = Some(key_tuple);
        let add_endpoint = base_url_placeholder(self.kind, locale);
        let edit_endpoint = base_url_placeholder(active_kind, locale);
        let edit_models = models_url_placeholder(active_kind, Some(&custom_api));
        let text = |key| t(locale, key);
        sync_input_placeholders(
            [
                (&self.search, text("providers.search.placeholder")),
                (&self.add_name, text("providers.form.name.placeholder")),
                (&self.add_url, add_endpoint),
                (&self.add_key, text("providers.form.key.placeholderAdd")),
                (&self.edit_name, text("providers.form.name.placeholder")),
                (&self.edit_api_url, edit_endpoint),
                (&self.edit_models_url, edit_models.as_str()),
                (&self.key, text("providers.form.key.placeholderEdit")),
                (
                    &self.model_filter,
                    text("providers.models.searchPlaceholder"),
                ),
                (
                    &self.manual_model_id,
                    text("providers.models.addPlaceholder"),
                ),
                (
                    &self.manual_display_name,
                    text("providers.field.displayName"),
                ),
            ],
            window,
            cx,
        );
    }
}

pub(super) fn provider_error(view: &ProvidersPage, error: &RpcErrorPayload, cx: &App) -> String {
    format_provider_error(error, |key| view.host.t(key, cx))
}

pub(super) fn allow_flag(provider: &ProviderSummary) -> bool {
    provider
        .options
        .get("allowInsecureHttp")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(super) fn with_options(base: &BTreeMap<String, Value>, allow: bool) -> BTreeMap<String, Value> {
    let mut options = base.clone();
    options.insert("allowInsecureHttp".to_owned(), Value::Bool(allow));
    options
}

pub(super) fn provider_by_id(items: &[ProviderSummary], id: i64) -> Option<&ProviderSummary> {
    items.iter().find(|item| item.id == id)
}

pub(super) fn empty_update(id: i64) -> UpdateProviderInput {
    UpdateProviderInput {
        id,
        name: None,
        api_url: None,
        models_url: None,
        openai_api_mode: None,
        options: None,
        enabled: None,
    }
}

pub(super) fn begin_add(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.providers.adding = true;
    view.providers.add_errors = Default::default();
    view.providers.error = None;
    view.providers.kind = ProviderKind::Anthropic;
    view.providers.add_openai_mode = OpenaiApiMode::Responses;
    view.providers.allow_insecure = false;
    view.providers.placeholders_for = None;
    clear_inputs(
        [&view.providers.add_name, &view.providers.add_url],
        window,
        cx,
    );
    clear_masked_inputs([&view.providers.add_key], window, cx);
    view.providers
        .add_name
        .update(cx, |input, cx| input.focus(window, cx));
}

pub(super) fn close_add_modal(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.providers.adding = false;
    view.providers.add_errors = Default::default();
    clear_masked_inputs([&view.providers.add_key], window, cx);
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn select_provider(
    view: &mut ProvidersPage,
    id: i64,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.navigation.clear_reveal();
    let changed = view.providers.selected != Some(id);
    view.providers.adding = false;
    if changed {
        view.providers.reset_view();
        view.providers.detail_tab = ProviderDetailTab::Overview;
        view.providers
            .detail_scroll
            .set_offset(gpui_kit::Point::default());
        set_input_text(&view.providers.model_filter, "", window, cx);
        clear_masked_input(&view.providers.key, window, cx);
        if let Some(provider) = provider_by_id(&view.providers.items, id).cloned() {
            seed_overview_fields(&mut view.providers, &provider, window, cx);
        }
    }
    view.providers.selected = Some(id);
    view.providers.placeholders_for = None;
}

pub(super) fn exit_provider_detail(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.providers.reset_view();
    view.providers.selected = None;
    clear_masked_input(&view.providers.key, window, cx);
    set_input_text(&view.providers.model_filter, "", window, cx);
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn seed_overview_fields(
    pane: &mut ProviderPane,
    provider: &ProviderSummary,
    window: &mut Window,
    cx: &mut App,
) {
    pane.edit_openai_mode = provider.openai_api_mode;
    pane.allow_insecure = allow_flag(provider);
    set_input_text(&pane.edit_name, &provider.name, window, cx);
    set_input_text(
        &pane.edit_api_url,
        provider.api_url.as_deref().unwrap_or(""),
        window,
        cx,
    );
    set_input_text(
        &pane.edit_models_url,
        provider.models_url.as_deref().unwrap_or(""),
        window,
        cx,
    );
}

pub(super) fn open_manual_model_modal(
    view: &mut ProvidersPage,
    existing: Option<&ProviderModelEntry>,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.providers.manual_modal_open = true;
    view.providers.manual_error = None;
    if let Some(entry) = existing {
        view.providers.manual_original_id = Some(entry.id.clone());
        view.providers.manual_is_auto = entry.source == ModelSource::AutoFetched;
        set_input_text(&view.providers.manual_model_id, &entry.id, window, cx);
        set_input_text(
            &view.providers.manual_display_name,
            entry.display_name.as_deref().unwrap_or(""),
            window,
            cx,
        );
        view.providers.manual_efforts = entry.supported_reasoning_efforts.clone();
        view.providers.manual_reasoning_enabled = !entry.supported_reasoning_efforts.is_empty();
        view.providers.manual_enabled = entry.enabled;
        if view.providers.manual_is_auto {
            view.providers
                .manual_display_name
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            view.providers
                .manual_model_id
                .update(cx, |input, cx| input.focus(window, cx));
        }
    } else {
        view.providers.manual_original_id = None;
        view.providers.manual_is_auto = false;
        set_input_text(&view.providers.manual_model_id, "", window, cx);
        set_input_text(&view.providers.manual_display_name, "", window, cx);
        view.providers.manual_efforts.clear();
        view.providers.manual_reasoning_enabled = false;
        view.providers.manual_enabled = true;
        view.providers
            .manual_model_id
            .update(cx, |input, cx| input.focus(window, cx));
    }
    cx.notify();
}

pub(super) fn close_manual_model_modal(
    view: &mut ProvidersPage,
    window: &mut Window,
    cx: &mut Context<ProvidersPage>,
) {
    view.providers.manual_modal_open = false;
    view.providers.manual_error = None;
    view.providers.manual_original_id = None;
    view.providers.manual_is_auto = false;
    view.providers.manual_reasoning_enabled = false;
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn render(view: &mut ProvidersPage, cx: &mut Context<ProvidersPage>) -> AnyElement {
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();

    if let Some(selected_id) = view.providers.selected {
        let Some(provider) = provider_by_id(&view.providers.items, selected_id).cloned() else {
            return div()
                .id("providers-detail-missing")
                .test_support()
                .flex_1()
                .w_full()
                .min_w(px(0.))
                .into_any_element();
        };
        overview::render_provider_detail(view, &provider, &theme, &text, cx)
    } else {
        list::render_provider_list(view, &theme, &text, cx)
    }
}
