//! Point-anchored overlay menu host built on `deferred`
//! + `anchored()` + `POPUP_PRIORITY`.
//!
//! Replaces hand-rolled `deferred(anchored()...)` blocks across library context
//! menus, header column menus, dock tab menus, and project worklist menus while
//! supporting both custom menu surfaces (`MonoMenuRow`) and
//! `gpui_kit::component::menu::PopupMenu`.

use super::focus_scope::FocusScope;
use super::overlay_layer::{BackgroundOverlayGate, BackgroundPopoverToken, OverlayLayerRegistry};
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    DeferredPopover, GlobalState, LayoutDirection, LogicalStyledExt, POPUP_PRIORITY,
    StyledExt as _, TestSupportExt, logical_anchor,
};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, Empty, Entity, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Pixels, Point, RenderOnce, Role, ScrollHandle, SharedString,
    StyleRefinement, Styled, WeakFocusHandle, Window, anchored, deferred, div, px,
};
use std::rc::Rc;

type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type KeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

struct ContextPopupState {
    scope: FocusScope,
    origin: Option<WeakFocusHandle>,
    was_open: bool,
    deferred_token: Option<DeferredPopover>,
    bg_token: Option<BackgroundPopoverToken>,
}

/// Point-anchored overlay host rendered at `POPUP_PRIORITY` with viewport margin
/// clamping, RTL logical anchor mirroring, occlusion, and outside/Escape dismiss.
#[derive(IntoElement)]
pub struct ContextPopup {
    id: ElementId,
    position: Point<Pixels>,
    theme: MonoTheme,
    open: bool,
    anchor: Anchor,
    margin: Pixels,
    surface: bool,
    role: Option<Role>,
    accessibility_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    initial_focus: Option<FocusHandle>,
    auto_focus: bool,
    trap_tab: Option<bool>,
    restore_focus_on_close: bool,
    close_on_escape: bool,
    close_on_outside_press: bool,
    max_height: Option<Pixels>,
    scroll_handle: Option<ScrollHandle>,
    popup_menu: Option<Entity<PopupMenu>>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_close: Option<CloseCallback>,
    on_key_down: Option<KeyCallback>,
}

impl std::fmt::Debug for ContextPopup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ContextPopup")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl ContextPopup {
    /// Creates a point-anchored context menu host (`surface = true`, `Role::Menu`).
    pub fn new(id: impl Into<ElementId>, position: Point<Pixels>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            position,
            theme,
            open: true,
            anchor: Anchor::TopLeft,
            margin: metrics::SPACE_8,
            surface: true,
            role: Some(Role::Menu),
            accessibility_label: None,
            focus_handle: None,
            initial_focus: None,
            auto_focus: true,
            trap_tab: None,
            restore_focus_on_close: true,
            close_on_escape: true,
            close_on_outside_press: true,
            max_height: None,
            scroll_handle: None,
            popup_menu: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
            on_close: None,
            on_key_down: None,
        }
    }

    /// Creates an unchromed deferred host around a `gpui_kit::component::menu::PopupMenu`.
    ///
    /// `PopupMenu` already owns its inner surface, focus handle, and `DismissEvent`.
    pub fn popup_menu(
        id: impl Into<ElementId>,
        position: Point<Pixels>,
        menu: Entity<PopupMenu>,
        theme: MonoTheme,
    ) -> Self {
        Self::new(id, position, theme)
            .surface(false)
            .role(None)
            .auto_focus(false)
            .with_popup_menu(menu)
    }

    fn with_popup_menu(mut self, menu: Entity<PopupMenu>) -> Self {
        self.popup_menu = Some(menu);
        self
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Logical anchor corner before RTL mirroring (`Anchor::TopLeft` mirrors to `TopRight` in RTL).
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin;
        self
    }

    /// Paints the menu panel chrome (`bg_elev`, `border_strong`, `radius_lg`, shadow).
    /// Disable (`false`) for multi-column submenu layers or `PopupMenu` wrappers.
    pub fn surface(mut self, surface: bool) -> Self {
        self.surface = surface;
        self
    }

    pub fn role(mut self, role: impl Into<Option<Role>>) -> Self {
        self.role = role.into();
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    pub fn initial_focus(mut self, handle: FocusHandle) -> Self {
        self.initial_focus = Some(handle);
        self
    }

    pub fn auto_focus(mut self, auto_focus: bool) -> Self {
        self.auto_focus = auto_focus;
        self
    }

    pub fn trap_tab(mut self, trap_tab: bool) -> Self {
        self.trap_tab = Some(trap_tab);
        self
    }

    pub fn restore_focus_on_close(mut self, restore: bool) -> Self {
        self.restore_focus_on_close = restore;
        self
    }

    pub fn close_on_escape(mut self, allow: bool) -> Self {
        self.close_on_escape = allow;
        self
    }

    pub fn close_on_outside_press(mut self, allow: bool) -> Self {
        self.close_on_outside_press = allow;
        self
    }

    pub fn max_height(mut self, max_height: Pixels) -> Self {
        self.max_height = Some(max_height);
        self
    }

    pub fn scroll_handle(mut self, handle: ScrollHandle) -> Self {
        self.scroll_handle = Some(handle);
        self
    }

    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Rc::new(handler));
        self
    }
}

impl Styled for ContextPopup {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for ContextPopup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ContextPopup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let in_modal = OverlayLayerRegistry::is_inside_modal_scope(cx);
        let occluded = !in_modal && OverlayLayerRegistry::has_active_modal(window, cx);
        let has_popup_menu = self.popup_menu.is_some();
        let manage_focus = !has_popup_menu && (self.auto_focus || self.focus_handle.is_some());
        let auto_focus = !has_popup_menu && self.auto_focus;
        let restore_focus_on_close = self.restore_focus_on_close;
        let custom_focus = self.focus_handle.clone();
        let initial_focus = self.initial_focus.clone();
        let open = self.open;

        let keyed_state = window.use_keyed_state(
            SharedString::from(format!("context-popup:{:?}", self.id)),
            cx,
            |_, cx| ContextPopupState {
                scope: FocusScope::new(cx),
                origin: None,
                was_open: false,
                deferred_token: None,
                bg_token: None,
            },
        );
        let scope = keyed_state.update(cx, |state, cx| {
            let scope = custom_focus
                .clone()
                .map(|root| FocusScope { root })
                .unwrap_or_else(|| state.scope.clone());

            if occluded {
                state.origin = None;
            }
            if open && !occluded {
                if state.deferred_token.is_none() && cx.has_global::<GlobalState>() {
                    state.deferred_token = Some(GlobalState::register_deferred_popover(cx));
                }
            } else {
                state.deferred_token = None;
                state.bg_token = None;
            }

            if open && !occluded && !state.was_open && auto_focus {
                state.origin = window.focused(cx).map(|h| h.downgrade());
                let target = initial_focus.as_ref().unwrap_or(&scope.root);
                target.focus(window, cx);
            } else if !open && state.was_open && auto_focus && restore_focus_on_close {
                scope.restore_focus(state.origin.take(), window, cx);
            }
            state.was_open = open && !occluded;
            scope
        });

        if !open || occluded {
            return Empty.into_any_element();
        }

        let theme = self.theme;
        let trap_tab = !has_popup_menu && self.trap_tab.unwrap_or(auto_focus);
        let resolved_anchor = logical_anchor(self.anchor, LayoutDirection::global(cx));
        let on_close = self.on_close;
        if !in_modal {
            let state = keyed_state.downgrade();
            let on_close = on_close.clone();
            let parent_view_id = window.current_view();
            let token = OverlayLayerRegistry::register_background_dismisser(
                window,
                Rc::new(move |window, cx| {
                    let _ = state.update(cx, |state, _| {
                        state.deferred_token = None;
                        state.bg_token = None;
                        state.origin = None;
                        state.was_open = false;
                    });
                    if let Some(cb) = &on_close {
                        cb(window, cx);
                    }
                    cx.notify(parent_view_id);
                }),
                cx,
            );
            keyed_state.update(cx, |state, _| state.bg_token = Some(token));
        }
        let on_key_down = self.on_key_down;
        let close_on_escape = self.close_on_escape;
        let key_scope = scope.clone();
        let escape_state = keyed_state.clone();
        let escape_scope = scope.clone();
        let outside_close = on_close.clone();
        let escape_close = Rc::new(move |window: &mut Window, cx: &mut App| {
            if auto_focus
                && restore_focus_on_close
                && (window.focused(cx).is_none() || escape_scope.root.contains_focused(window, cx))
                && let Some(origin) = escape_state
                    .update(cx, |state, _| state.origin.take())
                    .and_then(|weak| weak.upgrade())
            {
                origin.focus(window, cx);
            }
            if let Some(cb) = &on_close {
                cb(window, cx);
            }
        });
        let capture_close = Rc::clone(&escape_close);
        let action_close = escape_close.clone();
        let cancel_close = escape_close;

        let container = div()
            .id(self.id)
            .test_support()
            .when_some(self.role, |this, role| this.role(role))
            .when_some(self.accessibility_label, |this, label| {
                this.aria_label(label)
            })
            .when(manage_focus, |this| this.track_focus(&scope.root))
            .when(trap_tab, |this| this.tab_group().key_context("FocusTrap"))
            .occlude()
            .when(self.surface, |this| {
                this.flex()
                    .flex_col()
                    .gap(metrics::SPACE_2)
                    .p(metrics::SPACE_4)
                    .bg(theme.bg_elev)
                    .border_1()
                    .border_color(theme.border_strong)
                    .rounded(px(theme.radius_lg))
                    .shadow(crate::theme::mono_popover_shadow(&theme))
                    .text_start(cx)
            })
            .when_some(self.max_height, |this, max_h| {
                this.max_h(max_h)
                    .overflow_y_scroll()
                    .when_some(self.scroll_handle, |scrollable, handle| {
                        scrollable.track_scroll(&handle)
                    })
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .capture_key_down(move |event, window, cx| {
                if trap_tab {
                    key_scope.trap_tab(&event.keystroke, window, cx);
                }
                if let Some(extra) = &on_key_down {
                    extra(event, window, cx);
                }
                if close_on_escape && event.keystroke.key == "escape" {
                    capture_close(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(move |_: &InputEscape, window, cx| {
                if close_on_escape {
                    action_close(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(move |_: &Cancel, window, cx| {
                if close_on_escape {
                    cancel_close(window, cx);
                    cx.stop_propagation();
                }
            })
            .when(self.close_on_outside_press, |this| {
                let outside_state = keyed_state;
                this.when_some(outside_close, |this, cb| {
                    this.on_mouse_down_out(move |_, window, cx| {
                        outside_state.update(cx, |state, _| {
                            state.origin = None;
                        });
                        cb(window, cx);
                    })
                })
            })
            .when_some(self.popup_menu, |this, menu| this.child(menu))
            .children(self.children)
            .refine_style(&self.style);

        deferred(BackgroundOverlayGate::new(
            in_modal,
            anchored()
                .anchor(resolved_anchor)
                .position(self.position)
                .snap_to_window_with_margin(self.margin)
                .child(container)
                .into_any_element(),
        ))
        .with_priority(POPUP_PRIORITY)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{MonoButton, MonoButtonVariant, MonoMenuRow};
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::component::menu::PopupMenu;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, DismissEvent, Render, Subscription, TestAppContext, point, size};
    use rv_core::{Locale, ThemePreference};
    use std::cell::Cell;

    gpui_kit::actions!(context_popup_test, [TestMenuAction]);

    struct ContextPopupHarness {
        open_pos: Option<Point<Pixels>>,
        underlying_clicks: Rc<Cell<usize>>,
        action_clicks: Rc<Cell<usize>>,
        anchor_focus: FocusHandle,
        theme: MonoTheme,
    }

    impl Render for ContextPopupHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let underlying_clicks = Rc::clone(&self.underlying_clicks);
            let action_clicks = Rc::clone(&self.action_clicks);
            let view = cx.entity();

            div()
                .id("ctx-harness-root")
                .test_support()
                .size_full()
                .relative()
                .child(
                    div().absolute().top(px(20.)).left(px(20.)).child(
                        MonoButton::new("ctx-anchor-btn", "Source")
                            .build(&theme, cx)
                            .track_focus(&self.anchor_focus),
                    ),
                )
                .child(
                    div().absolute().top(px(118.)).left(px(60.)).child(
                        MonoButton::new("ctx-underlying-btn", "Under")
                            .variant(MonoButtonVariant::Ghost)
                            .build(&theme, cx)
                            .on_click(move |_, _, _| {
                                underlying_clicks.set(underlying_clicks.get() + 1);
                            }),
                    ),
                )
                .when_some(self.open_pos, |this, pos| {
                    this.child(
                        ContextPopup::new("ctx-popup", pos, theme)
                            .w(px(180.))
                            .on_close({
                                let view = view.clone();
                                move |_, cx| {
                                    view.update(cx, |this, cx| {
                                        this.open_pos = None;
                                        cx.notify();
                                    });
                                }
                            })
                            .child(
                                MonoMenuRow::new("ctx-row-rename", "Rename", theme).on_click(
                                    move |_, _, _| {
                                        action_clicks.set(action_clicks.get() + 1);
                                    },
                                ),
                            )
                            .child(
                                MonoMenuRow::new("ctx-row-delete", "Delete", theme)
                                    .destructive(true),
                            ),
                    )
                })
        }
    }

    struct PopupMenuHostHarness {
        menu: Entity<PopupMenu>,
        open_pos: Option<Point<Pixels>>,
        _sub: Subscription,
        theme: MonoTheme,
    }

    impl Render for PopupMenuHostHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("popup-menu-host-root")
                .test_support()
                .size_full()
                .when_some(self.open_pos, |this, pos| {
                    this.child(ContextPopup::popup_menu(
                        "hosted-popup-menu",
                        pos,
                        self.menu.clone(),
                        self.theme,
                    ))
                })
        }
    }

    fn setup_context_harness(
        cx: &mut TestAppContext,
        rtl: bool,
        open_pos: Option<Point<Pixels>>,
    ) -> (
        Rc<Cell<usize>>,
        Rc<Cell<usize>>,
        gpui_kit::Entity<ContextPopupHarness>,
        gpui_kit::AnyWindowHandle,
    ) {
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        let action_clicks = Rc::new(Cell::new(0));
        let (window, entity) = cx.update(|cx| {
            gpui_kit::init(cx);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(ThemePreference::Dark, locale, true, cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(500.), px(400.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|cx| ContextPopupHarness {
                        open_pos,
                        underlying_clicks: Rc::clone(&underlying_clicks),
                        action_clicks: Rc::clone(&action_clicks),
                        anchor_focus: cx.focus_handle(),
                        theme,
                    })
                },
            )
            .expect("open context popup window")
        });
        (underlying_clicks, action_clicks, entity, window)
    }

    #[gpui_kit::test]
    fn context_popup_clamps_to_margin_occludes_and_dismisses(cx: &mut TestAppContext) {
        let (underlying_clicks, action_clicks, entity, window) =
            setup_context_harness(cx, false, None);
        let anchor_focus = cx.update(|cx| entity.read(cx).anchor_focus.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            anchor_focus.focus(window, cx);
            window.render_frame(cx);
        })
        .unwrap();

        // Open directly over ctx-underlying-btn to verify occlusion blocks clicks behind menu.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.open_pos = Some(point(px(50.), px(80.)));
                cx.notify();
            });
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let popup = window.find("ctx-popup");
            assert!(popup.visible());
            assert_eq!(popup.role(), Some(Role::Menu));

            let under_bounds = window.find("ctx-underlying-btn").bounds();
            window.click_at("ctx-harness-root", under_bounds.center(), cx);
            window.render_frame(cx);
            assert_eq!(underlying_clicks.get(), 0);

            window.click("ctx-row-rename", cx);
            assert_eq!(action_clicks.get(), 1);

            // Escape closes and restores focus to anchor button.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("ctx-popup").is_none());
            assert_eq!(window.find("ctx-anchor-btn").focused(), Some(true));
        })
        .unwrap();

        // Near bottom-right corner: must snap inside 8px window margin; outside click dismisses.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.open_pos = Some(point(px(470.), px(385.)));
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bounds = window.find("ctx-popup").bounds();
            assert!(bounds.right() <= px(492.5));
            assert!(bounds.bottom() <= px(392.5));

            window.click_at("ctx-harness-root", point(px(10.), px(10.)), cx);
            window.render_frame(cx);
            assert!(window.try_find("ctx-popup").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn context_popup_mirrors_anchor_in_rtl_and_hosts_popup_menu(cx: &mut TestAppContext) {
        let (_, _, _, rtl_window) = setup_context_harness(cx, true, Some(point(px(300.), px(60.))));
        cx.update_window(rtl_window, |_, window, cx| {
            window.render_frame(cx);
            let bounds = window.find("ctx-popup").bounds();
            // Anchor::TopLeft logically mirrors to TopRight at x=300 in RTL.
            assert!((bounds.right() - px(300.)).abs() <= px(2.));
        })
        .unwrap();

        // PopupMenu integration with DismissEvent.
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let (menu_window, _) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(400.), px(300.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    let menu = PopupMenu::build(window, cx, |menu, _, _| {
                        menu.menu("Open", Box::new(TestMenuAction))
                    });
                    cx.new(|cx| {
                        let _sub = cx.subscribe(
                            &menu,
                            |this: &mut PopupMenuHostHarness, _, _: &DismissEvent, cx| {
                                this.open_pos = None;
                                cx.notify();
                            },
                        );
                        PopupMenuHostHarness {
                            menu,
                            open_pos: Some(point(px(360.), px(280.))),
                            _sub,
                            theme,
                        }
                    })
                },
            )
            .expect("open popup menu host window")
        });

        cx.update_window(menu_window, |_, window, cx| {
            window.render_frame(cx);
            let host = window.find("hosted-popup-menu");
            assert!(host.visible());
            let bounds = host.bounds();
            assert!(bounds.right() <= px(392.5));
            assert!(bounds.bottom() <= px(292.5));
        })
        .unwrap();
    }
}
