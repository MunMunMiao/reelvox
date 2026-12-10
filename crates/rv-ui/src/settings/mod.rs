//! Settings dialog: searchable sidebar, breadcrumb header, and application preferences and plugin pages.
//!
//! The active tab stays on [`crate::state::WorkbenchState`]. This view owns the
//! form state, the async bridge into [`rv_app::AppService`], and the modal chrome.

mod about;
mod appearance;
mod chrome;
mod general;
mod header;
mod keyboard;
mod playback;
mod plugin_pages;
mod search_index;
mod search_results;
mod sidebar;

#[cfg(test)]
mod tests;

#[cfg(feature = "test-support")]
pub mod test_support;

use std::cell::Cell;
use std::future::Future;

use crate::plugins::PluginRegistry;
use crate::state::{SettingsTab, WorkbenchState};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt};
use rv_plugin_api::settings::retry_banner;
use rv_ui_kit::components::modal_dialog::ModalDialog;
use rv_ui_kit::components::panel::describe;
use rv_ui_kit::components::{Crumb, MonoBreadcrumb, MonoButton, MonoButtonVariant};
use rv_ui_kit::theme::MonoTheme;

use gpui_kit::component::input::{Enter, Escape, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::slider::SliderEvent;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, EntityInputHandler, FocusHandle, Focusable, IntoElement, ParentElement,
    Render, Role, ScrollHandle, Styled, Subscription, Window, div, px,
};

use chrome::Probe;
use keyboard::{handle_escape, handle_key, handle_search_key};
use search_index::{SearchTarget, SettingsSearchEntry};

pub(super) const TABS: [SettingsTab; 4] = [
    SettingsTab::General,
    SettingsTab::Appearance,
    SettingsTab::Playback,
    SettingsTab::About,
];

/// Settings shell. The active tab is read from [`WorkbenchState::settings_tab`].
pub struct SettingsDialogView {
    state: Entity<WorkbenchState>,
    focus: FocusHandle,
    tab_focus: [FocusHandle; TABS.len()],
    locale_select: Entity<gpui_kit::component::select::SelectState<Vec<general::LocaleChoice>>>,
    return_focus: Option<FocusHandle>,
    search: Entity<InputState>,
    search_query: String,
    search_cursor: usize,
    search_scroll: ScrollHandle,
    search_placeholder: String,
    highlighted_item: Option<String>,
    highlighted_label: Option<String>,
    pending_scroll: Cell<bool>,
    scroll: ScrollHandle,
    session_open: bool,
    session_generation: u64,
    tab_epoch: u64,
    settings_read: Probe<()>,
    pending_sidebar_focus: bool,
    pending_tab_focus: bool,
    last_tab: SettingsTab,
    armed_root: Option<(String, FocusHandle)>,
    playback: playback::PlaybackPane,
    about: about::AboutPane,
    plugin_pages: Vec<plugin_pages::PluginPage>,
    _subs: Vec<Subscription>,
}

impl std::fmt::Debug for SettingsDialogView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SettingsDialogView")
            .finish_non_exhaustive()
    }
}

impl SettingsDialogView {
    /// Build the dialog, its inputs, and the bridges back to the workbench.
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let snapshot = state.read(cx);
        let locale = snapshot.locale();
        let volume = (snapshot.settings().playback.volume.clamp(0.0, 1.0) * 100.0) as f32;
        let session_open = snapshot.settings_open();
        let last_tab = snapshot.settings_tab();
        let search_placeholder = snapshot.t("settings.search.placeholder");
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder.clone()));
        let playback = playback::PlaybackPane::new(volume, cx);
        let locale_select = cx.new(|cx| {
            gpui_kit::component::select::SelectState::new(
                rv_core::SUPPORTED_LOCALES
                    .map(general::locale_choice)
                    .to_vec(),
                Some(gpui_kit::component::IndexPath::new(
                    rv_core::SUPPORTED_LOCALES
                        .iter()
                        .position(|item| *item == locale)
                        .unwrap_or(0),
                )),
                window,
                cx,
            )
        });
        let locale_watch = cx.observe(&locale_select, |_, _, cx| cx.notify());
        let locale_focus = locale_select.read(cx).focus_handle(cx);
        let locale_focus_in = cx.on_focus(&locale_focus, window, |_, _, cx| cx.notify());
        let locale_focus_out = cx.on_blur(&locale_focus, window, |_, _, cx| cx.notify());
        let locale_sub = cx.subscribe(
            &locale_select,
            |this,
             _,
             event: &gpui_kit::component::select::SelectEvent<Vec<general::LocaleChoice>>,
             cx| {
                if let gpui_kit::component::select::SelectEvent::Confirm(Some(locale)) = event {
                    this.state
                        .update(cx, |state, cx| state.set_locale(*locale, cx));
                    cx.notify();
                }
            },
        );

        let search_sub = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                this.search_cursor = 0;
                this.search_scroll.set_offset(gpui_kit::Point::default());
                cx.notify();
            }
        });
        let volume_entity = playback.volume.clone();
        let volume_sub = cx.subscribe(&volume_entity, |this, _slider, event: &SliderEvent, cx| {
            match event {
                SliderEvent::Change(value) => {
                    let volume = f64::from(value.end()).clamp(0.0, 100.0) / 100.0;
                    this.playback.volume_draft = Some(volume);
                    this.state
                        .update(cx, |state, cx| state.preview_volume(volume, cx));
                }
                SliderEvent::Release(value) => {
                    let volume = f64::from(value.end()).clamp(0.0, 100.0) / 100.0;
                    this.playback.volume_draft = None;
                    this.state
                        .update(cx, |state, cx| state.set_volume(volume, cx));
                }
            }
            cx.notify();
        });
        let watch = cx.observe(&state, |this, state, cx| {
            this.sync_session(state.read(cx).settings_open());
            cx.notify();
        });
        let restore_focus = cx.on_focus_lost(window, |view, window, cx| {
            if view.state.read(cx).settings_open()
                && !view.plugin_modal_open(cx)
                && window.focus_lost_restore_target(cx).as_ref() == Some(&view.focus)
            {
                view.focus_tab(window, cx);
            }
        });
        Self {
            state,
            focus: cx.focus_handle(),
            tab_focus: std::array::from_fn(|_| cx.focus_handle()),
            locale_select,
            return_focus: None,
            search,
            search_query: String::new(),
            search_cursor: 0,
            search_scroll: ScrollHandle::new(),
            search_placeholder,
            highlighted_item: None,
            highlighted_label: None,
            pending_scroll: Cell::new(false),
            scroll: ScrollHandle::new(),
            session_open,
            session_generation: 0,
            tab_epoch: 0,
            settings_read: Probe::Idle,
            pending_sidebar_focus: session_open,
            pending_tab_focus: false,
            last_tab,
            armed_root: None,
            playback,
            about: about::AboutPane::new(),
            plugin_pages: Vec::new(),
            _subs: vec![
                search_sub,
                volume_sub,
                watch,
                restore_focus,
                locale_sub,
                locale_watch,
                locale_focus_in,
                locale_focus_out,
            ],
        }
    }

    fn sync_session(&mut self, is_open: bool) {
        if is_open != self.session_open {
            self.session_open = is_open;
            self.reset_session();
            self.pending_sidebar_focus = is_open;
        }
    }

    /// Run `future` on the workbench Tokio runtime and deliver `T` back here.
    pub(super) fn spawn_service<T, F, C>(&self, cx: &mut Context<Self>, future: F, then: C)
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
        C: FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.state.read(cx).tokio_handle().spawn(async move {
            let _ = tx.send(future.await);
        });
        // Poll on the GPUI executor. A raw oneshot wake from Tokio does not
        // reliably unblock the headless test scheduler.
        cx.spawn(async move |this: gpui_kit::WeakEntity<Self>, cx| {
            let mut rx = rx;
            loop {
                match rx.try_recv() {
                    Ok(Some(value)) => {
                        let _ = this.update(cx, |view, cx| then(view, value, cx));
                        break;
                    }
                    Ok(None) => {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(16))
                            .await;
                    }
                    Err(_) => break,
                }
            }
        })
        .detach();
    }

    fn reset_session(&mut self) {
        self.session_generation += 1;
        self.settings_read = Probe::Idle;
        self.reset_transient_state();
        self.playback.seen_limit = None;
        self.playback.volume_draft = None;
        if !matches!(self.playback.cache, Probe::Loading) {
            self.playback.cache = Probe::Idle;
            self.playback.cover = Probe::Idle;
        }
        if !matches!(self.about.info, Probe::Loading) {
            self.about.info = Probe::Idle;
        }
        self.about.seen_level = None;
        if !matches!(self.about.logs, Probe::Loading) {
            self.about.logs = Probe::Idle;
        }
        self.plugin_pages.clear();
    }

    fn reset_transient_state(&mut self) {
        self.tab_epoch = self.tab_epoch.wrapping_add(1);
        self.clear_highlight();
        self.about.exporting = false;
        self.about.export_status = None;
        #[cfg(test)]
        {
            self.about.exported_path = None;
        }
        self.about.open_licence = None;
        self.armed_root = None;
    }

    fn tab_focus(&self, tab: SettingsTab) -> &FocusHandle {
        if let Some(index) = TABS.iter().position(|item| *item == tab) {
            &self.tab_focus[index]
        } else {
            self.plugin_page(tab)
                .map_or(&self.focus, |page| &page.focus)
        }
    }

    fn focus_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_focus(self.last_tab).focus(window, cx);
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        if self.search.read(cx).focus_handle(cx).is_focused(window) {
            Some(self.search.clone())
        } else {
            self.active_plugin_controls()?
                .read(cx)
                .focused_input(window, cx)
        }
    }

    fn reveal_row(&self, scroll: &ScrollHandle, item: &str, index: usize) {
        if self.pending_scroll.get() && self.highlighted_item.as_deref() == Some(item) {
            scroll.scroll_to_item(index);
            self.pending_scroll.set(false);
        }
    }

    /// Reads the stored settings to recover from a failed startup read.
    fn read_settings(&mut self, cx: &mut Context<Self>) {
        let retry = matches!(self.settings_read, Probe::Failed(_));
        self.settings_read = Probe::Loading;
        self.read_settings_once_written(retry, cx);
    }

    /// The read runs once this window's own settings writes have landed, so a change still
    /// being written is never mistaken for a stored value that needs recovering.
    fn read_settings_once_written(&mut self, retry: bool, cx: &mut Context<Self>) {
        let session = self.session_generation;
        if !self.state.read(cx).settings_writes_idle() {
            let view = cx.entity().downgrade();
            self.state.update(cx, |state, cx| {
                state.when_settings_writes_idle(
                    move |cx| {
                        let _ = view.update(cx, |view, cx| {
                            if view.session_open
                                && view.session_generation == session
                                && matches!(view.settings_read, Probe::Loading)
                            {
                                view.read_settings_once_written(retry, cx);
                            }
                        });
                    },
                    cx,
                );
            });
            return;
        }
        let state = self.state.read(cx);
        let baseline = state.settings().clone();
        let app = state.app().clone();
        self.spawn_service(
            cx,
            async move { app.get_settings().map_err(|error| error.to_string()) },
            move |view, result, cx| {
                if view.session_open && view.session_generation == session {
                    let current = view.state.read(cx).settings();
                    if current != &baseline
                        && result.as_ref().is_ok_and(|settings| current != settings)
                    {
                        view.read_settings(cx);
                        return;
                    }
                    match result {
                        Ok(settings) => view.apply_recovered_settings(settings, retry, cx),
                        Err(error) => view.settings_read = Probe::Failed(error),
                    }
                    cx.notify();
                }
            },
        );
    }

    fn apply_recovered_settings(
        &mut self,
        settings: rv_core::AppSettings,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let current = state.settings();
        if current == &settings && !retry {
            self.settings_read = Probe::Ready(());
            return;
        }
        // AppService applies playback side effects for keys present in the patch.
        let patch = rv_core::SettingsPatch {
            locale: (current.locale != settings.locale).then_some(Some(settings.locale)),
            theme: (current.theme != settings.theme).then_some(Some(settings.theme)),
            color_theme: (current.color_theme != settings.color_theme)
                .then_some(Some(settings.color_theme)),
            ui_font_size: (current.ui_font_size != settings.ui_font_size)
                .then_some(Some(settings.ui_font_size)),
            library: (current.library != settings.library).then(|| Some(settings.library.clone())),
            // A failed write can reload persisted settings before applying their audio side effects.
            playback: (retry || current.playback != settings.playback)
                .then_some(Some(settings.playback)),
            startup: (current.startup != settings.startup).then_some(Some(settings.startup)),
            diagnostics: (current.diagnostics != settings.diagnostics)
                .then_some(Some(settings.diagnostics)),
            workspace: (current.workspace != settings.workspace)
                .then(|| Some(settings.workspace.clone())),
        };
        let (reply, result) = futures::channel::oneshot::channel();
        self.state.update(cx, |state, cx| {
            state.patch_settings_and_then(
                patch,
                false,
                move |outcome, _| {
                    let _ = reply.send(outcome);
                },
                cx,
            );
        });
        let session = self.session_generation;
        cx.spawn(async move |this, cx| {
            let Ok(result) = result.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if view.session_open && view.session_generation == session {
                    view.settings_read = result
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            (view.state.read(cx).settings() == &settings)
                                .then_some(())
                                .ok_or_else(|| "Recovered settings could not be applied".to_owned())
                        })
                        .into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_cursor = 0;
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn clear_highlight(&mut self) {
        self.highlighted_item = None;
        self.highlighted_label = None;
        self.pending_scroll.set(false);
    }

    fn leave_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_plugin(self.last_tab, None, window, cx);
        self.reset_transient_state();
        self.last_tab = tab;
        self.scroll.set_offset(gpui_kit::Point::default());
    }

    fn select_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        if tab != self.last_tab {
            self.leave_tab(tab, window, cx);
        } else {
            self.clear_highlight();
        }
        self.state
            .update(cx, |state, cx| state.open_settings(tab, cx));
    }

    fn clear_subview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_plugin(self.last_tab, None, window, cx);
        self.reset_transient_state();
        self.scroll.set_offset(gpui_kit::Point::default());
    }

    fn activate_entry(
        &mut self,
        entry: SettingsSearchEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_tab(entry.section, window, cx);
        match entry.target {
            SearchTarget::Plugin {
                plugin,
                page,
                item_id,
            } => {
                self.navigate_plugin(
                    SettingsTab::Plugin { plugin, page },
                    Some(&item_id),
                    window,
                    cx,
                );
            }
            SearchTarget::Item | SearchTarget::Root(_) => {
                self.highlighted_item = Some(entry.item_id);
                self.highlighted_label = Some(entry.title);
                self.pending_scroll.set(true);
            }
        }
        self.clear_search(window, cx);
        self.focus_tab(window, cx);
    }

    fn render_open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.settings_read, Probe::Idle) {
            self.read_settings(cx);
        }
        if std::mem::take(&mut self.pending_sidebar_focus) {
            self.create_plugin_pages(window, cx);
            self.return_focus = window.focused(cx);
            self.clear_search(window, cx);
            self.focus_tab(window, cx);
        }
        if std::mem::take(&mut self.pending_tab_focus) {
            self.focus_tab(window, cx);
        }
        let placeholder = self.state.read(cx).t("settings.search.placeholder");
        if self.search_placeholder != placeholder {
            self.search_placeholder.clone_from(&placeholder);
            self.search.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
        let (theme, tab, viewport, title) = {
            let snapshot = self.state.read(cx);
            (
                snapshot.mono_theme(),
                snapshot.settings_tab(),
                snapshot.viewport(),
                snapshot.t("settings.title"),
            )
        };
        let (width, height) = dialog_size(viewport);
        let content_bg = theme.bg;
        let state = self.state.clone();
        let query = self.search_query.clone();
        let active_tab = std::rc::Rc::new(Cell::new(None));
        let description = self.state.read(cx).t("settings.description");
        let section_label = format!("{title} · {}", self.state.read(cx).t(section_key(tab, cx)));
        let tab_focus = self.tab_focus(tab).clone();
        let mut page_chrome = self
            .active_plugin_controls()
            .cloned()
            .map_or_else(Default::default, |controls| {
                controls.update(cx, |controls, cx| controls.chrome(width <= 760., cx))
            });
        let nested_open = page_chrome.modal.is_some();
        let dialog = ModalDialog::new("settings-dialog", theme)
            .open(true)
            .topmost(!nested_open)
            .nested_dimmed(nested_open)
            .width(px(width))
            .max_width(gpui_kit::relative(1.0))
            .focus_handle(self.focus.clone())
            .initial_focus(tab_focus)
            .restore_focus_on_close(false)
            .close_on_escape(false)
            .close_on_backdrop_press(true)
            .accessibility_label(section_label)
            .on_close(move |_window, cx| {
                state.update(cx, |state, cx| state.close_settings(cx));
            })
            .on_key_down(cx.listener(|view, event, window, cx| {
                if !view.plugin_modal_open(cx) {
                    handle_key(view, event, window, cx);
                }
            }))
            .h(px(height))
            .p_0()
            .gap_0()
            .flex_row_dir(cx)
            .overflow_hidden()
            .child(
                div()
                    .id("settings-dialog-layout")
                    .test_support()
                    .size_full()
                    .flex_row_dir(cx)
                    .aria_description(description.clone())
                    .a11y_synthetic_children(move |builder| describe(builder, description))
                    .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                        if view.plugin_modal_open(cx) {
                            return;
                        }
                        let composing = view.focused_input(window, cx).is_some_and(|input| {
                            input.update(cx, |input, cx| {
                                input.marked_text_range(window, cx).is_some()
                            })
                        });
                        if !composing {
                            handle_escape(view, window, cx);
                        }
                    }))
                    .capture_action(cx.listener(|view, action: &Enter, window, cx| {
                        if !view.plugin_modal_open(cx) && !action.shift {
                            handle_search_key(view, "enter", window, cx);
                        }
                    }))
                    .capture_action(cx.listener(|view, _: &MoveUp, window, cx| {
                        if !view.plugin_modal_open(cx) {
                            handle_search_key(view, "up", window, cx);
                        }
                    }))
                    .capture_action(cx.listener(|view, _: &MoveDown, window, cx| {
                        if !view.plugin_modal_open(cx) {
                            handle_search_key(view, "down", window, cx);
                        }
                    }))
                    .child(self.sidebar(cx, tab, &theme, &query, active_tab.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .bg(content_bg)
                            .child(self.header(tab, &theme, &title, &mut page_chrome, cx))
                            .when_some(
                                match &self.settings_read {
                                    Probe::Failed(error) => Some(error.clone()),
                                    _ => None,
                                },
                                |body, error| {
                                    body.child(div().px(rv_ui_kit::theme::metrics::SPACE_24).child(
                                        retry_banner(
                                            "settings-read-error",
                                            self.state.read(cx).t("settings.title"),
                                            error,
                                            self.state.read(cx).t("settings.retry"),
                                            &theme,
                                            cx,
                                            cx.listener(|this, _, _, cx| {
                                                this.read_settings(cx);
                                                cx.notify();
                                            }),
                                        ),
                                    ))
                                },
                            )
                            .child(self.content(window, cx, tab, width, active_tab)),
                    ),
            );
        div().child(dialog).children(page_chrome.modal)
    }
}

fn dialog_size(viewport: (f64, f64)) -> (f32, f32) {
    let vw = viewport.0.max(1.0) as f32;
    let vh = viewport.1.max(1.0) as f32;
    // 548px is the narrow floor that still fits the four-label font-size bar (302px at
    // the 16px rem) beside the 216px sidebar without crossing the dialog edge.
    let width = (vw * 0.92).clamp(548.0, 1040.0).min(vw);
    let height = (vh * 0.86).min(700.0);
    (width, height)
}

impl SettingsDialogView {
    fn content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        tab: SettingsTab,
        dialog_width: f32,
        active_tab: std::rc::Rc<Cell<Option<gpui_kit::accesskit::NodeId>>>,
    ) -> impl IntoElement {
        let scrollable = matches!(
            tab,
            SettingsTab::General
                | SettingsTab::Appearance
                | SettingsTab::Playback
                | SettingsTab::About
        );
        let rows = match tab {
            SettingsTab::General => general::render_rows(self, window, cx),
            SettingsTab::Appearance => appearance::render_rows(self, dialog_width, cx),
            SettingsTab::Playback => playback::render_rows(self, window, cx),
            SettingsTab::About => about::render_rows(self, cx),
            SettingsTab::Plugin { .. } => self
                .plugin_page(tab)
                .and_then(|page| page.view.clone())
                .map(|view| view.into_any_element())
                .into_iter()
                .collect(),
        };
        let annotate = move |node: &mut gpui_kit::accesskit::Node| {
            if let Some(id) = active_tab.get() {
                node.set_labelled_by(vec![id]);
            }
            #[cfg(feature = "test-support")]
            test_support::record_settings_accesskit("settings-content-scroll", node.clone());
        };
        div()
            .id("settings-content-scroll")
            .role(Role::TabPanel)
            .accessibility_id(format!("{}-panel", tab_id(tab)))
            .aria_label(self.state.read(cx).t(section_key(tab, cx)))
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex()
            .flex_col()
            .when(scrollable, |this| {
                this.overflow_y_scroll().track_scroll(&self.scroll)
            })
            .when(!scrollable, |this| this.overflow_hidden())
            .children(rows)
            .test_support()
            .map(|element| {
                #[cfg(feature = "test-support")]
                {
                    use gpui_kit::Element;
                    let mut node = gpui_kit::accesskit::Node::new(
                        element
                            .a11y_role()
                            .expect("settings tab panel declares its accessible role"),
                    );
                    element.write_a11y_info(&mut node);
                    annotate(&mut node);
                }
                element
            })
            .a11y_synthetic_children(move |builder| annotate(builder.parent_node()))
    }
}

pub(super) fn section_key(tab: SettingsTab, cx: &App) -> &'static str {
    match tab {
        SettingsTab::General => "settings.section.general",
        SettingsTab::Appearance => "settings.section.appearance",
        SettingsTab::Playback => "settings.section.playback",
        SettingsTab::About => "settings.section.about",
        SettingsTab::Plugin { plugin, page } => PluginRegistry::global(cx)
            .module(plugin)
            .and_then(|module| {
                module
                    .settings_pages()
                    .iter()
                    .find(|entry| entry.id == page)
            })
            .map_or("settings.title", |entry| entry.label_key),
    }
}

pub(super) fn tab_id(tab: SettingsTab) -> String {
    match tab {
        SettingsTab::Plugin { plugin, page } => format!("settings-tab-{plugin}-{page}"),
        _ => format!("settings-tab-{}", tab.as_str()),
    }
}

impl Render for SettingsDialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = self.state.read(cx);
        let tab = snapshot.settings_tab();
        self.sync_session(snapshot.settings_open());
        if !self.session_open {
            if let Some(focus) = self.return_focus.take() {
                focus.focus(window, cx);
            }
            let theme = self.state.read(cx).mono_theme();
            return div()
                .child(div().id("settings-dialog-closed").test_support())
                .child(
                    ModalDialog::new("settings-dialog", theme)
                        .open(false)
                        .restore_focus_on_close(false),
                )
                .into_any_element();
        }
        if tab != self.last_tab {
            self.leave_tab(tab, window, cx);
            self.pending_tab_focus = true;
        }
        self.render_open(window, cx).into_any_element()
    }
}
