//! 4-level Skills settings page: Level-3 collection list (`全部 / 用户 / 远程 / 内置`) and Level-4 source-specific detail (`Builtin` single-view read-only / `User` tabbed / `Remote` tabbed).

use gpui_kit::assets::IconName;
use gpui_kit::base::input::{Enter, InputState, TextareaState};
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Entity, FocusHandle, Focusable, IntoElement, Rems, Role, ScrollHandle,
    SharedString, Window, div, px, rems,
};
use rv_app::AppService;
use rv_components::badges::{BadgeVariant, InlineCodeChip, MonoTagChip, StatusBadge};
use rv_components::empty_state::EmptyDensity;
use rv_components::{
    CollectionCard, CollectionToolbar, ControlSize, DetailPageScaffold, EntityListRow, FieldLabel,
    FormField, Icon, InlineConfirm, LoadingRow, MarkdownText, ModalDialog, ModalFooter,
    ModalHeader, MonoButton, MonoButtonVariant, MonoClipboard, MonoInput, MonoPopupMenuItem,
    MonoSwitch, MonoTextarea, Panel, SurfaceCard, ToastTone, UnderlineTab,
};
use rv_core::{
    FetchRemoteSkillInput, Locale, McpToolsParams, NameParams, RpcErrorPayload, SaveUserSkillInput,
    SetSkillEnabledParams, SkillDetail, SkillRefreshSchedule, SkillSourceKind, SkillSummary,
    UpdateRemoteSkillSyncInput,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_plugin_api::settings::{
    entity_id_suffix, retry_banner, segmented_tabs_control, settings_empty_state,
};
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_ui_kit::theme::{MonoTheme, metrics};

mod detail_builtin;
mod detail_remote;
mod detail_user;
mod list;
mod ops;
pub(super) mod page;

pub(in crate::settings) use list::render_remote_fetch_modal;
use ops::*;
use page::SkillsPage;

use crate::settings::{
    clear_inputs, debug_non_exhaustive, err_banner, full_width_list_shell, info_line, input_field,
    input_text, labeled_input, labeled_input_required, set_input_text, sync_input_placeholders,
};

const USER_EDITOR_MIN_H: Rems = rems(240. / rv_core::REM_BASE_PX);

/// Source filter for the Level-3 skills list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum SkillFilter {
    #[default]
    All,
    User,
    Remote,
    Builtin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum UserSkillTab {
    #[default]
    Overview,
    Editor,
    Preview,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum RemoteSkillTab {
    #[default]
    Preview,
    Sync,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub struct SkillsPane {
    pub items: Vec<SkillSummary>,
    pub available_mcp_tools: Vec<String>,
    pub loaded: bool,
    pub(super) list_loading: bool,
    list_generation: u64,
    pub(super) generation: u64,
    pub(super) mutation_pending: bool,
    pub filter: SkillFilter,
    pub error: Option<String>,
    pub selected: Option<(SkillSourceKind, String)>,
    pub creating_user: bool,
    pub detail: Option<SkillDetail>,
    pub user_tab: UserSkillTab,
    pub remote_tab: RemoteSkillTab,
    pub remove_armed: bool,
    pub(super) remove_focus: FocusHandle,
    detail_scroll: ScrollHandle,
    pub search: Entity<InputState>,
    pub user_slug: Entity<InputState>,
    pub user_display_name: Entity<InputState>,
    pub user_description: Entity<InputState>,
    pub user_allowed_tools: Vec<String>,
    pub user_body: Entity<TextareaState>,
    pub user_enabled: bool,
    pub user_errors: [Option<String>; 2],
    pub remote_modal_open: bool,
    pub(super) remote_modal_focus: FocusHandle,
    pub remote_url_input: Entity<InputState>,
    pub remote_schedule: SkillRefreshSchedule,
    pub remote_modal_error: Option<String>,
    pub(super) pending_body_seed: Option<String>,
    placeholder_locale: Locale,
}

debug_non_exhaustive!(SkillsPane);

impl SkillsPane {
    pub(super) fn new(locale: Locale, window: &mut Window, cx: &mut Context<SkillsPage>) -> Self {
        let text = |key| t(locale, key);
        Self {
            items: Vec::new(),
            available_mcp_tools: Vec::new(),
            loaded: false,
            list_loading: false,
            list_generation: 0,
            generation: 0,
            mutation_pending: false,
            filter: SkillFilter::All,
            error: None,
            selected: None,
            creating_user: false,
            detail: None,
            user_tab: UserSkillTab::Overview,
            remote_tab: RemoteSkillTab::Preview,
            remove_armed: false,
            remove_focus: cx.focus_handle(),
            detail_scroll: ScrollHandle::new(),
            search: input_field(text("skills.filterPlaceholder"), false, window, cx),
            user_slug: input_field(text("skills.field.slugPlaceholder"), false, window, cx),
            user_display_name: input_field(text("skills.field.displayName"), false, window, cx),
            user_description: input_field(text("skills.field.description"), false, window, cx),
            user_allowed_tools: Vec::new(),
            user_body: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(12)
                    .placeholder(text("skills.field.bodyPlaceholder"))
            }),
            user_enabled: true,
            user_errors: Default::default(),
            remote_modal_open: false,
            remote_modal_focus: cx.focus_handle(),
            remote_url_input: input_field(text("skills.remote.urlPlaceholder"), false, window, cx),
            remote_schedule: SkillRefreshSchedule::Manual,
            remote_modal_error: None,
            pending_body_seed: None,
            placeholder_locale: locale,
        }
    }

    pub(super) fn clear_error(&mut self) {
        self.error = None;
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        if let Some(body) = self.pending_body_seed.take() {
            self.user_body
                .update(cx, |state, cx| state.set_value(body, window, cx));
        }
        if self.placeholder_locale == locale {
            return;
        }
        self.placeholder_locale = locale;
        let text = |key| t(locale, key);
        sync_input_placeholders(
            [
                (&self.search, text("skills.filterPlaceholder")),
                (&self.user_slug, text("skills.field.slugPlaceholder")),
                (&self.user_display_name, text("skills.field.displayName")),
                (&self.user_description, text("skills.field.description")),
                (&self.remote_url_input, text("skills.remote.urlPlaceholder")),
            ],
            window,
            cx,
        );
        self.user_body.update(cx, |state, cx| {
            state.set_placeholder(text("skills.field.bodyPlaceholder"), window, cx);
        });
    }
}

pub(super) fn source_slug(source: SkillSourceKind) -> &'static str {
    match source {
        SkillSourceKind::Builtin => "builtin",
        SkillSourceKind::User => "user",
        SkillSourceKind::Remote => "remote",
    }
}

pub(super) fn source_badge_spec(
    source: SkillSourceKind,
    text: &impl Fn(&str) -> String,
) -> (String, BadgeVariant) {
    match source {
        SkillSourceKind::Builtin => (text("skills.badge.builtin"), BadgeVariant::Neutral),
        SkillSourceKind::User => (text("skills.badge.user"), BadgeVariant::Ok),
        SkillSourceKind::Remote => (text("skills.badge.remote"), BadgeVariant::Cue),
    }
}

pub(super) fn schedule_label(
    schedule: SkillRefreshSchedule,
    text: &impl Fn(&str) -> String,
) -> String {
    match schedule {
        SkillRefreshSchedule::Manual => text("skills.remote.schedule.manual"),
        SkillRefreshSchedule::OnStartup => text("skills.remote.schedule.startup"),
        SkillRefreshSchedule::Every6Hours => text("skills.remote.schedule.every6h"),
        SkillRefreshSchedule::Daily => text("skills.remote.schedule.daily"),
        SkillRefreshSchedule::Weekly => text("skills.schedule.weekly"),
    }
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub fn focus_skill(
    view: &mut SkillsPage,
    source: SkillSourceKind,
    name: String,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.remote_modal_open = false;
    view.skills.creating_user = false;
    view.skills.filter = SkillFilter::All;
    set_input_text(&view.skills.search, "", window, cx);
    select_skill(view, source, &name, window, cx);
}

pub(super) fn select_skill(
    view: &mut SkillsPage,
    source: SkillSourceKind,
    name: &str,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.navigation.clear_reveal();
    view.skills.generation += 1;
    view.skills.creating_user = false;
    view.skills.selected = Some((source, name.to_owned()));
    view.skills.detail = None;
    view.skills.clear_error();
    view.skills.user_errors = Default::default();
    view.skills.remove_armed = false;
    view.skills.user_tab = UserSkillTab::Overview;
    view.skills.remote_tab = RemoteSkillTab::Preview;
    view.skills
        .detail_scroll
        .set_offset(gpui_kit::Point::default());

    if source == SkillSourceKind::User
        && let Some(summary) = view
            .skills
            .items
            .iter()
            .find(|s| s.source == source && s.name == name)
            .cloned()
    {
        seed_user_fields(&mut view.skills, &summary, None, window, cx);
    }

    if view.skills.loaded && !view.skills.list_loading {
        load_detail(view, source, name, cx);
    } else {
        preload(view, cx);
    }
}

pub(super) fn begin_new_user_skill(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.navigation.clear_reveal();
    view.skills.generation += 1;
    view.skills.selected = None;
    view.skills.detail = None;
    view.skills.creating_user = true;
    view.skills.user_tab = UserSkillTab::Overview;
    view.skills.user_enabled = true;
    view.skills.user_allowed_tools.clear();
    view.skills.user_errors = Default::default();
    view.skills.clear_error();
    view.skills.remove_armed = false;
    view.skills
        .detail_scroll
        .set_offset(gpui_kit::Point::default());
    clear_inputs(
        [
            &view.skills.user_slug,
            &view.skills.user_display_name,
            &view.skills.user_description,
        ],
        window,
        cx,
    );
    view.skills
        .user_body
        .update(cx, |state, cx| state.set_value("", window, cx));
    view.skills
        .user_slug
        .update(cx, |input, cx| input.focus(window, cx));
    cx.notify();
}

pub(super) fn seed_user_fields(
    pane: &mut SkillsPane,
    summary: &SkillSummary,
    body: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    pane.user_enabled = summary.enabled;
    pane.user_allowed_tools = summary.allowed_tools.clone();
    set_input_text(&pane.user_slug, &summary.name, window, cx);
    set_input_text(
        &pane.user_display_name,
        summary.display_name.as_deref().unwrap_or(""),
        window,
        cx,
    );
    set_input_text(&pane.user_description, &summary.description, window, cx);
    if let Some(body) = body {
        pane.user_body
            .update(cx, |state, cx| state.set_value(body, window, cx));
    }
}

pub(super) fn exit_skill_detail(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.generation += 1;
    view.skills.selected = None;
    view.skills.creating_user = false;
    view.skills.detail = None;
    view.skills.remove_armed = false;
    view.skills.clear_error();
    view.skills.user_errors = Default::default();
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn open_remote_fetch_modal(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.remote_modal_open = true;
    view.skills.remote_modal_error = None;
    view.skills.remote_schedule = SkillRefreshSchedule::Manual;
    set_input_text(&view.skills.remote_url_input, "", window, cx);
    view.skills
        .remote_url_input
        .update(cx, |input, cx| input.focus(window, cx));
    cx.notify();
}

pub(super) fn close_remote_fetch_modal(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.remote_modal_open = false;
    view.skills.remote_modal_error = None;
    view.navigation.focus.focus(window, cx);
    cx.notify();
}

pub(super) fn render(view: &mut SkillsPage, cx: &mut Context<SkillsPage>) -> AnyElement {
    preload(view, cx);
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();

    if view.skills.creating_user {
        return detail_user::render_user_detail(view, None, &theme, &text, cx);
    }

    if let Some((source, name)) = view.skills.selected.clone() {
        return match source {
            SkillSourceKind::Builtin => {
                detail_builtin::render_builtin_detail(view, &name, &theme, &text, cx)
            }
            SkillSourceKind::User => {
                detail_user::render_user_detail(view, Some(&name), &theme, &text, cx)
            }
            SkillSourceKind::Remote => {
                detail_remote::render_remote_detail(view, &name, &theme, &text, cx)
            }
        };
    }

    list::render_skills_list(view, &theme, &text, cx)
}
