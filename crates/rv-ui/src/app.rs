//! Main workbench window and the runtime that opens popouts.

use crate::actions::{CloseWindow, QuitApp, WorklistRemoveSelected};
use crate::dialogs::{ImageViewerWindow, ImportPathDialog, QuitGuardDialog};
use crate::dock::DockZoneView;
#[cfg(any(test, feature = "test-support"))]
use crate::dock::MountedDockViews;
use crate::layout::toast_overlay::ToastOverlay;
use crate::layout::{
    ClearWorklistDialog, CommandCenter, ProjectTabsBar, TopTitlebar, UnifiedFooter,
    WorklistActionsMenu,
};
use crate::library::TrackTableView;
use crate::settings::SettingsDialogView;
use crate::state::{DockLayoutSlice, Modal, WorkbenchState};
use gpui_kit::base::{ElementExt, LogicalStyledExt, TestSupportExt};
use gpui_kit::component::input::{Escape as InputEscape, InputState, TextareaState};
use gpui_kit::prelude::*;
#[cfg(any(test, feature = "test-support"))]
use gpui_kit::{AnyView, WindowId};
use gpui_kit::{
    App, Context, Entity, EntityInputHandler, FocusHandle, Focusable, IntoElement, KeyBinding,
    MouseButton, MouseMoveEvent, NoAction, ParentElement, Render, Subscription, WeakEntity,
    WeakFocusHandle, Window, WindowAppearance, div, px,
};
use rv_core::DockZoneId;
use rv_ui_kit::components::drawer_backdrop;
use rv_ui_kit::components::focus_scope::FocusScope;
use std::time::Duration;

const RIGHT_DRAWER_KEY_CONTEXT: &str = "RightDrawer";

/// The right dock drawer on viewports up to `RIGHT_DRAWER_MAX_WIDTH`.
///
/// Isolating `"right-drawer"` and its `flex_1()` backdrop in its own entity keeps
/// `"workspace-stage"` layout bounds constant during drawer resize drags.
struct RightDrawerView {
    state: Entity<WorkbenchState>,
    dock_layout: Entity<DockLayoutSlice>,
    right: Entity<DockZoneView>,
    stage: WeakEntity<WorkspaceStageView>,
    right_drawer_focus: FocusScope,
    #[cfg(test)]
    drawer_test_input: Option<Entity<TextareaState>>,
}

impl RightDrawerView {
    fn resize_to(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        DockLayoutSlice::route_pointer_resize(&self.dock_layout, event.position, cx);
    }
}

/// Isolated workspace stage with the docks, tabs, and track table.
///
/// Keeping dock panels and the flex center column inside this child view ensures
/// `AppRootView` keeps identical outer layout bounds during dock resize drags so
/// `gpui-fast` splices `AppRootView` without re-rendering root chrome or `UnifiedFooter`.
struct WorkspaceStageView {
    state: Entity<WorkbenchState>,
    dock_layout: Entity<DockLayoutSlice>,
    tabs: Entity<ProjectTabsBar>,
    table: Entity<TrackTableView>,
    left: Entity<DockZoneView>,
    right: Entity<DockZoneView>,
    bottom: Entity<DockZoneView>,
    right_drawer: Entity<RightDrawerView>,
    library_scope: FocusHandle,
    right_drawer_focus: FocusScope,
    root_focus: FocusHandle,
    right_drawer_origin: Option<WeakFocusHandle>,
    right_drawer_visible: bool,
    textareas: Vec<WeakEntity<TextareaState>>,
    inputs: Vec<WeakEntity<InputState>>,
    #[cfg(test)]
    render_count_for_test: usize,
    _textarea_watch: Subscription,
    _input_watch: Subscription,
}

struct WorkspaceStageInit {
    state: Entity<WorkbenchState>,
    dock_layout: Entity<DockLayoutSlice>,
    library_scope: FocusHandle,
    right_drawer_focus: FocusScope,
    root_focus: FocusHandle,
    docks: (
        Entity<DockZoneView>,
        Entity<DockZoneView>,
        Entity<DockZoneView>,
    ),
}

impl WorkspaceStageView {
    fn new(init: WorkspaceStageInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let WorkspaceStageInit {
            state,
            dock_layout,
            library_scope,
            right_drawer_focus,
            root_focus,
            docks: (left, right, bottom),
        } = init;
        let tabs = cx.new(|cx| ProjectTabsBar::new(state.clone(), window, cx));
        let table = cx.new(|cx| TrackTableView::new(state.clone(), window, cx));
        let stage_weak = cx.weak_entity();
        let right_drawer = cx.new(|_| RightDrawerView {
            state: state.clone(),
            dock_layout: dock_layout.clone(),
            right: right.clone(),
            stage: stage_weak,
            right_drawer_focus: right_drawer_focus.clone(),
            #[cfg(test)]
            drawer_test_input: None,
        });
        let _textarea_watch = cx.observe_new::<TextareaState>({
            let main = window.window_handle();
            let stage = cx.weak_entity();
            move |_, window, cx| {
                if window.is_some_and(|window| window.window_handle() == main) {
                    let input = cx.weak_entity();
                    let _ = stage.update(cx, |stage, _| {
                        stage.textareas.retain(|input| input.upgrade().is_some());
                        stage.textareas.push(input);
                    });
                }
            }
        });
        let _input_watch = cx.observe_new::<InputState>({
            let main = window.window_handle();
            let stage = cx.weak_entity();
            move |_, window, cx| {
                if window.is_some_and(|window| window.window_handle() == main) {
                    let input = cx.weak_entity();
                    let _ = stage.update(cx, |stage, _| {
                        stage.inputs.retain(|input| input.upgrade().is_some());
                        stage.inputs.push(input);
                    });
                }
            }
        });
        Self {
            state,
            dock_layout,
            tabs,
            table,
            left,
            right,
            bottom,
            right_drawer,
            library_scope,
            right_drawer_focus,
            root_focus,
            right_drawer_origin: None,
            right_drawer_visible: false,
            textareas: Vec::new(),
            inputs: Vec::new(),
            #[cfg(test)]
            render_count_for_test: 0,
            _textarea_watch,
            _input_watch,
        }
    }

    fn focused_textarea(&self, window: &Window, cx: &App) -> Option<Entity<TextareaState>> {
        self.textareas
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.inputs
            .iter()
            .filter_map(WeakEntity::upgrade)
            .find(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    fn unmark_drawer_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.focused_textarea(window, cx).is_some_and(|input| {
            input.update(cx, |input, cx| {
                if input.marked_text_range(window, cx).is_none() {
                    return false;
                }
                input.unmark_text(window, cx);
                true
            })
        }) || self.focused_input(window, cx).is_some_and(|input| {
            input.update(cx, |input, cx| {
                if input.marked_text_range(window, cx).is_none() {
                    return false;
                }
                input.unmark_text(window, cx);
                true
            })
        })
    }

    fn handle_drawer_escape(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.unmark_drawer_input(window, cx) {
            window.prevent_default();
            return;
        }
        if self.dock_layout.read(cx).pointer_resize_active() {
            self.dock_layout
                .update(cx, |layout, cx| layout.cancel_pointer_resize(cx));
        } else {
            self.state.update(cx, |state, cx| {
                state.set_dock_open(DockZoneId::Right, false, cx)
            });
        }
    }
}

/// Assembles the workbench and keeps the auxiliary views alive.
pub struct AppRootView {
    state: Entity<WorkbenchState>,
    dock_layout: Entity<DockLayoutSlice>,
    #[cfg(any(test, feature = "test-support"))]
    window_id: WindowId,
    #[cfg(any(test, feature = "test-support"))]
    mounted_dock_views: MountedDockViews,
    stage: Entity<WorkspaceStageView>,
    command: Entity<CommandCenter>,
    footer: Entity<UnifiedFooter>,
    import: Entity<ImportPathDialog>,
    quit: Entity<QuitGuardDialog>,
    settings: Entity<SettingsDialogView>,
    viewer: Entity<ImageViewerWindow>,
    toasts: Entity<ToastOverlay>,
    focus: FocusHandle,
    title_locale: rv_core::Locale,
    library_scope: FocusHandle,
    right_drawer_focus: FocusScope,
    #[cfg(test)]
    pub(crate) drawer_test_input: Option<Entity<TextareaState>>,
    #[cfg(test)]
    synced_drawer_test_input: Option<Entity<TextareaState>>,
    #[cfg(test)]
    docks_for_test: (
        Entity<DockZoneView>,
        Entity<DockZoneView>,
        Entity<DockZoneView>,
    ),
    #[cfg(test)]
    pub(crate) render_count_for_test: usize,
    bounds_save_gen: u64,
    _quit_watch: Subscription,
    _appearance_watch: Subscription,
    _bounds_watch: Subscription,
    _display_watch: Subscription,
    _activation_watch: Subscription,
    _window_keys: Subscription,
}

impl std::fmt::Debug for AppRootView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AppRootView")
            .finish_non_exhaustive()
    }
}

impl AppRootView {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        shell_windows(cx).main = Some(window.window_handle());
        let dock_layout = state.read(cx).dock_layout_slice().clone();
        #[cfg(any(test, feature = "test-support"))]
        let mounted_dock_views = state.read(cx).mounted_dock_views.clone();
        let command = cx.new(|cx| CommandCenter::new(state.clone(), window, cx));
        let footer = cx.new(|cx| UnifiedFooter::new(state.clone(), window, cx));
        let import = cx.new(|cx| ImportPathDialog::new(state.clone(), window, cx));
        let quit = cx.new(|cx| QuitGuardDialog::new(state.clone(), window, cx));
        let settings = cx.new(|cx| SettingsDialogView::new(state.clone(), window, cx));
        let viewer = cx.new(|cx| ImageViewerWindow::new(state.clone(), window, cx));
        let toasts = cx.new(|_| ToastOverlay::new(state.clone()));
        let focus = cx.focus_handle();
        let library_scope = cx.focus_handle();
        let right_drawer_focus = FocusScope::new(cx);
        let left = cx.new(|cx| DockZoneView::new(state.clone(), DockZoneId::Left, false, cx));
        let right = cx.new(|cx| DockZoneView::new(state.clone(), DockZoneId::Right, false, cx));
        let bottom = cx.new(|cx| DockZoneView::new(state.clone(), DockZoneId::Bottom, false, cx));
        #[cfg(test)]
        let docks_for_test = (left.clone(), right.clone(), bottom.clone());
        let stage = cx.new(|cx| {
            WorkspaceStageView::new(
                WorkspaceStageInit {
                    state: state.clone(),
                    dock_layout: dock_layout.clone(),
                    library_scope: library_scope.clone(),
                    right_drawer_focus: right_drawer_focus.clone(),
                    root_focus: focus.clone(),
                    docks: (left, right, bottom),
                },
                window,
                cx,
            )
        });
        let title_locale = state.read(cx).locale();
        window.set_window_title(rv_i18n::t(title_locale, "shell.appTitle"));
        focus.focus(window, cx);
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let size = window.viewport_size();
        state.update(cx, |state, cx| {
            state.note_viewport(
                f64::from(size.width.as_f32()),
                f64::from(size.height.as_f32() - crate::menu::IN_WINDOW_MENU_HEIGHT),
            );
            state.set_system_dark(dark, cx);
        });
        let _appearance_watch = cx.observe_window_appearance(window, |this, window, cx| {
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            this.state
                .update(cx, |state, cx| state.set_system_dark(dark, cx));
        });
        let _quit_watch = cx.observe(&state, |this, state, cx| {
            if state.read(cx).auto_quit_on_confirm() && state.read(cx).quit_confirmed() {
                let _ = this;
                close_auxiliary_windows(cx);
                cx.quit();
            }
            cx.notify();
        });
        let _bounds_watch = cx.observe_window_bounds(window, Self::queue_geometry_save);
        let _display_watch = cx.observe_window_display(window, Self::queue_geometry_save);
        let _activation_watch = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.dock_layout
                    .update(cx, |layout, cx| layout.cancel_pointer_resize(cx));
            }
        });
        // Suppress Root's traversal while preserving bindings in deeper input contexts.
        cx.bind_keys([
            KeyBinding::new("tab", NoAction, Some(RIGHT_DRAWER_KEY_CONTEXT)),
            KeyBinding::new("shift-tab", NoAction, Some(RIGHT_DRAWER_KEY_CONTEXT)),
            // Let nested input scopes handle Escape before the drawer's key listener.
            KeyBinding::new("escape", NoAction, Some("RightDrawer > Input > Input")),
        ]);
        let _window_keys = cx.intercept_keystrokes({
            let main = window.window_handle();
            let focus = right_drawer_focus.clone();
            let state = state.clone();
            let dock_layout = dock_layout.clone();
            move |event, window, cx| {
                if window.window_handle() != main || focus.root.contains_focused(window, cx) {
                    return;
                }
                if event.keystroke.key == "escape" && dock_layout.read(cx).pointer_resize_active() {
                    dock_layout.update(cx, |layout, cx| layout.cancel_pointer_resize(cx));
                    cx.stop_propagation();
                    return;
                }
                let state = state.read(cx);
                if state.right_drawer_open() && !state.dialog_open() {
                    focus.root.focus(window, cx);
                    cx.stop_propagation();
                }
            }
        });
        window.on_window_should_close(cx, {
            let state = state.clone();
            move |_window, cx| request_main_window_close(&state, cx)
        });
        Self {
            state,
            dock_layout,
            #[cfg(any(test, feature = "test-support"))]
            window_id: window.window_handle().window_id(),
            #[cfg(any(test, feature = "test-support"))]
            mounted_dock_views,
            stage,
            command,
            footer,
            import,
            quit,
            settings,
            viewer,
            toasts,
            focus,
            title_locale,
            library_scope,
            right_drawer_focus,
            #[cfg(test)]
            drawer_test_input: None,
            #[cfg(test)]
            synced_drawer_test_input: None,
            #[cfg(test)]
            docks_for_test,
            #[cfg(test)]
            render_count_for_test: 0,
            bounds_save_gen: 0,
            _quit_watch,
            _appearance_watch,
            _bounds_watch,
            _display_watch,
            _activation_watch,
            _window_keys,
        }
    }

    #[cfg(test)]
    pub(crate) fn dock_for_test(&self, zone: DockZoneId) -> Entity<DockZoneView> {
        match zone {
            DockZoneId::Left => self.docks_for_test.0.clone(),
            DockZoneId::Right => self.docks_for_test.1.clone(),
            DockZoneId::Bottom => self.docks_for_test.2.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn stage_render_count_for_test(&self, cx: &App) -> usize {
        self.stage.read(cx).render_count_for_test
    }

    #[cfg(test)]
    pub(crate) fn command_for_test(&self) -> Entity<CommandCenter> {
        self.command.clone()
    }

    #[cfg(test)]
    pub(crate) fn footer_for_test(&self) -> Entity<UnifiedFooter> {
        self.footer.clone()
    }

    #[cfg(test)]
    pub(crate) fn table_for_test(&self, cx: &App) -> Entity<TrackTableView> {
        self.stage.read(cx).table.clone()
    }

    fn queue_geometry_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (bounds, display) = capture_window_geometry(window, cx);
        self.bounds_save_gen = self.bounds_save_gen.wrapping_add(1);
        let generation = self.bounds_save_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.bounds_save_gen == generation {
                    this.state.update(cx, |state, cx| {
                        state.save_window_geometry(None, bounds, display, cx)
                    });
                }
            });
        })
        .detach();
    }

    fn resize_to(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        DockLayoutSlice::route_pointer_resize(&self.dock_layout, event.position, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn focused_textarea(&self, window: &Window, cx: &App) -> Option<Entity<TextareaState>> {
        self.stage.read(cx).focused_textarea(window, cx)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.stage.read(cx).focused_input(window, cx)
    }

    /// Returns the mounted plugin view for this tab in this window.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mounted_view_for_test(&self, tab_id: &str) -> Option<AnyView> {
        let view = self
            .mounted_dock_views
            .borrow()
            .get(&(self.window_id, tab_id.to_owned()))?
            .upgrade()?;
        Some(view.as_ref().clone())
    }
}

impl Render for WorkspaceStageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        }
        let snapshot = self.state.read(cx);
        let viewport = snapshot.viewport();
        let center_min = if viewport.0 <= f64::from(rv_core::RIGHT_DRAWER_MAX_WIDTH) {
            rv_core::NARROW_CENTER_WIDTH_MIN
        } else {
            360
        };
        let drawer_open = snapshot.right_drawer_open();
        let right_open = snapshot.workspace().docks.right.open;
        let dialog_open = snapshot.dialog_open();
        if drawer_open != self.right_drawer_visible {
            self.right_drawer_visible = drawer_open;
            if drawer_open {
                self.right_drawer_origin = window
                    .focused(cx)
                    .filter(|_| !self.right_drawer_focus.root.contains_focused(window, cx))
                    .map(|focus| focus.downgrade());
            } else {
                let origin = self.right_drawer_origin.take();
                let scope = &self.right_drawer_focus.root;
                if scope.is_focused(window) || (!right_open && scope.contains_focused(window, cx)) {
                    let fallback = self.root_focus.clone();
                    window.defer(cx, move |window, cx| {
                        origin
                            .and_then(|focus| focus.upgrade())
                            .filter(|focus| focus.is_rendered(window))
                            .unwrap_or(fallback)
                            .focus(window, cx);
                    });
                }
            }
        }
        if drawer_open && !dialog_open && !self.right_drawer_focus.root.contains_focused(window, cx)
        {
            self.right_drawer_focus.root.focus(window, cx);
        }
        div()
            .id("workspace-stage")
            .test_support()
            .relative()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h(px(0.))
            .overflow_hidden()
            .flex()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .flex_row_dir(cx)
                    .child(self.left.clone())
                    .child(
                        div()
                            .id("center-column")
                            .test_support()
                            .flex_1()
                            .min_w(px(center_min as f32))
                            .overflow_hidden()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.tabs.clone())
                            .child(
                                div()
                                    .id("library-scope")
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h(px(rv_core::TABLE_HEIGHT_MIN as f32))
                                    .overflow_hidden()
                                    .track_focus(&self.library_scope)
                                    .child(self.table.clone()),
                            )
                            .child(self.bottom.clone()),
                    )
                    .when(!drawer_open, |this| this.child(self.right.clone())),
            )
            .when(drawer_open, |this| this.child(self.right_drawer.clone()))
    }
}

impl Render for RightDrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.state.read(cx).mono_theme();
        // Keep the same dock zone mounted during live drawer resizing.
        self.right_drawer_focus
            .track(div().id("right-drawer").test_support())
            .key_context(RIGHT_DRAWER_KEY_CONTEXT)
            .absolute()
            .inset_0()
            .flex_row_dir(cx)
            .justify_flex_end()
            .occlude()
            .on_mouse_move(cx.listener(Self::resize_to))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                // The input's Escape action can unmark text and then propagate the same key.
                if !this.state.read(cx).dialog_open()
                    && this
                        .stage
                        .update(cx, |stage, cx| stage.unmark_drawer_input(window, cx))
                        .unwrap_or(false)
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if window.default_prevented() || this.state.read(cx).dialog_open() {
                        return;
                    }
                    if event.keystroke.key == "escape" {
                        let _ = this.stage.update(cx, |stage, cx| {
                            stage.handle_drawer_escape(window, cx);
                        });
                        cx.stop_propagation();
                    } else {
                        this.right_drawer_focus
                            .trap_tab(&event.keystroke, window, cx);
                    }
                }),
            )
            .map(|this| {
                #[cfg(test)]
                let this = this.when_some(self.drawer_test_input.as_ref(), |this, input| {
                    this.child(
                        gpui_kit::component::input::Textarea::new(input)
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(90.)),
                    )
                });
                this
            })
            .child(drawer_backdrop("right-drawer-backdrop", &theme, {
                let state = self.state.clone();
                move |_, cx| {
                    state.update(cx, |state, cx| {
                        state.set_dock_open(DockZoneId::Right, false, cx)
                    });
                }
            }))
            .child(self.right.clone())
    }
}

impl Render for AppRootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
            if self.synced_drawer_test_input != self.drawer_test_input {
                self.synced_drawer_test_input = self.drawer_test_input.clone();
                let next = self.drawer_test_input.clone();
                self.stage.update(cx, |stage, cx| {
                    stage.right_drawer.update(cx, |drawer, cx| {
                        drawer.drawer_test_input = next;
                        cx.notify();
                    });
                });
            }
        }
        let (locale, theme, settings_allowed, has_toasts) = {
            let snapshot = self.state.read(cx);
            (
                snapshot.locale(),
                snapshot.mono_theme(),
                snapshot.allows_modal(Modal::Settings),
                !snapshot.toasts().is_empty(),
            )
        };
        if self.title_locale != locale {
            self.title_locale = locale;
            window.set_window_title(rv_i18n::t(locale, "shell.appTitle"));
        }
        div()
            .id("app-root")
            .test_support()
            .on_prepaint({
                let state = self.state.clone();
                move |bounds, window, cx| {
                    if cx.global::<ShellWindows>().main != Some(window.window_handle()) {
                        return;
                    }
                    let width = f64::from(bounds.size.width.as_f32());
                    let height =
                        f64::from(bounds.size.height.as_f32() - crate::menu::IN_WINDOW_MENU_HEIGHT);
                    if width > 0.0 && height > 0.0 && state.read(cx).viewport() != (width, height) {
                        let state = state.clone();
                        window.defer(cx, move |_, cx| {
                            state.update(cx, |state, cx| {
                                state.note_viewport_and_sync(width, height, cx);
                            });
                        });
                    }
                }
            })
            .key_context("Workbench")
            .track_focus(&self.focus)
            .role(gpui_kit::Role::Application)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .on_action(cx.listener(|this, _: &QuitApp, _window, cx| {
                cx.stop_propagation();
                let allow = this.state.update(cx, |state, cx| state.request_quit(cx));
                if allow && this.state.read(cx).auto_quit_on_confirm() {
                    close_auxiliary_windows(cx);
                    cx.quit();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, _window, cx| {
                let allow = this
                    .state
                    .update(cx, |state, cx| state.handle_close_window(cx));
                if allow && this.state.read(cx).auto_quit_on_confirm() {
                    close_auxiliary_windows(cx);
                    cx.quit();
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &WorklistRemoveSelected, window, cx| {
                let state = this.state.read(cx);
                let dialog_open = state.dialog_open();
                if dialog_open || state.right_drawer_open() {
                    if !dialog_open && !this.right_drawer_focus.root.contains_focused(window, cx) {
                        this.right_drawer_focus.root.focus(window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(Self::resize_to))
            .capture_any_mouse_up(cx.listener(
                |this, event: &gpui_kit::MouseUpEvent, _window, cx| {
                    if event.button == MouseButton::Left
                        && this.dock_layout.read(cx).pointer_resize_active()
                    {
                        this.state
                            .update(cx, |state, cx| state.end_pointer_resize(cx));
                    }
                },
            ))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    if this.dock_layout.read(cx).pointer_resize_active() {
                        this.state
                            .update(cx, |state, cx| state.end_pointer_resize(cx));
                    }
                }),
            )
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key != "space"
                        || event.keystroke.modifiers.modified()
                        || event.is_held
                        || window.default_prevented()
                    {
                        return;
                    }
                    // The table holds programmatic focus. Its Tab stops own their own keyboard activation.
                    let table_has_focus = this.library_scope.contains_focused(window, cx)
                        && window.focused(cx).is_some_and(|focus| !focus.tab_stop);
                    if this.focus.is_focused(window) || table_has_focus {
                        this.state
                            .update(cx, |state, cx| state.toggle_spacebar_playback(cx));
                        cx.stop_propagation();
                    }
                }),
            )
            .map(|this| {
                #[cfg(not(target_os = "macos"))]
                let this = this.child(crate::menu::in_window_menu(window, cx));
                this
            })
            .child(TopTitlebar::new(self.state.clone()))
            .child(self.stage.clone())
            .child(self.footer.clone())
            .child(self.command.clone())
            .child(WorklistActionsMenu::new(self.state.clone()))
            .child(ClearWorklistDialog::new(self.state.clone()))
            .child(self.import.clone())
            .when(settings_allowed, |this| this.child(self.settings.clone()))
            .child(self.viewer.clone())
            .child(crate::state::dirty_tab_close_dialog(self.state.clone(), cx))
            .child(self.quit.clone())
            .when(has_toasts, |this| this.child(self.toasts.clone()))
    }
}

mod windows;
pub use windows::{
    GpuiShellRuntime, SharedApp, active_image_viewer, active_popout_id, close_auxiliary_windows,
    focus_main_window, image_viewer_window_tracked, note_image_viewer_user_close,
    note_popout_user_close, open_popout_window, popout_window_tracked, reconcile_shell_windows,
};
pub(crate) use windows::{
    SavedDisplay, WindowDisplayRecord, capture_window_geometry, is_image_viewer_window,
    main_window, request_main_window_close,
};
use windows::{ShellWindows, shell_windows};
#[cfg(test)]
pub(crate) use windows::{
    clamp_to_display, fail_next_auxiliary_open_for_test, image_viewer_window_bounds,
    popout_bounds_for, popout_open_geometry, shell_window_options, viewer_display_for_test,
};
