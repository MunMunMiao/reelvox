//! [`MonoAppMenuBar`]: cross-platform `28px` (`rems(1.75)`) horizontal application menu bar.
//!
//! Compiled unconditionally on all operating systems (used in production for Windows & Linux
//! SSD/CSD chrome while macOS uses the native system menu bar, and exercised on all OSes in CI).
//! Built 100% on [`super::MonoButton`] + [`super::AnchoredPopover`] + cascading [`super::MonoMenu`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{
    ElementExt as _, LayoutDirection, LogicalStyledExt as _, Selectable as _, StyledExt as _,
    TestSupportExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Pixels, RenderOnce, Role, SharedString, StyleRefinement, Styled,
    WeakFocusHandle, Window, div, px,
};

use super::anchored_popover::{AnchoredPopover, PopoverAlign, PopoverBackdrop};
use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use super::menu::{MenuInitialSelection, MonoMenu, MonoMenuEntry, MonoSubmenu};
use rv_ui_kit::interaction::{TypeaheadBuffer, TypeaheadOutcome};
use rv_ui_kit::theme::{MonoTheme, metrics};

const DEFAULT_MENU_MIN_W: Pixels = px(200.);
const MENU_POPOVER_OFFSET: Pixels = px(2.);

/// One top-level menu definition (`File`, `Edit`, `View`, `Playback`, `Help`, etc.)
/// inside a [`MonoAppMenuBar`].
pub struct MonoAppMenu {
    id: ElementId,
    label: SharedString,
    min_w: Option<Pixels>,
    items: Vec<MonoMenuEntry>,
}

impl_debug_non_exhaustive!(MonoAppMenu, id, label);

impl MonoAppMenu {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            min_w: Some(DEFAULT_MENU_MIN_W),
            items: Vec::new(),
        }
    }

    builder_setters! {
        opt min_w: Pixels;
    }

    pub fn item(mut self, entry: impl Into<MonoMenuEntry>) -> Self {
        self.items.push(entry.into());
        self
    }

    pub fn items(mut self, entries: impl IntoIterator<Item = MonoMenuEntry>) -> Self {
        self.items.extend(entries);
        self
    }

    pub fn separator(mut self) -> Self {
        self.items.push(MonoMenuEntry::Separator);
        self
    }

    pub fn section_label(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        self.items.push(MonoMenuEntry::SectionLabel {
            id: id.into(),
            label: label.into(),
        });
        self
    }

    pub fn submenu(mut self, submenu: MonoSubmenu) -> Self {
        self.items.push(MonoMenuEntry::Submenu(submenu));
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuBarCloseReason {
    Escape,
    Action,
    Outside,
}

#[derive(Default)]
struct MenuBarState {
    active_ix: Option<usize>,
    roving_ix: usize,
    session: u64,
    initial_selection: Option<MenuInitialSelection>,
    trigger_focuses: Vec<FocusHandle>,
    return_focus: Option<WeakFocusHandle>,
    suppress_next_click_ix: Option<usize>,
    pending_close_reason: Option<MenuBarCloseReason>,
    typeahead: TypeaheadBuffer,
    bar_bottom: Rc<Cell<Option<Pixels>>>,
}

impl MenuBarState {
    fn sync_triggers(&mut self, count: usize, cx: &mut App) {
        while self.trigger_focuses.len() < count {
            self.trigger_focuses.push(cx.focus_handle());
        }
        self.trigger_focuses.truncate(count);
        if count == 0 {
            self.roving_ix = 0;
            self.active_ix = None;
        } else if self.roving_ix >= count {
            self.roving_ix = count - 1;
        }
    }

    fn is_trigger_focus(&self, handle: &FocusHandle) -> bool {
        self.trigger_focuses.iter().any(|h| h == handle)
    }

    fn capture_return_focus_once(&mut self, window: &Window, cx: &App) {
        if self.active_ix.is_none()
            && self.return_focus.is_none()
            && let Some(focused) = window.focused(cx)
            && !self.is_trigger_focus(&focused)
        {
            self.return_focus = Some(focused.downgrade());
        }
    }

    fn open_menu(
        &mut self,
        ix: usize,
        initial: Option<MenuInitialSelection>,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.capture_return_focus_once(window, cx);
        let changed = self.active_ix != Some(ix) || self.initial_selection != initial;
        self.active_ix = Some(ix);
        self.roving_ix = ix;
        self.initial_selection = initial;
        self.pending_close_reason = None;
        if changed {
            self.session = self.session.wrapping_add(1);
        }
        changed
    }

    fn close_menu(
        &mut self,
        reason: MenuBarCloseReason,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(prev_ix) = self.active_ix.take() else {
            return false;
        };
        self.initial_selection = None;
        self.pending_close_reason = None;
        self.roving_ix = prev_ix;
        self.session = self.session.wrapping_add(1);
        self.typeahead.reset();

        match reason {
            MenuBarCloseReason::Escape => {
                if let Some(trigger) = self.trigger_focuses.get(prev_ix).cloned() {
                    window.focus(&trigger, cx);
                }
            }
            MenuBarCloseReason::Action => {
                if let Some(origin) = self.return_focus.take().and_then(|w| w.upgrade()) {
                    window.focus(&origin, cx);
                } else if let Some(trigger) = self.trigger_focuses.get(prev_ix).cloned() {
                    window.focus(&trigger, cx);
                }
            }
            MenuBarCloseReason::Outside => {
                self.return_focus = None;
            }
        }
        true
    }
}

/// `28px` (`rems(1.75)`) horizontal application menu bar (`Role::MenuBar`).
///
/// Centralizes `MenuBarState` (`active_ix`, `roving_ix`, persistent `trigger_focuses`, single
/// `return_focus` capture across `None -> Some(_)` transitions), single roving `tab_stop`,
/// `Left`/`Right`/`Home`/`End`/`Down`/`Up` + [`TypeaheadBuffer`] trigger navigation, `on_mouse_down`
/// press-drag-release, cross-menu arrow handover, and Escape-to-trigger vs item-to-`return_focus`
/// focus restoration.
#[derive(IntoElement)]
pub struct MonoAppMenuBar {
    id: ElementId,
    theme: MonoTheme,
    menus: Vec<MonoAppMenu>,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoAppMenuBar, id);

impl MonoAppMenuBar {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            menus: Vec::new(),
            leading: None,
            trailing: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_el leading;
        opt_el trailing;
    }

    pub fn menu(mut self, menu: MonoAppMenu) -> Self {
        self.menus.push(menu);
        self
    }

    pub fn menus(mut self, menus: impl IntoIterator<Item = MonoAppMenu>) -> Self {
        self.menus.extend(menus);
        self
    }
}

impl_styled!(MonoAppMenuBar);

impl RenderOnce for MonoAppMenuBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let menu_count = self.menus.len();
        let rtl = LayoutDirection::global(cx).is_rtl();
        let labels: Vec<SharedString> = self.menus.iter().map(|m| m.label.clone()).collect();
        let state = window.use_keyed_state(
            SharedString::from(format!("mono-app-menu-bar:{:?}", self.id)),
            cx,
            |_, _| MenuBarState::default(),
        );
        let (active_ix, roving_ix, session, initial_selection, trigger_focuses, bar_bottom_cell) =
            state.update(cx, |s, cx| {
                s.sync_triggers(menu_count, cx);
                (
                    s.active_ix,
                    s.roving_ix,
                    s.session,
                    s.initial_selection,
                    s.trigger_focuses.clone(),
                    Rc::clone(&s.bar_bottom),
                )
            });
        let top_inset = bar_bottom_cell
            .get()
            .unwrap_or_else(|| metrics::MENU_BAR_H.to_pixels(window.rem_size()));
        let parent_view = window.current_view();

        let close_with = Rc::new({
            let state = state.clone();
            move |default_reason: MenuBarCloseReason, window: &mut Window, cx: &mut App| {
                let changed = state.update(cx, |s, cx| {
                    let reason = s.pending_close_reason.take().unwrap_or(default_reason);
                    s.close_menu(reason, window, cx)
                });
                if changed {
                    cx.notify(parent_view);
                }
            }
        });

        let open_at = Rc::new({
            let state = state.clone();
            move |ix: usize,
                  initial: Option<MenuInitialSelection>,
                  window: &mut Window,
                  cx: &mut App| {
                if menu_count == 0 {
                    return;
                }
                let changed = state.update(cx, |s, cx| s.open_menu(ix, initial, window, cx));
                if changed {
                    cx.notify(parent_view);
                }
            }
        });

        let step_bar = Rc::new({
            let state = state.clone();
            move |delta: isize, open_menu: bool, window: &mut Window, cx: &mut App| {
                if menu_count == 0 {
                    return;
                }
                let changed = state.update(cx, |s, cx| {
                    let base = if open_menu {
                        s.active_ix.unwrap_or(s.roving_ix)
                    } else {
                        s.roving_ix
                    };
                    let next = ((base as isize + delta).rem_euclid(menu_count as isize)) as usize;
                    s.roving_ix = next;
                    if open_menu {
                        s.open_menu(next, Some(MenuInitialSelection::First), window, cx)
                    } else {
                        if let Some(trigger) = s.trigger_focuses.get(next).cloned() {
                            window.focus(&trigger, cx);
                        }
                        true
                    }
                });
                if changed {
                    cx.notify(parent_view);
                }
            }
        });

        let mut triggers = Vec::with_capacity(menu_count);
        for (ix, spec) in self.menus.into_iter().enumerate() {
            let is_open = active_ix == Some(ix);
            let bar_has_open = active_ix.is_some();
            let trigger_id = spec.id.clone();
            let trigger_focus = trigger_focuses[ix].clone();
            let host_id = ElementId::Name(SharedString::from(format!("{:?}:popover", spec.id)));
            let surface_id = ElementId::Name(SharedString::from(format!("{:?}:menu", spec.id)));

            let down_state = state.clone();
            let click_state = state.clone();
            let hover_open = Rc::clone(&open_at);
            let close_outside = Rc::clone(&close_with);
            let cancel_menu = state.clone();
            let dismiss_action = Rc::clone(&close_with);
            let menubar_step = Rc::clone(&step_bar);
            let key_open = Rc::clone(&open_at);
            let key_step = Rc::clone(&step_bar);
            let key_state = state.clone();
            let key_labels = labels.clone();

            let button_id = trigger_id.clone();
            let button = MonoButton::new(trigger_id, spec.label.clone())
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .track_focus(&trigger_focus)
                .tab_stop(ix == roving_ix)
                .role(Role::MenuItem)
                .selected(is_open)
                .aria_expanded(is_open)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let changed = down_state.update(cx, |s, cx| {
                        s.suppress_next_click_ix = Some(ix);
                        if s.active_ix == Some(ix) {
                            s.close_menu(MenuBarCloseReason::Escape, window, cx)
                        } else {
                            s.open_menu(ix, None, window, cx)
                        }
                    });
                    if changed {
                        cx.notify(parent_view);
                    }
                })
                .on_click(move |event, window, cx| {
                    let suppressed = click_state.update(cx, |s, _| {
                        if matches!(event, ClickEvent::Mouse(_) | ClickEvent::Touch(_))
                            && s.suppress_next_click_ix == Some(ix)
                        {
                            s.suppress_next_click_ix = None;
                            true
                        } else {
                            s.suppress_next_click_ix = None;
                            false
                        }
                    });
                    if suppressed {
                        return;
                    }
                    let changed = click_state.update(cx, |s, cx| {
                        if s.active_ix == Some(ix) {
                            s.close_menu(MenuBarCloseReason::Escape, window, cx)
                        } else {
                            s.open_menu(ix, Some(MenuInitialSelection::First), window, cx)
                        }
                    });
                    if changed {
                        cx.notify(parent_view);
                    }
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    let prev_delta = if rtl { 1 } else { -1 };
                    let next_delta = if rtl { -1 } else { 1 };
                    match event.keystroke.key.as_str() {
                        "left" => {
                            key_state.update(cx, |s, _| s.typeahead.reset());
                            key_step(prev_delta, bar_has_open, window, cx);
                            cx.stop_propagation();
                        }
                        "right" => {
                            key_state.update(cx, |s, _| s.typeahead.reset());
                            key_step(next_delta, bar_has_open, window, cx);
                            cx.stop_propagation();
                        }
                        "home" => {
                            key_state.update(cx, |s, cx| {
                                s.typeahead.reset();
                                s.roving_ix = 0;
                                if let Some(t) = s.trigger_focuses.first().cloned() {
                                    window.focus(&t, cx);
                                }
                            });
                            cx.notify(parent_view);
                            cx.stop_propagation();
                        }
                        "end" => {
                            if menu_count > 0 {
                                let last = menu_count - 1;
                                key_state.update(cx, |s, cx| {
                                    s.typeahead.reset();
                                    s.roving_ix = last;
                                    if let Some(t) = s.trigger_focuses.get(last).cloned() {
                                        window.focus(&t, cx);
                                    }
                                });
                                cx.notify(parent_view);
                            }
                            cx.stop_propagation();
                        }
                        "down" => {
                            key_state.update(cx, |s, _| s.typeahead.reset());
                            key_open(ix, Some(MenuInitialSelection::First), window, cx);
                            cx.stop_propagation();
                        }
                        "up" => {
                            key_state.update(cx, |s, _| s.typeahead.reset());
                            key_open(ix, Some(MenuInitialSelection::Last), window, cx);
                            cx.stop_propagation();
                        }
                        _ => {
                            let outcome = key_state.update(cx, |s, cx| {
                                let candidates: Vec<Option<&str>> =
                                    key_labels.iter().map(|l| Some(l.as_ref())).collect();
                                let out = s.typeahead.handle_key_in_window(
                                    &event.keystroke,
                                    Some(s.roving_ix),
                                    candidates,
                                    window,
                                    cx,
                                );
                                if let TypeaheadOutcome::Match(target) = out {
                                    s.roving_ix = target;
                                    if let Some(t) = s.trigger_focuses.get(target).cloned() {
                                        window.focus(&t, cx);
                                    }
                                }
                                out
                            });
                            if matches!(
                                outcome,
                                TypeaheadOutcome::Match(_) | TypeaheadOutcome::NoMatch
                            ) {
                                cx.notify(parent_view);
                                cx.stop_propagation();
                            }
                        }
                    }
                });

            let trigger_wrap = div()
                .id((button_id, "hover-wrap"))
                .on_hover(move |hovered, window, cx| {
                    if *hovered && bar_has_open && !is_open {
                        hover_open(ix, None, window, cx);
                    }
                })
                .child(button);

            let mut popover = AnchoredPopover::popup_menu(host_id, trigger_wrap, theme)
                .open(is_open)
                .toggle_on_trigger(false)
                .align(PopoverAlign::Start)
                .offset(MENU_POPOVER_OFFSET)
                .backdrop(PopoverBackdrop::Transparent)
                .backdrop_top_inset(top_inset)
                .close_on_escape(false)
                .close_on_outside_press(true)
                .on_close(move |window, cx| {
                    close_outside(MenuBarCloseReason::Outside, window, cx);
                });

            if is_open {
                let mut dropdown = MonoMenu::new(surface_id, theme)
                    .session(session)
                    .restore_focus_on_dismiss(false)
                    .accessibility_label(spec.label)
                    .items(spec.items)
                    .on_menubar_step(move |delta, window, cx| {
                        menubar_step(delta, true, window, cx);
                    })
                    .on_cancel_dismiss(move |_, cx| {
                        cancel_menu.update(cx, |s, _| {
                            s.pending_close_reason = Some(MenuBarCloseReason::Escape);
                        });
                    })
                    .on_dismiss(move |window, cx| {
                        dismiss_action(MenuBarCloseReason::Action, window, cx);
                    });
                if let Some(initial) = initial_selection {
                    dropdown = dropdown.initial_selection(initial);
                }
                if let Some(min_w) = spec.min_w {
                    dropdown = dropdown.min_w(min_w);
                }
                popover = popover.child(dropdown.into_rendered(window, cx));
            }

            triggers.push(popover.into_any_element());
        }

        div()
            .id(self.id)
            .on_prepaint(move |bounds, _, _| {
                bar_bottom_cell.set(Some(bounds.bottom()));
            })
            .test_support()
            .role(Role::MenuBar)
            .w_full()
            .h(metrics::MENU_BAR_H)
            .px(metrics::SPACE_6)
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_2)
            .bg(theme.bg_chrome)
            .border_b_1()
            .border_color(theme.border)
            .refine_style(&self.style)
            .when_some(self.leading, |el, lead| el.child(lead))
            .children(triggers)
            .when_some(self.trailing, |el, trail| {
                el.child(div().flex_1()).child(trail)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoPopupMenuItem;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Context, MouseMoveEvent, PlatformInput, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct MenuBarHarness {
        theme: MonoTheme,
        picked: Rc<Cell<usize>>,
        outside_focus: FocusHandle,
    }

    impl Render for MenuBarHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let picked = Rc::clone(&self.picked);
            div()
                .id("bar-root")
                .size_full()
                .flex()
                .flex_col()
                .child(
                    MonoAppMenuBar::new("app-menubar", self.theme)
                        .menu(
                            MonoAppMenu::new("menu-file", "File").item(
                                MonoPopupMenuItem::new("file-scan", "Rescan Library", self.theme)
                                    .on_click(move |_, _, _| {
                                        picked.set(picked.get() + 1);
                                    }),
                            ),
                        )
                        .menu(
                            MonoAppMenu::new("menu-view", "View").item(MonoPopupMenuItem::new(
                                "view-zoom",
                                "Reset Zoom",
                                self.theme,
                            )),
                        ),
                )
                .child(
                    MonoButton::new("outside-bar-btn", "Workspace Focus")
                        .build(&self.theme, cx)
                        .track_focus(&self.outside_focus),
                )
        }
    }

    #[gpui_kit::test]
    fn app_menu_bar_is_28px_opens_on_click_and_switches_on_sibling_hover(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let picked = Rc::new(Cell::new(0));
        let picked_ref = Rc::clone(&picked);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(320.))),
            |_, cx| {
                cx.new(|cx| MenuBarHarness {
                    theme,
                    picked: picked_ref,
                    outside_focus: cx.focus_handle(),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bar = window.find("app-menubar");
            assert_eq!(bar.role(), Some(Role::MenuBar));
            assert_eq!(bar.bounds().size.height, px(28.));

            // Click File -> opens File menu.
            window.click("menu-file", cx);
            window.render_frame(cx);
            assert!(window.find("file-scan").visible());

            // Hover View while File is open -> switches immediately to View menu!
            let view_center = window.find("menu-view").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: view_center,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("file-scan").is_none());
            assert!(window.find("view-zoom").visible());

            // Hover back to File and click item -> fires action and closes bar dropdown.
            let file_center = window.find("menu-file").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: file_center,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            window.click("file-scan", cx);
            window.render_frame(cx);
            assert_eq!(picked.get(), 1);
            assert!(window.try_find("file-scan").is_none());
        })
        .expect("verify MonoAppMenuBar");
    }

    #[gpui_kit::test]
    fn app_menu_bar_preserves_return_focus_on_hover_switch_and_handles_keyboard_handover(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let picked = Rc::new(Cell::new(0));
        let picked_ref = Rc::clone(&picked);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(320.))),
            |_, cx| {
                cx.new(|cx| MenuBarHarness {
                    theme,
                    picked: picked_ref,
                    outside_focus: cx.focus_handle(),
                })
            },
        );

        let outside_focus = cx.update(|cx| entity.read(cx).outside_focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            outside_focus.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("outside-bar-btn").focused(), Some(true));

            // Click File, hover-switch to View, then click back to File item -> restores
            // original workspace focus (not File's unmounted popup!).
            window.click("menu-file", cx);
            window.render_frame(cx);
            let view_center = window.find("menu-view").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: view_center,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("view-zoom").visible());

            // Left/Right inside open menu hands over across File <-> View!
            window.press("left", cx);
            window.render_frame(cx);
            assert!(window.find("file-scan").visible());

            // Escape closes back to the active trigger ("menu-file").
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("file-scan").is_none());
            assert_eq!(window.find("menu-file").focused(), Some(true));

            // While focused on bar trigger: Typeahead 'v' focuses "View", Down opens & selects Reset Zoom.
            window.press("v", cx);
            window.render_frame(cx);
            assert_eq!(window.find("menu-view").focused(), Some(true));
            window.press("down", cx);
            window.render_frame(cx);
            assert!(window.find("view-zoom").visible());

            // Left switches to File with First item selected, Enter activates and restores outside_focus!
            window.press("left", cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(picked.get(), 1);
            assert_eq!(window.find("outside-bar-btn").focused(), Some(true));
        })
        .expect("verify MonoAppMenuBar focus & handover");
    }

    #[gpui_kit::test]
    fn app_menu_bar_top_inset_allows_sibling_hover_while_blocking_workspace_clicks_and_scroll(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{ScrollDelta, point};

        struct TopInsetBarHarness {
            theme: MonoTheme,
            ws_clicks: Rc<Cell<usize>>,
            ws_hovers: Rc<Cell<usize>>,
            ws_scrolls: Rc<Cell<usize>>,
        }

        impl Render for TopInsetBarHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let ws_clicks = Rc::clone(&self.ws_clicks);
                let ws_hovers = Rc::clone(&self.ws_hovers);
                let ws_scrolls = Rc::clone(&self.ws_scrolls);
                div()
                    .id("menubar-inset-root")
                    .test_support()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        MonoAppMenuBar::new("inset-menubar", self.theme)
                            .menu(MonoAppMenu::new("inset-file", "File").item(
                                MonoPopupMenuItem::new("inset-file-open", "Open", self.theme),
                            ))
                            .menu(MonoAppMenu::new("inset-view", "View").item(
                                MonoPopupMenuItem::new("inset-view-zoom", "Zoom", self.theme),
                            )),
                    )
                    .child(
                        div()
                            .id("menubar-ws-scroll")
                            .flex_1()
                            .p_8()
                            .on_scroll(move |_, _, _| {
                                ws_scrolls.set(ws_scrolls.get() + 1);
                            })
                            .child(
                                div()
                                    .id("menubar-ws-hover-probe")
                                    .on_hover(move |hovered, _, _| {
                                        if *hovered {
                                            ws_hovers.set(ws_hovers.get() + 1);
                                        }
                                    })
                                    .child(
                                        MonoButton::new("menubar-ws-btn", "Workspace")
                                            .build(&self.theme, cx)
                                            .on_click(move |_, _, _| {
                                                ws_clicks.set(ws_clicks.get() + 1);
                                            }),
                                    ),
                            ),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let ws_clicks = Rc::new(Cell::new(0));
        let ws_hovers = Rc::new(Cell::new(0));
        let ws_scrolls = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(320.))),
            |_, cx| {
                cx.new(|_| TopInsetBarHarness {
                    theme,
                    ws_clicks: Rc::clone(&ws_clicks),
                    ws_hovers: Rc::clone(&ws_hovers),
                    ws_scrolls: Rc::clone(&ws_scrolls),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("inset-file", cx);
            window.render_frame(cx);
            assert!(window.find("inset-file-open").visible());

            // Sibling trigger above top_inset stays directly hoverable.
            let view_center = window.find("inset-view").bounds().center();
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: view_center,
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("inset-view-zoom").visible());

            // Workspace below 28px top_inset is blocked for hover, scroll, and click-through.
            let ws_pos = window.find("menubar-ws-btn").bounds().center();
            window.hover("menubar-ws-btn", cx);
            window.scroll("menubar-ws-btn", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(ws_hovers.get(), 0);
            assert_eq!(ws_scrolls.get(), 0);

            window.click_at("menubar-inset-root", ws_pos, cx);
            window.render_frame(cx);
            assert!(window.try_find("inset-view-zoom").is_none());
            assert_eq!(ws_clicks.get(), 0);
        })
        .expect("verify MenuBar top_inset occlusion");
    }
}
