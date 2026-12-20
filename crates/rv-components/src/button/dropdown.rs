//! Pure-GPUI dropdown trigger button hosting a [`MonoMenu`] inside an [`AnchoredPopover`].

use std::rc::Rc;

use gpui_kit::base::Selectable as _;
use gpui_kit::{
    Anchor, App, ElementId, InteractiveElement as _, IntoElement, ParentElement, RenderOnce,
    SharedString, Window,
};

use super::BuiltButton;
use crate::anchored_popover::{AnchoredPopover, PopoverAlign};
use crate::menu::MonoMenu;
use rv_ui_kit::cdk::overlay::OverlayRegistry;

type DropdownMenuBuilder = Rc<dyn Fn(MonoMenu, &mut Window, &mut App) -> MonoMenu>;
type DropdownOpenChange = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Pure-GPUI dropdown button hosting a [`MonoMenu`] inside an [`AnchoredPopover`].
#[derive(IntoElement)]
pub struct MonoDropdownButton {
    pub(super) button: BuiltButton,
    pub(super) anchor: Anchor,
    pub(super) build: DropdownMenuBuilder,
    pub(super) on_open_change: Option<DropdownOpenChange>,
}

impl_debug_non_exhaustive!(MonoDropdownButton);

impl MonoDropdownButton {
    pub fn on_open_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.button = self.button.disabled(disabled);
        self
    }
}

impl RenderOnce for MonoDropdownButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.button.id.clone();
        let theme = self.button.theme;
        let disabled = self.button.disabled || self.button.loading;
        let state = window.use_keyed_state(
            SharedString::from(format!("mono-dropdown:{id:?}")),
            cx,
            |_, _| (false, 0_u64),
        );
        let (open, session) = *state.read(cx);
        let parent_view = window.current_view();
        let on_open_change = self.on_open_change;
        let id_for_reg = id.clone();

        let set_open = Rc::new({
            let state = state.clone();
            move |next: bool, window: &mut Window, cx: &mut App| {
                state.update(cx, |s, _| {
                    s.0 = next;
                    if next {
                        s.1 = s.1.wrapping_add(1);
                    }
                });
                OverlayRegistry::set_dropdown_menu_open(window, id_for_reg.clone(), next, cx);
                if let Some(cb) = &on_open_change {
                    cb(&next, window, cx);
                }
                cx.notify(parent_view);
            }
        });

        let mut trigger = self.button.aria_expanded(open).open(open).on_click({
            let set_open = Rc::clone(&set_open);
            move |_, window, cx| {
                if !disabled {
                    set_open(!open, window, cx);
                }
            }
        });

        if !disabled && !open {
            let set_open = Rc::clone(&set_open);
            trigger = trigger.on_key_down(move |ev, window, cx| {
                if !ev.keystroke.modifiers.modified()
                    && matches!(
                        ev.keystroke.key.as_str(),
                        "down" | "up" | "arrowdown" | "arrowup"
                    )
                {
                    set_open(true, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        }

        if disabled {
            return trigger.into_any_element();
        }

        let align = match self.anchor {
            Anchor::TopRight | Anchor::BottomRight => PopoverAlign::End,
            _ => PopoverAlign::Start,
        };
        let prefer_above = matches!(self.anchor, Anchor::BottomLeft | Anchor::BottomRight);
        let host_id = ElementId::Name(SharedString::from(format!("{id:?}:dropdown-popover")));
        let menu_id = ElementId::Name(SharedString::from(format!("{id:?}:dropdown-surface")));

        let mut popover = AnchoredPopover::popup_menu(host_id, trigger, theme)
            .open(open)
            .toggle_on_trigger(false)
            .align(align)
            .prefer_above(prefer_above)
            .close_on_outside_press(true)
            .on_close({
                let set_open = Rc::clone(&set_open);
                move |window, cx| set_open(false, window, cx)
            });

        if open {
            let dismiss_open = Rc::clone(&set_open);
            let menu = (self.build)(MonoMenu::new(menu_id, theme).session(session), window, cx)
                .on_dismiss(move |window, cx| {
                    dismiss_open(false, window, cx);
                })
                .into_rendered(window, cx);
            popover = popover.child(menu);
        }

        popover.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        Styled as _, TestAppContext, Window, div, px, size,
    };
    use rv_core::{ColorThemeId, ThemePreference};
    use rv_ui_kit::cdk::overlay::OverlayRegistry;
    use rv_ui_kit::theme::MonoTheme;

    use crate::{MonoButton, MonoPopupMenuItem};

    struct DropdownHarness {
        under_clicks: Rc<Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for DropdownHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let under_clicks = Rc::clone(&self.under_clicks);
            div()
                .id("dd-harness-root")
                .test_support()
                .size_full()
                .relative()
                .child(
                    div().absolute().top(px(20.)).left(px(20.)).child(
                        MonoButton::new("dd-trigger", "Options")
                            .build(&theme, cx)
                            .dropdown_menu(move |menu, _, _| {
                                menu.item(MonoPopupMenuItem::new("dd-item-one", "Action", theme))
                            }),
                    ),
                )
                .child(
                    div().absolute().top(px(200.)).left(px(200.)).child(
                        MonoButton::new("dd-under-btn", "Behind")
                            .build(&theme, cx)
                            .on_click(move |_, _, _| {
                                under_clicks.set(under_clicks.get() + 1);
                            }),
                    ),
                )
        }
    }

    #[gpui_kit::test]
    fn dropdown_button_transparent_backdrop_closes_and_swallows_outside_click(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let under_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(300.))),
            |_, cx| {
                cx.new(|_| DropdownHarness {
                    under_clicks: Rc::clone(&under_clicks),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("dd-trigger", cx);
            window.render_frame(cx);
            assert!(window.find("dd-item-one").visible());
            assert!(OverlayRegistry::has_active_popup(window, cx));

            let under_pos = window.find("dd-under-btn").bounds().center();
            window.click_at("dd-harness-root", under_pos, cx);
            window.render_frame(cx);
            assert!(window.try_find("dd-item-one").is_none());
            assert!(!OverlayRegistry::has_active_popup(window, cx));
            assert_eq!(under_clicks.get(), 0);
        })
        .unwrap();
    }
}
