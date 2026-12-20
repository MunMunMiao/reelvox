//! Root workbench window, auxiliary window tracking, and Welcome / Canvas route switch.

mod windows;

use std::time::Duration;

#[cfg(test)]
use gpui_kit::App;
#[cfg(any(test, feature = "test-support"))]
use gpui_kit::WindowId;
use gpui_kit::base::{ElementExt as _, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, KeyBinding, MouseButton, MouseMoveEvent,
    NoAction, ParentElement, Render, Styled, Subscription, Window, WindowAppearance, div,
};

use crate::actions::{CloseWindow, QuitApp};
use crate::canvas::{CanvasLayoutSlice, CanvasStageView};
use crate::dialogs::{ImageViewerWindow, ImportPathDialog, QuitGuardDialog};
use crate::layout::{CommandCenter, StatusFooter, ToastOverlay, TopTitlebar};
use crate::settings::SettingsDialogView;
use crate::state::{Modal, WorkbenchState};
use crate::welcome::WelcomeWalkthroughView;

#[cfg(test)]
pub(crate) use windows::fail_next_auxiliary_open_for_test;
#[cfg(any(test, feature = "test-support"))]
pub(crate) use windows::open_tool_window_sync_for_test;
use windows::shell_windows;
#[cfg(test)]
pub(crate) use windows::viewer_display_for_test;
pub use windows::{
    GpuiShellRuntime, active_image_viewer, active_tool_window_id, close_auxiliary_windows,
    focus_main_window, image_viewer_window_tracked, main_window_close_quits_app,
    note_image_viewer_user_close, open_tool_window, reconcile_shell_windows, tool_window_tracked,
};
pub(crate) use windows::{
    SavedDisplay, WindowDisplayRecord, capture_window_geometry, is_image_viewer_window,
    is_tool_window_handle, main_window, request_close_active_tool_window,
    request_main_window_close, request_main_window_close_for_platform,
};
#[cfg(test)]
pub(crate) use windows::{image_viewer_window_bounds, shell_window_options};

use std::rc::Rc;
#[cfg(any(test, feature = "test-support"))]
use std::{cell::RefCell, collections::HashMap};

struct DirtyTabCloseOverlay {
    state: Entity<WorkbenchState>,
    last_key: (
        Option<(usize, bool, bool)>,
        bool,
        rv_core::Locale,
        rv_ui_kit::theme::MonoTheme,
    ),
    _sub: Subscription,
}

impl DirtyTabCloseOverlay {
    fn key(
        state: &WorkbenchState,
    ) -> (
        Option<(usize, bool, bool)>,
        bool,
        rv_core::Locale,
        rv_ui_kit::theme::MonoTheme,
    ) {
        (
            state.pending_tab_close_key(),
            state.allows_modal(Modal::CloseDirtyTab),
            state.locale(),
            state.mono_theme(),
        )
    }

    fn new(state: Entity<WorkbenchState>, cx: &mut Context<Self>) -> Self {
        let last_key = Self::key(state.read(cx));
        let _sub = cx.observe(&state, |this, state, cx| {
            let next = Self::key(state.read(cx));
            if this.last_key != next {
                this.last_key = next;
                cx.notify();
            }
        });
        Self {
            state,
            last_key,
            _sub,
        }
    }
}

impl Render for DirtyTabCloseOverlay {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::state::dirty_tab_close_dialog(self.state.clone(), cx)
    }
}

#[derive(Clone, PartialEq)]
struct RootRenderKey {
    locale: rv_core::Locale,
    theme: rv_ui_kit::theme::MonoTheme,
    settings_allowed: bool,
    has_toasts: bool,
    is_welcome: bool,
    show_menu_bar: bool,
}

impl RootRenderKey {
    fn from_state(state: &WorkbenchState) -> Self {
        Self {
            locale: state.locale(),
            theme: state.mono_theme(),
            settings_allowed: state.allows_modal(Modal::Settings),
            has_toasts: state.has_toasts(),
            is_welcome: state.is_welcome_active(),
            show_menu_bar: state.app().app_capabilities().uses_in_window_menu_bar(),
        }
    }
}

/// Main window content root: mounts `WelcomeWalkthroughView` or `TopTitlebar` + `CanvasStageView`.
pub struct AppRootView {
    state: Entity<WorkbenchState>,
    canvas_layout: Entity<CanvasLayoutSlice>,
    #[cfg(any(test, feature = "test-support"))]
    window_id: WindowId,
    #[cfg(any(test, feature = "test-support"))]
    live_tab_views: Rc<RefCell<HashMap<(WindowId, String), gpui_kit::AnyWeakView>>>,
    titlebar: Entity<TopTitlebar>,
    status_footer: Entity<StatusFooter>,
    stage: Entity<CanvasStageView>,
    welcome: Entity<WelcomeWalkthroughView>,
    command: Entity<CommandCenter>,
    import: Entity<ImportPathDialog>,
    quit: Entity<QuitGuardDialog>,
    settings: Entity<SettingsDialogView>,
    viewer: Entity<ImageViewerWindow>,
    dirty_close: Entity<DirtyTabCloseOverlay>,
    toasts: Entity<ToastOverlay>,
    focus: FocusHandle,
    title_locale: rv_core::Locale,
    last_render_key: RootRenderKey,
    last_prepaint_viewport: Rc<std::cell::Cell<(f64, f64)>>,
    #[cfg(test)]
    pub(crate) render_count_for_test: usize,
    bounds_save_gen: u64,
    _quit_watch: Subscription,
    _appearance_watch: Subscription,
    _bounds_watch: Subscription,
    _display_watch: Subscription,
    _activation_watch: Subscription,
    _window_keys: Subscription,
    _close_watch: Subscription,
}

crate::impl_debug_non_exhaustive!(AppRootView);

impl AppRootView {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        shell_windows(cx).main = Some(window.window_handle());
        let canvas_layout = state.read(cx).canvas_layout().clone();
        #[cfg(any(test, feature = "test-support"))]
        let live_tab_views = state.read(cx).tab_runtime.live_views_for_test.clone();
        let titlebar = cx.new(|cx| TopTitlebar::new(state.clone(), cx));
        let status_footer = cx.new(|cx| StatusFooter::new(state.clone(), cx));
        let stage = cx.new(|cx| CanvasStageView::new(state.clone(), canvas_layout.clone(), cx));
        let welcome = cx.new(|cx| WelcomeWalkthroughView::new(state.clone(), cx));
        let command = cx.new(|cx| CommandCenter::new(state.clone(), window, cx));
        let import = cx.new(|cx| ImportPathDialog::new(state.clone(), window, cx));
        let quit = cx.new(|cx| QuitGuardDialog::new(state.clone(), window, cx));
        let settings = cx.new(|cx| SettingsDialogView::new(state.clone(), window, cx));
        let viewer = cx.new(|cx| ImageViewerWindow::new(state.clone(), window, cx));
        let dirty_close = cx.new(|cx| DirtyTabCloseOverlay::new(state.clone(), cx));
        let toasts = cx.new(|_| ToastOverlay::new(state.clone()));
        let focus = cx.focus_handle();

        let title_locale = state.read(cx).locale();
        window.set_window_title(rv_i18n::t(title_locale, "shell.appTitle"));
        focus.focus(window, cx);
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let size = window.viewport_size();
        let initial_viewport = state.update(cx, |state, cx| {
            let menu_h = state.in_window_menu_height();
            let vp = (
                f64::from(size.width.as_f32()),
                f64::from(size.height.as_f32() - menu_h),
            );
            state.note_viewport(vp.0, vp.1);
            state.set_system_dark(dark, cx);
            vp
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
            let (should_quit, next) = {
                let snapshot = state.read(cx);
                (
                    snapshot.auto_quit_on_confirm() && snapshot.quit_confirmed(),
                    RootRenderKey::from_state(snapshot),
                )
            };
            if should_quit {
                let _ = this;
                close_auxiliary_windows(cx);
                cx.quit();
            }
            if this.last_render_key != next {
                this.last_render_key = next;
                cx.notify();
            }
        });
        let _bounds_watch = cx.observe_window_bounds(window, Self::queue_geometry_save);
        let _display_watch = cx.observe_window_display(window, Self::queue_geometry_save);
        let _activation_watch = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                CanvasLayoutSlice::cancel_interaction(&this.canvas_layout, cx);
            }
        });
        cx.bind_keys([
            KeyBinding::new("tab", NoAction, Some("CanvasStage")),
            KeyBinding::new("shift-tab", NoAction, Some("CanvasStage")),
        ]);
        let _window_keys = cx.intercept_keystrokes({
            let main = window.window_handle();
            let canvas_layout = canvas_layout.clone();
            move |event, window, cx| {
                if window.window_handle() != main {
                    return;
                }
                if event.keystroke.key == "escape" && canvas_layout.read(cx).active_interaction() {
                    CanvasLayoutSlice::cancel_interaction(&canvas_layout, cx);
                    cx.stop_propagation();
                }
            }
        });
        let window_id = window.window_handle().window_id();
        let _close_watch = cx.on_window_closed({
            let state = state.downgrade();
            move |cx, closed| {
                if closed == window_id {
                    let windows = shell_windows(cx);
                    if windows
                        .main
                        .is_some_and(|handle| handle.window_id() == closed)
                    {
                        windows.main = None;
                    }
                    let _ = state.update(cx, |state, _| state.purge_window_views(closed));
                }
            }
        });
        window.on_window_should_close(cx, {
            let state = state.clone();
            move |_window, cx| request_main_window_close(&state, cx)
        });

        let initial_render_key = RootRenderKey::from_state(state.read(cx));

        Self {
            state,
            canvas_layout,
            #[cfg(any(test, feature = "test-support"))]
            window_id,
            #[cfg(any(test, feature = "test-support"))]
            live_tab_views,
            titlebar,
            status_footer,
            stage,
            welcome,
            command,
            import,
            quit,
            settings,
            viewer,
            dirty_close,
            toasts,
            focus,
            title_locale,
            last_render_key: initial_render_key,
            last_prepaint_viewport: Rc::new(std::cell::Cell::new(initial_viewport)),
            #[cfg(test)]
            render_count_for_test: 0,
            bounds_save_gen: 0,
            _quit_watch,
            _appearance_watch,
            _bounds_watch,
            _display_watch,
            _activation_watch,
            _window_keys,
            _close_watch,
        }
    }

    #[cfg(test)]
    pub(crate) fn stage_render_count_for_test(&self, cx: &App) -> usize {
        self.stage.read(cx).read_stage_renders(cx)
    }

    #[cfg(test)]
    pub(crate) fn titlebar_for_test(&self) -> &Entity<TopTitlebar> {
        &self.titlebar
    }

    #[cfg(test)]
    pub(crate) fn command_for_test(&self) -> Entity<CommandCenter> {
        self.command.clone()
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

    fn route_canvas_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        CanvasLayoutSlice::route_pointer_move(&self.canvas_layout, event.position, cx);
    }

    /// Returns the mounted plugin view for this tab in this window.
    #[cfg(any(test, feature = "test-support"))]
    pub fn mounted_view_for_test(&self, tab_id: &str) -> Option<gpui_kit::AnyView> {
        self.live_tab_views
            .borrow()
            .get(&(self.window_id, tab_id.to_owned()))?
            .upgrade()
    }
}

impl Render for AppRootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test = self.render_count_for_test.saturating_add(1);
        }
        let RootRenderKey {
            locale,
            theme,
            settings_allowed,
            has_toasts,
            is_welcome,
            show_menu_bar,
        } = self.last_render_key.clone();
        if self.title_locale != locale {
            self.title_locale = locale;
            window.set_window_title(rv_i18n::t(locale, "shell.appTitle"));
        }

        let main_content: AnyElement = if is_welcome {
            self.welcome.clone().into_any_element()
        } else {
            self.stage.clone().into_any_element()
        };

        let prepaint_state = self.state.clone();
        let last_prepaint_vp = Rc::clone(&self.last_prepaint_viewport);
        let menu_h = if show_menu_bar {
            crate::menu::IN_WINDOW_MENU_BAR_HEIGHT_PX
        } else {
            0.0
        };

        div()
            .id("app-root")
            .test_support()
            .key_context("Workbench")
            .track_focus(&self.focus)
            .role(gpui_kit::Role::Application)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .on_prepaint(move |bounds, window, cx| {
                let width = f64::from(bounds.size.width.as_f32());
                let height = f64::from(bounds.size.height.as_f32() - menu_h);
                if width > 0.0 && height > 0.0 && last_prepaint_vp.get() != (width, height) {
                    last_prepaint_vp.set((width, height));
                    let state = prepaint_state.clone();
                    window.defer(cx, move |window, cx| {
                        let is_main = cx
                            .try_global::<windows::ShellWindows>()
                            .is_some_and(|w| w.main == Some(window.window_handle()));
                        if is_main {
                            state.update(cx, |state, cx| {
                                state.note_viewport_and_sync(width, height, cx);
                            });
                        }
                    });
                }
            })
            .on_action(cx.listener(|this, _: &QuitApp, _window, cx| {
                cx.stop_propagation();
                let allow = this.state.update(cx, |state, cx| state.request_quit(cx));
                if allow && this.state.read(cx).auto_quit_on_confirm() {
                    close_auxiliary_windows(cx);
                    cx.quit();
                }
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                cx.stop_propagation();
                if request_main_window_close(&this.state, cx) {
                    window.remove_window();
                }
            }))
            .on_mouse_move(cx.listener(Self::route_canvas_pointer_move))
            .capture_any_mouse_up(cx.listener(
                |this, event: &gpui_kit::MouseUpEvent, _window, cx| {
                    if event.button == MouseButton::Left
                        && this.canvas_layout.read(cx).active_interaction()
                    {
                        CanvasLayoutSlice::finish_interaction(&this.canvas_layout, &this.state, cx);
                    }
                },
            ))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    if this.canvas_layout.read(cx).active_interaction() {
                        CanvasLayoutSlice::finish_interaction(&this.canvas_layout, &this.state, cx);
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
                    let focus_is_text_or_button =
                        window.focused(cx).is_some_and(|focus| focus.tab_stop);
                    if !focus_is_text_or_button {
                        this.state
                            .update(cx, |state, cx| state.toggle_spacebar_playback(cx));
                        cx.stop_propagation();
                    }
                }),
            )
            .when(show_menu_bar, |this| {
                this.child(crate::menu::in_window_menu(&self.state, window, cx))
            })
            .child(self.titlebar.clone())
            .child(main_content)
            .when(!is_welcome, |this| this.child(self.status_footer.clone()))
            .when(!is_welcome, |this| this.child(self.command.clone()))
            .child(self.import.clone())
            .when(settings_allowed, |this| this.child(self.settings.clone()))
            .child(self.viewer.clone())
            .child(self.dirty_close.clone())
            .child(self.quit.clone())
            .when(has_toasts, |this| this.child(self.toasts.clone()))
    }
}
