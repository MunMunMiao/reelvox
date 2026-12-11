//! Point-anchored overlay menu host built on `deferred`
//! + `Positioner::corner` + `POPUP_PRIORITY`.
//!
//! Replaces hand-rolled deferred popover blocks across library context
//! menus, header column menus, dock tab menus, and project worklist menus while
//! supporting both custom menu surfaces (`MonoMenuRow`) and
//! `gpui_kit::component::menu::PopupMenu`.

use super::overlay_layer::{
    BackgroundOverlayGate, ExtendBeyondWindow as _, OverlayLayerRegistry, PopupOverlayState,
    apply_popup_surface_chrome, attach_popup_key_handlers,
};
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt, POPUP_PRIORITY, Positioner, StyledExt as _, TestSupportExt,
    logical_anchor,
};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::{
    AbsoluteLength, Anchor, AnimationExt as _, AnyElement, App, ElementId, Empty, Entity,
    FocusHandle, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point, RenderOnce,
    Role, ScrollHandle, SharedString, StyleRefinement, Styled, Window, deferred, div, px,
};
use std::rc::Rc;

type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type KeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

/// Point-anchored overlay host rendered at `POPUP_PRIORITY` with viewport margin
/// clamping, RTL logical anchor mirroring, occlusion, and outside/Escape dismiss.
#[derive(IntoElement)]
pub struct ContextPopup {
    id: ElementId,
    position: Point<Pixels>,
    theme: MonoTheme,
    open: bool,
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
    popup_menu: Option<Entity<PopupMenu>>,
    surface_id: Option<ElementId>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    on_close: Option<CloseCallback>,
    on_cancel: Option<CloseCallback>,
    on_key_down: Option<KeyCallback>,
}

impl_debug_non_exhaustive!(ContextPopup, id);

impl ContextPopup {
    /// Creates a point-anchored context menu host (`surface = true`, `Role::Menu`).
    pub fn new(id: impl Into<ElementId>, position: Point<Pixels>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            position,
            theme,
            open: true,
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

    builder_setters! {
        /// Optional observed wrapper ID around a hosted [`PopupMenu`], preserving stable
        /// surface IDs for scoped test queries (`window.within("...-surface")`).
        opt_into surface_id: ElementId;
        open: bool;
        /// Logical anchor corner before RTL mirroring (`Anchor::TopLeft` mirrors to `TopRight` in RTL).
        anchor: Anchor;
        into margin: AbsoluteLength;
        /// Paints the menu panel chrome (`bg_elev`, `border_strong`, `RADIUS_XL`, popover elevation).
        /// Disable (`false`) for multi-column submenu layers or `PopupMenu` wrappers.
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
            |_, cx| PopupOverlayState::new(cx),
        );
        let scope = keyed_state.update(cx, |state, cx| {
            state.sync(
                open,
                occluded,
                custom_focus.as_ref(),
                initial_focus.as_ref(),
                auto_focus,
                restore_focus_on_close,
                true,
                window,
                cx,
            )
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
                        state.reset_closed();
                    });
                    OverlayLayerRegistry::bump_menu_close_epoch(window, cx);
                    if let Some(cb) = &on_close {
                        cb(window, cx);
                    }
                    cx.notify(parent_view_id);
                }),
                cx,
            );
            keyed_state.update(cx, |state, _| state.bg_token = Some(token));
        }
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
            OverlayLayerRegistry::bump_menu_close_epoch(window, cx);
            if let Some(cb) = &on_close {
                cb(window, cx);
            }
        });

        let backdrop_id = ElementId::Name(format!("context-popup-backdrop-{:?}", self.id).into());
        let enter_id = ElementId::Name(format!("context-popup-enter-{:?}", self.id).into());
        let popup_menu_for_backdrop = self.popup_menu.clone();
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
        let container = attach_popup_key_handlers(
            container,
            scope,
            trap_tab,
            self.close_on_escape,
            !has_popup_menu,
            false,
            self.on_key_down,
            escape_close,
        )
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

        // Snap entrance: fade in while rising one micro-slide into the corner.
        let container = if crate::motion::should_animate(cx) {
            let animation =
                crate::motion::enter_animation(crate::motion::dur_snap(), rv_core::EASE_SNAP);
            container
                .with_animation(enter_id, animation, |this, delta| {
                    this.opacity(delta)
                        .mt(metrics::MOTION_SLIDE_SM * (1.0 - delta))
                })
                .into_any_element()
        } else {
            container.into_any_element()
        };

        let viewport = window.viewport_size();
        let menu_layer = deferred(BackgroundOverlayGate::new(
            in_modal,
            div()
                .absolute()
                .size_0()
                .child(
                    Positioner::corner(resolved_anchor, self.position)
                        .margin(self.margin.to_pixels(window.rem_size()))
                        .occlude()
                        .child(container),
                )
                .into_any_element(),
        ))
        .with_priority(POPUP_PRIORITY)
        .extend_beyond_window();

        if self.close_on_outside_press {
            let backdrop_state = keyed_state;
            let backdrop_close = outside_close;
            let dismiss = Rc::new(move |window: &mut Window, cx: &mut App| {
                backdrop_state.update(cx, |state, _| {
                    state.origin = None;
                });
                OverlayLayerRegistry::bump_menu_close_epoch(window, cx);
                if let Some(menu) = &popup_menu_for_backdrop {
                    menu.update(cx, |_, cx| cx.emit(gpui_kit::DismissEvent));
                }
                if let Some(cb) = &backdrop_close {
                    cb(window, cx);
                }
            });
            let dismiss_right = Rc::clone(&dismiss);
            let dismiss_middle = Rc::clone(&dismiss);
            let backdrop = Positioner::corner(Anchor::TopLeft, Point::default())
                .margin(px(0.))
                .child(
                    div()
                        .id(backdrop_id)
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            dismiss(window, cx);
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            dismiss_right(window, cx);
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                            dismiss_middle(window, cx);
                            cx.stop_propagation();
                        }),
                );
            // Keep the full-viewport dismiss backdrop inside the window while the menu itself
            // renders in its own beyond-window layer (matching upstream `ContextMenu::build_menu`).
            let backdrop_layer = deferred(BackgroundOverlayGate::new(
                in_modal,
                div().absolute().size_0().child(backdrop).into_any_element(),
            ))
            .with_priority(POPUP_PRIORITY);
            div()
                .absolute()
                .size_0()
                .child(backdrop_layer)
                .child(menu_layer)
                .into_any_element()
        } else {
            menu_layer.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{MonoButton, MonoButtonVariant, MonoMenuRow};
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::InputEvent;
    use gpui_kit::component::menu::PopupMenu;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, DismissEvent, Render, Subscription, TestAppContext, point, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let underlying_clicks = Rc::new(Cell::new(0));
        let action_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(500.), px(400.))), |_, cx| {
                cx.new(|cx| ContextPopupHarness {
                    open_pos,
                    underlying_clicks: Rc::clone(&underlying_clicks),
                    action_clicks: Rc::clone(&action_clicks),
                    anchor_focus: cx.focus_handle(),
                    theme,
                })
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (menu_window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(300.))),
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
        strip_state: crate::components::HorizontalTabStripState,
        input_state: Entity<gpui_kit::component::input::InputState>,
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
                    crate::components::tab_strip_bar("blank-tab-bar", &theme, cx).child(
                        crate::components::HorizontalTabStrip::new(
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
                            crate::components::strip_tab(
                                "blank-tab-0",
                                "All",
                                true,
                                None,
                                &theme,
                                cx,
                            )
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
                        .child(crate::components::MonoInput::new(&self.input_state, theme)),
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(500.), px(360.))),
            |window, cx| {
                let input_state =
                    cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx));
                cx.new(|_| BlankAreaDismissHarness {
                    open_pos: None,
                    strip_state: crate::components::HorizontalTabStripState::new(),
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
    fn context_popup_enters_with_snap_slide_and_keeps_the_rtl_corner(cx: &mut TestAppContext) {
        let (_, _, _, window) = setup_context_harness(cx, true, Some(point(px(300.), px(60.))));
        cx.update(|cx| cx.set_reduce_motion(false));

        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let start = cx
            .update_window(window, |_, window, _| window.find("ctx-popup").bounds())
            .unwrap();
        // RTL mirrors Anchor::TopLeft to the right edge at the requested x.
        assert!((start.right() - px(300.)).abs() <= px(2.));

        cx.executor().advance_clock(crate::motion::dur_snap());
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        let settled = cx
            .update_window(window, |_, window, _| window.find("ctx-popup").bounds())
            .unwrap();
        // The entrance starts one 4 px micro-slide below and rises into the corner.
        assert!((start.origin.y - settled.origin.y - px(4.)).abs() <= px(1.));
        assert!((settled.right() - px(300.)).abs() <= px(2.));
    }
}
