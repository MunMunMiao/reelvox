//! Skills workbench: filter, install, list, and SKILL.md preview.

use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{MonoInput, MonoInputSize};
pub(super) mod page;
use page::SkillsPage;
mod detail;
mod list;

use detail::preview;
use list::list_pane;
use rv_ui_kit::theme::metrics;

use std::path::Path;

use gpui_kit::FontWeight;
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, LogicalStyledExt as _, SelectableText, TestSupportExt};
use gpui_kit::component::input::{Enter, InputState};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, IntoElement, Role, SharedString, TextStyleRefinement,
    Window, div, px,
};
use rv_app::AppService;
use rv_core::{
    InstallSkillParams, Locale, NameParams, RpcErrorPayload, SetSkillEnabledParams, SkillDetail,
    SkillSourceKind, SkillSummary,
};
use rv_i18n::t;
use rv_plugin_api::PluginHost;
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::empty_state::EmptyDensity;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::theme::{MonoTheme, mono_font_family};

use rv_plugin_api::settings::{retry_banner, segmented_tabs_control, settings_empty_state};

/// Source filter for the skills list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub enum SkillFilter {
    /// Built-in and user skills.
    All,
    /// Skills shipped with the app.
    Builtin,
    /// Skills installed from a folder.
    User,
}

/// Skills master-detail state.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "Integration tests inspect settings behavior"
    )
)]
pub struct SkillsPane {
    pub items: Vec<SkillSummary>,
    pub loaded: bool,
    pub(super) list_loading: bool,
    list_generation: u64,
    pub(super) generation: u64,
    mutation_pending: bool,
    pub filter: SkillFilter,
    pub installing: bool,
    pub overwrite: bool,
    pub error: Option<String>,
    pub install_error: Option<String>,
    pub selected: Option<(SkillSourceKind, String)>,
    pub detail: Option<SkillDetail>,
    pub show_raw: bool,
    pub remove_armed: bool,
    pub(super) remove_focus: FocusHandle,
    /// Folder chosen by the async picker, applied on the next render.
    pub pending_install_path: Option<String>,
    /// True while the folder picker is open.
    pub picking_install: bool,
    install_generation: u64,
    pub search: Entity<InputState>,
    pub install_path: Entity<InputState>,
    placeholder_locale: Locale,
}

impl std::fmt::Debug for SkillsPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SkillsPane").finish_non_exhaustive()
    }
}

impl SkillsPane {
    pub(super) fn new(locale: Locale, window: &mut Window, cx: &mut Context<SkillsPage>) -> Self {
        Self {
            items: Vec::new(),
            loaded: false,
            list_loading: false,
            list_generation: 0,
            generation: 0,
            mutation_pending: false,
            filter: SkillFilter::All,
            installing: false,
            overwrite: false,
            error: None,
            install_error: None,
            selected: None,
            detail: None,
            show_raw: true,
            remove_armed: false,
            remove_focus: cx.focus_handle(),
            pending_install_path: None,
            picking_install: false,
            install_generation: 0,
            search: cx.new(|cx| {
                InputState::new(window, cx).placeholder(t(locale, "skills.search.placeholder"))
            }),
            install_path: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t(locale, "skills.install.path.placeholder"))
            }),
            placeholder_locale: locale,
        }
    }

    pub(super) fn close_install(&mut self) {
        self.install_generation += 1;
        self.installing = false;
        self.install_error = None;
        self.pending_install_path = None;
        self.picking_install = false;
        self.overwrite = false;
    }

    pub(super) fn clear_error(&mut self) {
        if self.error.take().is_some() {
            self.loaded = false;
        }
    }

    pub(super) fn sync_placeholders(&mut self, locale: Locale, window: &mut Window, cx: &mut App) {
        if self.placeholder_locale == locale {
            return;
        }
        self.placeholder_locale = locale;
        for (input, key) in [
            (&self.search, "skills.search.placeholder"),
            (&self.install_path, "skills.install.path.placeholder"),
        ] {
            input.update(cx, |state, cx| {
                state.set_placeholder(t(locale, key), window, cx)
            });
        }
    }
}

pub(super) fn source_slug(source: SkillSourceKind) -> &'static str {
    match source {
        SkillSourceKind::Builtin => "builtin",
        SkillSourceKind::User => "user",
    }
}

pub(super) fn reload(view: &mut SkillsPage, cx: &mut Context<SkillsPage>) {
    view.skills.detail = None;
    view.skills.list_loading = true;
    view.skills.list_generation += 1;
    let generation = view.skills.list_generation;
    let app = view.host.services().app(cx);
    spawn_blocking(
        &view.host,
        cx,
        move || app.skills_list(),
        move |view, result, cx| {
            if view.skills.list_generation == generation {
                apply_list(view, result, cx);
                cx.notify();
            }
        },
    );
}

pub(super) fn preload(view: &mut SkillsPage, cx: &mut Context<SkillsPage>) {
    if !view.skills.loaded && !view.skills.list_loading {
        reload(view, cx);
    }
}

fn apply_list(
    view: &mut SkillsPage,
    result: Result<Vec<SkillSummary>, RpcErrorPayload>,
    cx: &mut Context<SkillsPage>,
) {
    view.skills.loaded = true;
    view.skills.list_loading = false;
    match result {
        Ok(items) => {
            view.skills.items = items;
            view.skills.error = None;
        }
        Err(error) => {
            view.skills.error = Some(error.to_string());
            return;
        }
    }
    if let Some((source, name)) = view.skills.selected.clone() {
        load_detail(view, source, &name, cx);
    }
}

fn load_detail(
    view: &mut SkillsPage,
    source: SkillSourceKind,
    name: &str,
    cx: &mut Context<SkillsPage>,
) {
    let app = view.host.services().app(cx);
    let overridden = view
        .skills
        .items
        .iter()
        .find(|skill| skill.source == source && skill.name == name)
        .map(|skill| skill.overridden);
    let Some(overridden) = overridden else {
        view.skills.error = Some(view.host.t("skills.preview.error", cx));
        return;
    };
    let name = name.to_owned();
    let generation = view.skills.generation;
    let list_generation = view.skills.list_generation;
    spawn_blocking(
        &view.host,
        cx,
        move || {
            let params = NameParams { name };
            if source == SkillSourceKind::Builtin {
                app.skills_get_builtin(&params)
            } else {
                app.skills_get(&params)
            }
            .map_err(|error| error.to_string())
        },
        move |view, result, cx| {
            if view.skills.generation != generation
                || view.skills.list_generation != list_generation
            {
                return;
            }
            match result {
                Ok(mut detail) if detail.summary.source == source => {
                    detail.summary.overridden = overridden;
                    view.skills.detail = Some(detail);
                }
                result => {
                    let text = view.host.t("skills.preview.error", cx);
                    view.skills.error = Some(match result {
                        Ok(_) => text,
                        Err(error) => format!("{text} {error}"),
                    });
                }
            }
            cx.notify();
        },
    );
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
    view.skills.close_install();
    view.skills.filter = SkillFilter::All;
    view.skills
        .search
        .update(cx, |input, cx| input.set_value("", window, cx));
    select_skill(view, source, &name, cx);
}

fn select_skill(
    view: &mut SkillsPage,
    source: SkillSourceKind,
    name: &str,
    cx: &mut Context<SkillsPage>,
) {
    view.navigation.clear_reveal();
    view.skills.generation += 1;
    view.skills.selected = Some((source, name.to_owned()));
    view.skills.detail = None;
    view.skills.clear_error();
    view.skills.remove_armed = false;
    view.skills.show_raw = true;
    if view.skills.loaded && !view.skills.list_loading {
        load_detail(view, source, name, cx);
    } else {
        preload(view, cx);
    }
}

/// Master-detail body for the Skills tab.
pub(super) fn render(
    view: &mut SkillsPage,
    window: &mut Window,
    cx: &mut Context<SkillsPage>,
    narrow: bool,
) -> AnyElement {
    if let Some(path) = view.skills.pending_install_path.take() {
        view.skills.install_error = None;
        view.skills.install_path.update(cx, |input, cx| {
            input.set_value(path, window, cx);
        });
    }
    preload(view, cx);
    let state = view.host.clone();
    let theme = state.services().theme(cx);
    let locale = state.services().locale(cx);
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let query = view.skills.search.read(cx).value().trim().to_lowercase();
    let filter = view.skills.filter;
    let native = state.services().native_dialogs_enabled(cx);
    let items: Vec<SkillSummary> = view
        .skills
        .items
        .iter()
        .filter(|skill| match filter {
            SkillFilter::All => true,
            SkillFilter::Builtin => skill.source == SkillSourceKind::Builtin,
            SkillFilter::User => skill.source == SkillSourceKind::User,
        })
        .filter(|skill| {
            query.is_empty()
                || skill.name.to_lowercase().contains(&query)
                || skill.description.to_lowercase().contains(&query)
        })
        .cloned()
        .collect();
    let detail = view.skills.selected.is_some();
    let installing = view.skills.installing;
    div()
        .id("skills-workbench")
        .flex()
        .flex_1()
        .min_h(px(0.))
        .flex_col()
        .child(
            div()
                .id("skills-intro")
                .test_support()
                .aria_label(text("skills.description"))
                .px_4()
                .pt_3()
                .pb_1()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .child(text("skills.description"))
                .child(div().mt_1().child(text("skills.scriptsNote"))),
        )
        .when(!narrow || !detail || installing, |body| {
            body.child(toolbar(view, &theme, &text, native, cx))
        })
        .when(!narrow || !installing, |body| {
            body.child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .flex_row_dir(cx)
                    .when(!narrow || !detail, |panes| {
                        panes.child(list_pane(view, &items, &theme, &text, cx, narrow))
                    })
                    .when(!narrow || detail, |panes| {
                        panes.child(preview(view, &theme, &text, &state, cx))
                    }),
            )
        })
        .test_support()
        .into_any_element()
}

fn toolbar(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    native: bool,
    cx: &mut Context<SkillsPage>,
) -> impl IntoElement {
    let search = view.skills.search.clone();
    let has_query = !search.read(cx).value().is_empty();
    let filter = view.skills.filter;
    let installing = view.skills.installing;
    let entity = cx.entity().clone();
    let filters = segmented_tabs_control(
        ("skills-filter-options", text("skills.filter.label")),
        [
            (
                "skills-filter-all",
                text("skills.filter.all"),
                SkillFilter::All,
            ),
            (
                "skills-filter-builtin",
                text("skills.filter.builtin"),
                SkillFilter::Builtin,
            ),
            (
                "skills-filter-user",
                text("skills.filter.user"),
                SkillFilter::User,
            ),
        ],
        filter,
        theme,
        move |filter, cx| {
            entity.update(cx, |view, cx| {
                view.skills.filter = filter;
                cx.notify();
            });
        },
    );
    div()
        .id("skills-toolbar")
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .py_2p5()
        .border_b(px(1.))
        .border_color(theme.border)
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        MonoInput::new(&search, *theme)
                            .size(MonoInputSize::Lg)
                            .prefix(Icon::new(IconName::Search).small().text_color(theme.fg_3))
                            .id("skills-filter-input")
                            .aria_label(text("skills.search.label")),
                    ),
                )
                .when(has_query, |this| {
                    this.child(
                        MonoButton::icon_only(
                            "skills-search-clear",
                            IconName::X,
                            text("settings.search.clear"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .accessibility_label(text("settings.search.clear"))
                        .on_click(cx.listener(
                            |view, _event, window, cx| {
                                view.skills
                                    .search
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                            },
                        )),
                    )
                })
                .child(filters)
                .child(
                    MonoButton::new("skills-install-toggle", text("skills.install.action"))
                        .build(theme, cx)
                        .aria_expanded(installing)
                        .on_click(cx.listener(|this, _event, _window, cx| {
                            this.navigation.clear_reveal();
                            if this.skills.installing {
                                this.skills.close_install();
                            } else {
                                this.skills.installing = true;
                            }
                            cx.notify();
                        })),
                ),
        )
        .when(installing, |this| {
            this.child(install_form(view, theme, text, native, cx))
        })
}

fn install_form(
    view: &mut SkillsPage,
    theme: &MonoTheme,
    text: &impl Fn(&str) -> String,
    native: bool,
    cx: &mut Context<SkillsPage>,
) -> impl IntoElement {
    let path = view.skills.install_path.clone();
    let overwrite = view.skills.overwrite;
    let error = view.skills.install_error.clone();
    let busy = view.skills.mutation_pending;
    div()
        .id("skills-install-form")
        .role(Role::Form)
        .aria_label(text("skills.install.inlineTitle"))
        .capture_action(cx.listener(|this, action: &Enter, window, cx| {
            if this.submit_on_enter(action, window, cx) {
                install(this, cx);
                cx.stop_propagation();
            }
        }))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(text("skills.install.inlineTitle")),
        )
        .child(
            div()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_2)
                .child(text("skills.install.description")),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .gap_1()
                .child(
                    div().flex_1().child(
                        MonoInput::new(&path, *theme)
                            .size(MonoInputSize::Lg)
                            .id("skill-install-path")
                            .disabled(busy)
                            .aria_label(text("skills.install.path.label")),
                    ),
                )
                .when(native, |this| {
                    this.child(
                        MonoButton::new(
                            "skill-install-browse",
                            text("library.import.picker.choose"),
                        )
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Md)
                        .build(theme, cx)
                        .disabled(busy || view.skills.picking_install)
                        .on_click(cx.listener(
                            |this, _event, _window, cx| {
                                if this.skills.picking_install {
                                    return;
                                }
                                this.skills.picking_install = true;
                                let generation = this.skills.install_generation;
                                spawn_task(
                                    &this.host,
                                    cx,
                                    async move {
                                        rfd::AsyncFileDialog::new()
                                            .pick_folder()
                                            .await
                                            .map(|handle| handle.path().display().to_string())
                                    },
                                    move |this, path, cx| {
                                        if this.skills.install_generation != generation
                                            || !this.skills.installing
                                        {
                                            return;
                                        }
                                        this.skills.picking_install = false;
                                        this.skills.pending_install_path = path;
                                        cx.notify();
                                    },
                                );
                                cx.notify();
                            },
                        )),
                    )
                }),
        )
        .child(
            MonoSwitch::new("skill-install-overwrite", *theme)
                .checked(overwrite)
                .disabled(busy)
                .label(text("skills.install.overwrite"))
                .on_click(cx.listener(|this, checked, _window, cx| {
                    this.skills.overwrite = *checked;
                    cx.notify();
                })),
        )
        .children(error.map(|error| skill_error("skill-install-error", error, theme)))
        .child(
            div()
                .flex_row_dir(cx)
                .gap_2()
                .child(
                    MonoButton::new("skill-install-submit", text("skills.install.submit"))
                        .variant(MonoButtonVariant::Primary)
                        .build(theme, cx)
                        .disabled(busy || view.skills.picking_install)
                        .on_click(cx.listener(|this, _event, _window, cx| install(this, cx))),
                )
                .child(
                    MonoButton::new("skill-install-cancel", text("skills.install.cancel"))
                        .variant(MonoButtonVariant::Ghost)
                        .build(theme, cx)
                        .on_click(cx.listener(|this, _event, window, cx| {
                            this.skills.close_install();
                            this.navigation.focus.focus(window, cx);
                            cx.notify();
                        })),
                ),
        )
        .test_support()
}

fn mutate_skill<T: Send + 'static>(
    view: &mut SkillsPage,
    cx: &mut Context<SkillsPage>,
    work: impl FnOnce(&AppService) -> Result<T, RpcErrorPayload> + Send + 'static,
    apply: impl FnOnce(&mut SkillsPage, Result<T, RpcErrorPayload>, &mut Context<SkillsPage>) + 'static,
) {
    if view.skills.mutation_pending {
        return;
    }
    view.skills.mutation_pending = true;
    let generation = view.skills.generation;
    let app = view.host.services().app(cx);
    crate::settings::blocking_rpc(
        &view.host,
        cx,
        true,
        move || work(&app),
        move |view, result, cx| {
            view.skills.mutation_pending = false;
            let changed = result.is_ok();
            if view.skills.generation == generation {
                apply(view, result, cx);
            }
            if changed {
                view.host.services().bump_ai_catalog(cx);
                reload(view, cx);
            }
            cx.notify();
        },
    );
    cx.notify();
}

fn install(this: &mut SkillsPage, cx: &mut Context<SkillsPage>) {
    if !this.skills.installing || this.skills.picking_install || this.skills.mutation_pending {
        return;
    }
    let source_path = this.skills.install_path.read(cx).value().trim().to_owned();
    if source_path.is_empty() {
        this.skills.install_error = Some(this.host.t("skills.error.invalid-argument", cx));
        cx.notify();
        return;
    }
    let generation = this.skills.install_generation;
    let params = InstallSkillParams {
        source_path,
        overwrite: Some(this.skills.overwrite),
    };
    mutate_skill(
        this,
        cx,
        move |app| app.skills_install(&params),
        move |this, result, cx| {
            if this.skills.install_generation != generation || !this.skills.installing {
                return;
            }
            match result {
                Ok(summary) => {
                    this.navigation.clear_reveal();
                    this.skills.clear_error();
                    this.skills.close_install();
                    this.skills.pending_install_path = Some(String::new());
                    this.skills.selected = Some((summary.source, summary.name));
                    this.skills.show_raw = true;
                    this.skills.remove_armed = false;
                    let message = this.host.t("skills.installed", cx);
                    this.host.services().push_toast(message, ToastTone::Ok, cx);
                }
                Err(error) => this.skills.install_error = Some(error.to_string()),
            }
        },
    );
}

fn skill_error(id: &'static str, error: String, theme: &MonoTheme) -> AlertBanner {
    AlertBanner::new(id, AlertTone::Err, error, "", *theme).compact()
}

fn set_enabled(view: &mut SkillsPage, name: &str, enabled: bool, cx: &mut Context<SkillsPage>) {
    let params = SetSkillEnabledParams {
        name: name.to_owned(),
        enabled,
    };
    mutate_skill(
        view,
        cx,
        move |app| app.skills_set_enabled(&params),
        |view, result, _| match result {
            Ok(_) => view.skills.clear_error(),
            Err(error) => view.skills.error = Some(error.to_string()),
        },
    );
}
