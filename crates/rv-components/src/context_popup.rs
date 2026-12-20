//! Point-anchored overlay menu host built on `deferred`
//! + `Positioner::corner` + `POPUP_PRIORITY`.
//!
//! Replaces hand-rolled deferred popover blocks across library context
//! menus, header column menus, dock tab menus, and project worklist menus while
//! supporting both custom menu surfaces (`MonoMenuRow`) and [`super::menu::MonoPopupMenu`].

use super::anchored_popover::{
    PopupOverlayState, apply_popup_surface_chrome, attach_popup_key_handlers,
};
use super::menu::MonoPopupMenu;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt, POPUP_PRIORITY, Positioner, StyledExt as _, TestSupportExt,
    logical_anchor,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AbsoluteLength, Anchor, AnimationExt as _, AnyElement, App, ElementId, Empty, Entity,
    FocusHandle, IntoElement, KeyDownEvent, ParentElement, Pixels, Point, RenderOnce, Role,
    ScrollHandle, SharedString, StyleRefinement, Styled, Subscription, Window, div, px,
};
pub use rv_ui_kit::cdk::overlay::OverlayMotion;
use rv_ui_kit::cdk::overlay::{
    OverlayBackdrop, OverlayBackdropMode, OverlayKind, OverlayOutsideClickDispatcher,
    OverlayRegistry, OverlayScopeElement, ScrollStrategy,
};
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
use std::rc::Rc;

type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type KeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

struct ContextPopupState {
    overlay: PopupOverlayState,
    watched_scope: Option<FocusHandle>,
    _focus_sub: Option<Subscription>,
    last_position: Point<Pixels>,
}

/// Point-anchored overlay host rendered at `POPUP_PRIORITY` with viewport margin
/// clamping, RTL logical anchor mirroring, occlusion, configurable
/// `OverlayMotion` (`Instant` for `popup_menu`, `FadeOnly` for `new`), explicit
/// `modal_dismiss_shield`, and outside/Escape dismiss.
#[derive(IntoElement)]
pub struct ContextPopup {
    id: ElementId,
    position: Point<Pixels>,
    theme: MonoTheme,
    open: bool,
    motion: OverlayMotion,
    animated_exit: bool,
    modal_dismiss_shield: bool,
    anchor: Anchor,
    margin: AbsoluteLength,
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
    popup_menu: Option<Entity<MonoPopupMenu>>,
    surface_id: Option<ElementId>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_close: Option<CloseCallback>,
    on_cancel: Option<CloseCallback>,
    on_key_down: Option<KeyCallback>,
}

impl_debug_non_exhaustive!(ContextPopup, id);

impl ContextPopup {
    /// Creates a point-anchored custom popup (`OverlayMotion::FadeOnly` `60 ms`,
    /// `modal_dismiss_shield = false` for 1-click pass-through outside).
    pub fn new(id: impl Into<ElementId>, position: Point<Pixels>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            position,
            theme,
            open: true,
            motion: OverlayMotion::FadeOnly,
            animated_exit: false,
            modal_dismiss_shield: false,
            anchor: Anchor::TopLeft,
            margin: metrics::SPACE_8.into(),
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
            surface_id: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
            on_close: None,
            on_cancel: None,
            on_key_down: None,
        }
    }

    /// Creates an unchromed deferred host around a [`MonoPopupMenu`].
    ///
    /// Uses [`OverlayMotion::Instant`] (`0 ms` immediate response) and enables
    /// `.modal_dismiss_shield(true)` matching native context-menu click blocking.
    pub fn popup_menu(
        id: impl Into<ElementId>,
        position: Point<Pixels>,
        menu: Entity<MonoPopupMenu>,
        theme: MonoTheme,
    ) -> Self {
        Self::new(id, position, theme)
            .motion(OverlayMotion::Instant)
            .modal_dismiss_shield(true)
            .surface(false)
            .role(None)
            .auto_focus(false)
            .with_popup_menu(menu)
    }

    fn with_popup_menu(mut self, menu: Entity<MonoPopupMenu>) -> Self {
        self.popup_menu = Some(menu);
        self
    }

    builder_setters! {
        /// Optional observed wrapper ID around a hosted [`MonoPopupMenu`], preserving stable
        /// surface IDs for scoped test queries (`window.within("...-surface")`).
        opt_into surface_id: ElementId;
        open: bool;
        motion: OverlayMotion;
        /// Enables non-blocking `100 ms` `EASE_EXIT` exit transition when `open` becomes `false`.
        animated_exit: bool;
        /// When `true`, mounts an occluding full-viewport shield that eats the outside dismiss click.
        modal_dismiss_shield: bool;
        /// Logical anchor corner before RTL mirroring (`Anchor::TopLeft` mirrors to `TopRight` in RTL).
        anchor: Anchor;
        into margin: AbsoluteLength;
        /// Paints the menu panel chrome (`bg_elev`, `border_strong`, `RADIUS_LG`, popover elevation).
        /// Disable (`false`) for multi-column submenu layers or `MonoPopupMenu` wrappers.
        surface: bool;
        into role: Option<Role>;
        opt_into accessibility_label: SharedString;
        opt focus_handle: FocusHandle;
        opt initial_focus: FocusHandle;
        auto_focus: bool;
        opt trap_tab: bool;
        restore_focus_on_close: bool;
        close_on_escape: bool;
        close_on_outside_press: bool;
        opt max_height: Pixels;
        opt scroll_handle: ScrollHandle;
        opt_rc on_close: (&mut Window, &mut App);
        /// Optional capture-phase handler for `Cancel` (Escape) when hosting a child
        /// `PopupMenu` that needs synchronous dismissal and focus restoration.
        opt_rc on_cancel: (&mut Window, &mut App);
        opt_rc on_key_down: (&KeyDownEvent, &mut Window, &mut App);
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
        let in_modal = OverlayRegistry::is_inside_modal_scope(cx);
        let occluded = !in_modal && OverlayRegistry::has_active_modal(window, cx);
        let has_popup_menu = self.popup_menu.is_some();
        let manage_focus = !has_popup_menu && (self.auto_focus || self.focus_handle.is_some());
        let auto_focus = !has_popup_menu && self.auto_focus;
        let restore_focus_on_close = self.restore_focus_on_close;
        let custom_focus = self.focus_handle.clone();
        let initial_focus = self.initial_focus.clone();
        let open = self.open;
        let kind = if has_popup_menu {
            OverlayKind::PopupMenu
        } else {
            OverlayKind::ContextMenu
        };

        let keyed_state = window.use_keyed_state(
            SharedString::from(format!("context-popup:{:?}", self.id)),
            cx,
            |_, cx| ContextPopupState {
                overlay: PopupOverlayState::new(cx),
                watched_scope: None,
                _focus_sub: None,
                last_position: Point::default(),
            },
        );

        let on_close_for_blur = self.on_close.clone();
        let dismiss_shield = self.modal_dismiss_shield;
        let close_on_outside = self.close_on_outside_press;
        let position = self.position;

        let (scope, overlay_id, last_position) = keyed_state.update(cx, |state, cx| {
            let scope = state.overlay.sync_kind(
                kind,
                open,
                occluded,
                custom_focus.as_ref(),
                initial_focus.as_ref(),
                auto_focus,
                restore_focus_on_close,
                true,
                window,
                cx,
            );
            if open && !occluded {
                state.last_position = position;
            }
            if open && !occluded && !dismiss_shield && close_on_outside && manage_focus {
                if state.watched_scope.as_ref() != Some(&scope.root) {
                    state.watched_scope = Some(scope.root.clone());
                    let blur_state = cx.weak_entity();
                    let parent_view = window.current_view();
                    let watch_root = scope.root.clone();
                    let watch_overlay_id = state.overlay.overlay_id;
                    let blur_close = on_close_for_blur;
                    state._focus_sub =
                        Some(
                            window.on_focus_out(&watch_root.clone(), cx, move |_, window, cx| {
                                let still_inside_overlay = watch_root.contains_focused(window, cx)
                                    || OverlayRegistry::has_descendant_overlay(
                                        window,
                                        watch_overlay_id,
                                        cx,
                                    );
                                if !still_inside_overlay {
                                    let _ = blur_state.update(cx, |s, cx| {
                                        s.overlay.release_active(window, cx);
                                        s.overlay.reset_closed();
                                    });
                                    OverlayRegistry::bump_menu_close_epoch(window, cx);
                                    if let Some(cb) = &blur_close {
                                        cb(window, cx);
                                    }
                                    cx.notify(parent_view);
                                }
                            }),
                        );
                }
            } else {
                state._focus_sub = None;
                state.watched_scope = None;
            }
            (scope, state.overlay.overlay_id, state.last_position)
        });

        let use_presence = self.animated_exit && self.motion != OverlayMotion::Instant && !occluded;
        let presence = if use_presence {
            let enter = match self.motion {
                OverlayMotion::Crisp => rv_ui_kit::motion::transition_micro(),
                OverlayMotion::FadeOnly | OverlayMotion::Instant => {
                    rv_ui_kit::motion::transition_fast()
                }
            };
            Some(rv_ui_kit::motion::sample_presence(
                (self.id.clone(), "context-presence"),
                open,
                enter,
                rv_ui_kit::motion::transition_exit(),
                window,
                cx,
            ))
        } else {
            None
        };

        let resolved_anchor = logical_anchor(self.anchor, LayoutDirection::global(cx));

        if !open || occluded {
            let Some(sample) = (!occluded)
                .then_some(presence)
                .flatten()
                .filter(|s| s.should_render())
            else {
                return Empty.into_any_element();
            };
            let theme = self.theme;
            let progress = sample.progress.clamp(0.0, 1.0);
            let exit_slide = if self.motion == OverlayMotion::Crisp {
                metrics::MOTION_SLIDE_SM * (1.0 - progress)
            } else {
                px(0.)
            };
            let container = div()
                .id(self.id)
                .test_support()
                .when(self.surface, |this| {
                    apply_popup_surface_chrome(this.flex().flex_col(), &theme).text_start(cx)
                })
                .when_some(self.max_height, |this, max_h| this.max_h(max_h))
                .opacity(progress)
                .mt(exit_slide)
                .children(self.children)
                .refine_style(&self.style);
            let exit_content = div().absolute().size_0().child(
                Positioner::corner(resolved_anchor, last_position)
                    .margin(self.margin.to_pixels(window.rem_size()))
                    .child(container),
            );
            return ElementPortal::new(exit_content)
                .priority(POPUP_PRIORITY)
                .extend_beyond_window(true)
                .build(window);
        }

        let theme = self.theme;
        let trap_tab = !has_popup_menu && self.trap_tab.unwrap_or(auto_focus);
        let on_close = self.on_close;
        if !in_modal {
            let state = keyed_state.downgrade();
            let on_close = on_close.clone();
            let parent_view_id = window.current_view();
            let token = OverlayRegistry::register_background_dismisser(
                window,
                Rc::new(move |window, cx| {
                    let _ = state.update(cx, |state, cx| {
                        state.overlay.release_active(window, cx);
                        state.overlay.reset_closed();
                    });
                    OverlayRegistry::bump_menu_close_epoch(window, cx);
                    if let Some(cb) = &on_close {
                        cb(window, cx);
                    }
                    cx.notify(parent_view_id);
                }),
                cx,
            );
            keyed_state.update(cx, |state, _| state.overlay.bg_token = Some(token));
        }
        let escape_state = keyed_state.clone();
        let escape_scope = scope.clone();
        let outside_close = on_close.clone();
        let escape_close = Rc::new(move |window: &mut Window, cx: &mut App| -> bool {
            if OverlayRegistry::has_descendant_overlay(window, overlay_id, cx) {
                return false;
            }
            if auto_focus
                && restore_focus_on_close
                && (window.focused(cx).is_none() || escape_scope.root.contains_focused(window, cx))
            {
                let mut origin = escape_state.update(cx, |state, cx| {
                    state.overlay.release_active(window, cx);
                    state.overlay.reset_closed()
                });
                escape_scope.restore_focus_once(&mut origin, window, cx);
            } else {
                escape_state.update(cx, |state, cx| {
                    state.overlay.release_active(window, cx);
                });
            }
            OverlayRegistry::bump_menu_close_epoch(window, cx);
            if let Some(cb) = &on_close {
                cb(window, cx);
            }
            true
        });

        let backdrop_id = ElementId::Name(format!("context-popup-backdrop-{:?}", self.id).into());
        let enter_id = ElementId::Name(format!("context-popup-enter-{:?}", self.id).into());
        let outside_dismiss_state = keyed_state.downgrade();
        let outside_dismiss_menu = self.popup_menu.clone();
        let outside_dismiss_cb = outside_close.clone();
        let outside_dismiss = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = outside_dismiss_state.update(cx, |state, cx| {
                state.overlay.release_active(window, cx);
                state.overlay.reset_closed();
            });
            OverlayRegistry::bump_menu_close_epoch(window, cx);
            if let Some(menu) = &outside_dismiss_menu {
                menu.update(cx, |_, cx| cx.emit(gpui_kit::DismissEvent));
            }
            if let Some(cb) = &outside_dismiss_cb {
                cb(window, cx);
            }
        });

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
                apply_popup_surface_chrome(this.flex().flex_col(), &theme).text_start(cx)
            })
            .when_some(self.max_height, |this, max_h| {
                this.max_h(max_h)
                    .overflow_y_scroll()
                    .when_some(self.scroll_handle, |scrollable, handle| {
                        scrollable.track_scroll(&handle)
                    })
            });
        let outside_no_shield = Rc::clone(&outside_dismiss);
        let container = attach_popup_key_handlers(
            container,
            scope,
            manage_focus,
            trap_tab,
            self.close_on_escape,
            !has_popup_menu,
            false,
            self.on_key_down,
            escape_close,
        );
        let container = if close_on_outside && !dismiss_shield {
            OverlayOutsideClickDispatcher::new()
                .backdrop_mode(OverlayBackdropMode::None)
                .overlay_id(overlay_id)
                .on_dismiss(move |window, cx| {
                    outside_no_shield(window, cx);
                })
                .attach(container)
        } else {
            container
        }
        .when_some(self.on_cancel, |this, on_cancel| {
            this.capture_action(move |_: &Cancel, window, cx| {
                on_cancel(window, cx);
                cx.stop_propagation();
            })
        })
        .when_some(self.popup_menu, |this, menu| {
            if let Some(surface_id) = self.surface_id {
                this.child(div().id(surface_id).test_support().child(menu))
            } else {
                this.child(menu)
            }
        })
        .children(self.children)
        .refine_style(&self.style);

        let container = match (rv_ui_kit::motion::should_animate(cx), self.motion) {
            (true, OverlayMotion::Crisp) => {
                let animation = rv_ui_kit::motion::enter_animation(
                    rv_ui_kit::motion::dur_micro(),
                    rv_core::EASE_CRISP,
                );
                container
                    .with_animation(enter_id, animation, |this, delta| {
                        this.opacity(delta)
                            .mt(metrics::MOTION_SLIDE_SM * (1.0 - delta))
                    })
                    .into_any_element()
            }
            (true, OverlayMotion::FadeOnly) => {
                let animation = rv_ui_kit::motion::enter_animation(
                    rv_ui_kit::motion::dur_fast(),
                    rv_core::EASE_OUT,
                );
                container
                    .with_animation(enter_id, animation, |this, delta| this.opacity(delta))
                    .into_any_element()
            }
            (false, _) | (true, OverlayMotion::Instant) => container.into_any_element(),
        };

        let scoped_container =
            OverlayScopeElement::new(Some(overlay_id), in_modal, container).into_any_element();
        let menu_content = div().absolute().size_0().child(
            Positioner::corner(resolved_anchor, self.position)
                .margin(self.margin.to_pixels(window.rem_size()))
                .occlude()
                .child(scoped_container),
        );
        let menu_layer = ElementPortal::new(menu_content)
            .priority(POPUP_PRIORITY)
            .extend_beyond_window(true)
            .background_gate(in_modal)
            .build(window);

        if close_on_outside && dismiss_shield {
            let dismiss = Rc::new(move |window: &mut Window, cx: &mut App| {
                outside_dismiss(window, cx);
            });
            let backdrop = OverlayBackdrop::new()
                .id(backdrop_id)
                .mode(OverlayBackdropMode::Transparent)
                .scroll_strategy(ScrollStrategy::Block)
                .dismiss_on_press(true)
                .dismiss_on_any_button(true)
                .on_dismiss(move |window, cx| {
                    dismiss(window, cx);
                });
            // Keep the full-viewport dismiss backdrop inside the window while the menu itself
            // renders in its own beyond-window portal layer.
            let backdrop_layer = ElementPortal::new(backdrop)
                .priority(POPUP_PRIORITY)
                .full_viewport(true)
                .background_gate(in_modal)
                .build(window);
            div()
                .absolute()
                .size_0()
                .child(backdrop_layer)
                .child(menu_layer)
                .into_any_element()
        } else {
            menu_layer
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MonoButton, MonoButtonVariant, MonoMenuRow};
    use gpui_kit::InputEvent;
    use gpui_kit::base::input::InputState;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, DismissEvent, MouseButton, Render, Subscription, TestAppContext, point, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
        menu: Entity<MonoPopupMenu>,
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        let action_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(500.), px(400.))),
            |_, cx| {
                cx.new(|cx| ContextPopupHarness {
                    open_pos,
                    underlying_clicks: Rc::clone(&underlying_clicks),
                    action_clicks: Rc::clone(&action_clicks),
                    anchor_focus: cx.focus_handle(),
                    theme,
                })
            },
        );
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

        // MonoPopupMenu integration with DismissEvent.
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
        let (menu_window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(300.))),
            |window, cx| {
                let menu = MonoPopupMenu::build(theme, window, cx, |menu, _, _| {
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
        );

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

    struct BlankAreaDismissHarness {
        open_pos: Option<Point<Pixels>>,
        strip_state: crate::HorizontalTabStripState,
        input_state: Entity<InputState>,
        theme: MonoTheme,
    }

    impl Render for BlankAreaDismissHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let view = cx.entity();
            let view_right = view.clone();
            div()
                .id("blank-dismiss-root")
                .test_support()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    crate::tab_strip_bar("blank-tab-bar", &theme, cx).child(
                        crate::HorizontalTabStrip::new(
                            "blank-tab-strip",
                            Some("Tabs".into()),
                            self.strip_state.clone(),
                            theme,
                        )
                        .on_background_right_click(move |ev, _, cx| {
                            let pos = ev.position;
                            view_right.update(cx, |this, cx| {
                                this.open_pos = Some(pos);
                                cx.notify();
                            });
                        })
                        .child(
                            crate::strip_tab("blank-tab-0", "All", true, None, &theme, cx)
                                .px_2()
                                .child("All"),
                        ),
                    ),
                )
                .child(
                    div()
                        .id("blank-input-row")
                        .test_support()
                        .p_4()
                        .child(crate::MonoInput::new(&self.input_state, theme)),
                )
                .when_some(self.open_pos, |this, pos| {
                    this.child(
                        ContextPopup::new("strip-context-popup", pos, theme)
                            .w(px(160.))
                            .on_close(move |_, cx| {
                                view.update(cx, |this, cx| {
                                    this.open_pos = None;
                                    cx.notify();
                                });
                            })
                            .child(MonoMenuRow::new("strip-menu-item", "Rename", theme)),
                    )
                })
        }
    }

    #[gpui_kit::test]
    fn context_popup_dismisses_on_tab_strip_blank_and_input_press(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
            Some(size(px(500.), px(360.))),
            |window, cx| {
                let input_state = cx.new(|cx| InputState::new(window, cx));
                cx.new(|_| BlankAreaDismissHarness {
                    open_pos: None,
                    strip_state: crate::HorizontalTabStripState::new(),
                    input_state,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let root_origin = window.find("blank-dismiss-root").bounds().origin;
            let strip = window.find("blank-tab-strip").bounds();
            let first_tab = window.find("blank-tab-0").bounds();
            let blank_pos = point(
                ((first_tab.right() + strip.right()) * 0.5).max(first_tab.right() + px(12.)),
                strip.center().y,
            );
            let other_blank = point(strip.right() - px(16.), strip.center().y);
            let send_right_click = |window: &mut Window, pos: Point<Pixels>, cx: &mut App| {
                window.dispatch_event(
                    gpui_kit::MouseMoveEvent {
                        position: pos,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                window.dispatch_event(
                    gpui_kit::MouseDownEvent {
                        position: pos,
                        button: MouseButton::Right,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    gpui_kit::MouseUpEvent {
                        position: pos,
                        button: MouseButton::Right,
                        click_count: 1,
                        ..Default::default()
                    }
                    .to_platform_input(),
                    cx,
                );
            };

            // Right-clicking blank tab strip opens ContextPopup.
            send_right_click(window, blank_pos, cx);
            window.render_frame(cx);
            assert!(window.find("strip-context-popup").visible());

            // Left-clicking another blank area inside HorizontalTabStrip dismisses ContextPopup.
            window.click_at("blank-dismiss-root", other_blank - root_origin, cx);
            window.render_frame(cx);
            assert!(window.try_find("strip-context-popup").is_none());

            // Re-open, then left-clicking an Input (which stops Capture propagation) still dismisses.
            send_right_click(window, blank_pos, cx);
            window.render_frame(cx);
            assert!(window.find("strip-context-popup").visible());
            let input_center = window.find("blank-input-row").bounds().center();
            window.click_at("blank-dismiss-root", input_center - root_origin, cx);
            window.render_frame(cx);
            assert!(window.try_find("strip-context-popup").is_none());

            // Re-open, then right-clicking outside blank space dismisses cleanly.
            send_right_click(window, blank_pos, cx);
            window.render_frame(cx);
            assert!(window.find("strip-context-popup").visible());
            send_right_click(window, other_blank, cx);
            window.render_frame(cx);
            assert!(window.try_find("strip-context-popup").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn context_popup_fades_without_slide_keeps_rtl_corner_and_popup_menu_is_instant(
        cx: &mut TestAppContext,
    ) {
        let (_, _, _, window) = setup_context_harness(cx, true, Some(point(px(300.), px(60.))));
        cx.update(|cx| cx.set_reduce_motion(false));

        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let start = cx
            .update_window(window, |_, window, _| window.find("ctx-popup").bounds())
            .unwrap();
        // RTL mirrors Anchor::TopLeft to the right edge at the requested x.
        assert!((start.right() - px(300.)).abs() <= px(2.));

        cx.executor().advance_clock(rv_ui_kit::motion::dur_fast());
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let settled = cx
            .update_window(window, |_, window, _| window.find("ctx-popup").bounds())
            .unwrap();
        // FadeOnly uses pure 60 ms opacity fade with zero spatial slide.
        assert!((start.origin.y - settled.origin.y).abs() <= px(0.5));
        assert!((settled.right() - px(300.)).abs() <= px(2.));

        // ContextPopup::popup_menu opens instantaneously (0 ms, zero scheduled frames) and
        // activates modal_dismiss_shield by default.
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (menu_window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(300.))),
            |window, cx| {
                let menu = MonoPopupMenu::build(theme, window, cx, |menu, _, _| {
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
                        open_pos: Some(point(px(40.), px(40.))),
                        _sub,
                        theme,
                    }
                })
            },
        );
        cx.update_window(menu_window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("hosted-popup-menu").visible());
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn context_popup_modal_dismiss_shield_swallows_outside_click_hover_and_scroll(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::ScrollDelta;

        struct ShieldMenuHarness {
            menu: Entity<MonoPopupMenu>,
            open_pos: Option<Point<Pixels>>,
            under_clicks: Rc<Cell<usize>>,
            under_hovers: Rc<Cell<usize>>,
            under_scrolls: Rc<Cell<usize>>,
            _sub: Subscription,
            theme: MonoTheme,
        }

        impl Render for ShieldMenuHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let under_clicks = Rc::clone(&self.under_clicks);
                let under_hovers = Rc::clone(&self.under_hovers);
                let under_scrolls = Rc::clone(&self.under_scrolls);
                div()
                    .id("shield-menu-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .on_scroll(move |_, _, _| {
                        under_scrolls.set(under_scrolls.get() + 1);
                    })
                    .child(
                        div()
                            .id("shield-under-hover-probe")
                            .absolute()
                            .top(px(220.))
                            .left(px(220.))
                            .on_hover(move |hovered, _, _| {
                                if *hovered {
                                    under_hovers.set(under_hovers.get() + 1);
                                }
                            })
                            .child(
                                MonoButton::new("shield-under-btn", "Behind")
                                    .build(&theme, cx)
                                    .on_click(move |_, _, _| {
                                        under_clicks.set(under_clicks.get() + 1);
                                    }),
                            ),
                    )
                    .when_some(self.open_pos, |this, pos| {
                        this.child(ContextPopup::popup_menu(
                            "shield-popup-menu",
                            pos,
                            self.menu.clone(),
                            theme,
                        ))
                    })
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let under_clicks = Rc::new(Cell::new(0));
        let under_hovers = Rc::new(Cell::new(0));
        let under_scrolls = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(440.), px(320.))),
            |window, cx| {
                let menu = MonoPopupMenu::build(theme, window, cx, |menu, _, _| {
                    menu.menu("Open", Box::new(TestMenuAction))
                });
                let under_clicks = Rc::clone(&under_clicks);
                let under_hovers = Rc::clone(&under_hovers);
                let under_scrolls = Rc::clone(&under_scrolls);
                cx.new(|cx| {
                    let sub = cx.subscribe(
                        &menu,
                        |this: &mut ShieldMenuHarness, _, _: &DismissEvent, cx| {
                            this.open_pos = None;
                            cx.notify();
                        },
                    );
                    ShieldMenuHarness {
                        menu,
                        open_pos: Some(point(px(20.), px(20.))),
                        under_clicks,
                        under_hovers,
                        under_scrolls,
                        _sub: sub,
                        theme,
                    }
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("shield-popup-menu").visible());

            let under_pos = window.find("shield-under-btn").bounds().center();
            window.hover("shield-under-btn", cx);
            window.scroll("shield-under-btn", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(under_hovers.get(), 0);
            assert_eq!(under_scrolls.get(), 0);

            window.click_at("shield-menu-root", under_pos, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(entity.read(cx).open_pos.is_none());
            assert!(window.try_find("shield-popup-menu").is_none());
            assert_eq!(under_clicks.get(), 0);
        })
        .unwrap();
    }
}
