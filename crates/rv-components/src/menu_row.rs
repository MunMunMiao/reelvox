//! Pure-GPUI menu surface, semantic menu rows (`28px`, `rems(1.75)`), and keyboard focus navigation.

use std::rc::Rc;

use gpui_kit::base::{
    Button as BaseButton, LogicalStyledExt, ObservedElement, StyledExt as _, TestSupportExt,
    TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, Hsla, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, RenderOnce, Role, ScrollHandle, SharedString,
    Stateful, StyleRefinement, Styled, Toggled, Window, canvas, div, px,
};
use rv_core::ElevationLevel;

use super::button::{MonoButton, MonoButtonVariant};
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Height of a non-interactive section label inside a menu surface.
const SECTION_LABEL_H: gpui_kit::Rems = metrics::CONTROL_H_XS;

/// Elevated container for menu rows and popovers with symmetric `6px` top & bottom padding
/// and zero trailing blank space.
///
/// `.test_support()` is attached before return so callers may safely chain
/// `.track_focus(...)` or `.focus_trap(...)`.
pub fn mono_menu_surface(
    id: impl Into<ElementId>,
    theme: &MonoTheme,
) -> ObservedElement<Stateful<Div>> {
    div()
        .id(id)
        .test_support()
        .role(Role::Menu)
        .flex()
        .flex_col()
        .py(metrics::SPACE_6)
        .px(metrics::SPACE_6)
        .bg(theme.bg_elev)
        .border_1()
        .border_color(theme.border_strong)
        .rounded(metrics::RADIUS_LG)
        .shadow(rv_ui_kit::elevation::elevation_shadows(
            ElevationLevel::Popover,
            theme,
        ))
        .occlude()
}

/// Horizontal hairline separator between menu sections.
pub fn mono_menu_separator(theme: &MonoTheme) -> Div {
    div()
        .h(px(1.))
        .my(metrics::SPACE_4)
        .flex_shrink_0()
        .bg(theme.divider_subtle)
}

/// Non-interactive section heading inside a menu surface.
pub fn mono_menu_section_label(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &MonoTheme,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let label = label.into();
    div()
        .id(id)
        .test_support()
        .px(metrics::SPACE_8)
        .h(SECTION_LABEL_H)
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .flex_shrink_0()
        .flex_row_dir(cx)
        .justify_flex_start()
        .items_center()
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .aria_label(label.clone())
        .child(
            div()
                .id("label")
                .test_support()
                .child(label.clone().test_text(label)),
        )
}

pub(crate) type MenuClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MenuHoverHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Semantic menu row preserving per-row `.id(...)`, `.test_support()`,
/// `28px` (`rems(1.75)`) row height, and `Role::MenuItem` / `MenuItemCheckBox` / `MenuItemRadio`.
#[derive(IntoElement)]
pub struct MonoMenuRow {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    role: Role,
    icon: Option<IconName>,
    checked: Option<bool>,
    reserve_check_slot: bool,
    selected: bool,
    disabled: bool,
    destructive: bool,
    label_color: Option<Hsla>,
    label_mono: bool,
    tab_stop: bool,
    aria_expanded: Option<bool>,
    aria_active_descendant: bool,
    focus_handle: Option<FocusHandle>,
    scroll_handle: Option<ScrollHandle>,
    trailing: Option<AnyElement>,
    theme: MonoTheme,
    style: StyleRefinement,
    on_click: Option<MenuClickHandler>,
    on_hover: Option<MenuHoverHandler>,
}

impl_debug_non_exhaustive!(MonoMenuRow, id);

impl MonoMenuRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            role: Role::MenuItem,
            icon: None,
            checked: None,
            reserve_check_slot: false,
            selected: false,
            disabled: false,
            destructive: false,
            label_color: None,
            label_mono: false,
            tab_stop: true,
            aria_expanded: None,
            aria_active_descendant: false,
            focus_handle: None,
            scroll_handle: None,
            trailing: None,
            theme,
            style: StyleRefinement::default(),
            on_click: None,
            on_hover: None,
        }
    }

    builder_setters! {
        role: Role;
        into icon: Option<IconName>;
        into checked: Option<bool>;
        /// Reserves a leading check-indicator column even when unchecked.
        reserve_check_slot: bool;
        selected: bool;
        disabled: bool;
        destructive: bool;
        opt label_color: Hsla;
        label_mono: bool;
        opt_into aria_label: SharedString;
        opt aria_expanded: bool;
        aria_active_descendant: bool;
        tab_stop: bool;
        opt_el trailing;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_hover: (&bool, &mut Window, &mut App);
    }

    pub fn focus_handle(mut self, focus: &FocusHandle) -> Self {
        self.focus_handle = Some(focus.clone());
        self
    }

    pub fn scroll_into_view(mut self, scroll: &ScrollHandle) -> Self {
        self.scroll_handle = Some(scroll.clone());
        self
    }
}

impl Styled for MonoMenuRow {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoMenuRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let fg = if self.disabled {
            self.theme.fg_3
        } else if let Some(color) = self.label_color {
            color
        } else if self.destructive {
            self.theme.err
        } else {
            self.theme.fg
        };
        let selected_bg = if self.destructive {
            self.theme.err_bg
        } else {
            self.theme.surface_menu_hover
        };
        let bg = if self.selected {
            selected_bg
        } else {
            gpui_kit::transparent_black()
        };
        let hover_bg = selected_bg;
        let active_bg = if self.destructive {
            self.theme.err.opacity(0.18)
        } else {
            self.theme.surface_button_hover
        };
        let aria_label = self.aria_label.unwrap_or_else(|| self.label.clone());
        let check_on = self.checked == Some(true);
        let id_for_scroll = SharedString::from(format!("{:?}", self.id));
        let focus_border = self.theme.focus;

        let button = MonoButton::bare(self.id)
            .variant(MonoButtonVariant::Subtle)
            .build_base(&self.theme)
            .disabled(self.disabled)
            .role(self.role)
            .tab_stop(self.tab_stop)
            .w_full()
            .flex_shrink_0()
            .h(metrics::MENU_ROW_H)
            .px(metrics::SPACE_8)
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_start()
            .gap(metrics::SPACE_8)
            .rounded(metrics::RADIUS_SM)
            .focus_visible(move |style| style.border_color(focus_border))
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(fg)
            .bg(bg)
            .when(self.disabled, |this| this.opacity(0.55))
            .accessibility_label(aria_label)
            .when_some(self.checked, |this, checked| {
                this.aria_toggled(Toggled::from(checked))
            })
            .when(self.selected && self.role == Role::ListBoxOption, |this| {
                this.aria_selected(true)
            })
            .when_some(self.aria_expanded, |this, expanded| {
                this.aria_expanded(expanded)
            })
            .when(self.aria_active_descendant, |this| {
                this.aria_active_descendant()
            })
            .when_some(self.focus_handle, |this, handle| this.track_focus(&handle))
            .hover(move |style| style.bg(hover_bg))
            .active(move |style| style.bg(active_bg))
            .when_some(self.on_hover, |this, on_hover| {
                this.on_hover(move |hovered, window, cx| on_hover(hovered, window, cx))
            })
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .when_some(self.on_click, |this, on_click| {
                this.on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_click(event, window, cx);
                })
            })
            .when(check_on || self.reserve_check_slot, |this| {
                this.child(
                    div()
                        .id("indicator")
                        .test_support()
                        .w(metrics::ICON_SIZE_SM)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(check_on, |slot| {
                            slot.child(Icon::new(IconName::Check).small().text_color(fg))
                        }),
                )
            })
            .when_some(self.icon, |this, icon| {
                this.child(
                    div()
                        .id("icon")
                        .test_support()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(icon).small().text_color(if self.disabled {
                            self.theme.fg_3
                        } else if self.destructive {
                            self.theme.err
                        } else {
                            self.theme.fg_2
                        })),
                )
            })
            .child(
                div()
                    .id("label")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_start(cx)
                    .when(self.label_mono, |this| {
                        this.font_family(rv_ui_kit::theme::mono_font_family(cx))
                    })
                    .child(self.label.clone().test_text(self.label)),
            )
            .children(self.trailing)
            .refine_style(&self.style);

        if let Some(scroll) = self.scroll_handle {
            scroll_menu_row(id_for_scroll, button, &scroll).into_any_element()
        } else {
            button.into_any_element()
        }
    }
}

/// Wraps a menu row button with keyed focus tracking and auto-scroll-into-view
/// when keyboard navigation moves focus to it inside a scrollable menu.
#[derive(IntoElement)]
pub struct ScrollMenuRow {
    id: SharedString,
    button: BaseButton,
    scroll: ScrollHandle,
}

impl_debug_non_exhaustive!(ScrollMenuRow, id);

impl RenderOnce for ScrollMenuRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("mono-menu-focus-{}", self.id)),
            cx,
            |_, cx| (cx.focus_handle(), false),
        );
        let focus = state.read(cx).0.clone();
        self.button.relative().track_focus(&focus).child(
            canvas(
                move |bounds, window, cx| {
                    let focused = focus.is_focused(window);
                    let newly_focused = state.update(cx, |state, _| {
                        let was_focused = std::mem::replace(&mut state.1, focused);
                        focused && !was_focused
                    });
                    if newly_focused {
                        let scroll = self.scroll;
                        let viewport = scroll.bounds();
                        let delta = if bounds.top() < viewport.top() {
                            viewport.top() - bounds.top()
                        } else if bounds.bottom() > viewport.bottom() {
                            viewport.bottom() - bounds.bottom()
                        } else {
                            px(0.)
                        };
                        if delta != px(0.) {
                            let mut offset = scroll.offset();
                            offset.y = (offset.y + delta).clamp(-scroll.max_offset().y, px(0.));
                            scroll.set_offset(offset);
                            window.request_animation_frame();
                        }
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
    }
}

/// Wraps `button` so focusing it keeps it scrolled into `scroll`'s viewport.
pub fn scroll_menu_row(
    id: impl Into<SharedString>,
    button: BaseButton,
    scroll: &ScrollHandle,
) -> ScrollMenuRow {
    ScrollMenuRow {
        id: id.into(),
        button,
        scroll: scroll.clone(),
    }
}

/// Cycles focus across interactive rows inside a trapped menu container on arrow keys.
pub fn move_menu_focus(
    menu: &FocusHandle,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    let next = match event.keystroke.key.as_str() {
        "down" => true,
        "up" => false,
        _ => return,
    };
    if !menu.contains_focused(window, cx) {
        return;
    }
    let mut seen = vec![window.focused(cx)];
    loop {
        if next {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if menu.contains_focused(window, cx) && !menu.is_focused(window) {
            break;
        }
        let focus = window.focused(cx);
        if seen.contains(&focus) {
            menu.focus(window, cx);
            break;
        }
        seen.push(focus);
    }
    cx.stop_propagation();
}

pub(crate) type TrailingBuilder = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Pure-GPUI menu item descriptor for [`super::menu::MonoMenu`] and [`super::menu::MonoPopupMenu`].
pub struct MonoPopupMenuItem {
    pub(crate) id: ElementId,
    pub(crate) label: SharedString,
    pub(crate) aria_label: Option<SharedString>,
    pub(crate) subtitle: Option<SharedString>,
    pub(crate) icon: Option<IconName>,
    pub(crate) checked: Option<bool>,
    pub(crate) disabled: bool,
    pub(crate) destructive: bool,
    pub(crate) mono: bool,
    pub(crate) is_header: bool,
    pub(crate) theme: MonoTheme,
    pub(crate) trailing: Option<TrailingBuilder>,
    pub(crate) action: Option<Box<dyn Action>>,
    pub(crate) on_click: Option<MenuClickHandler>,
}

impl_debug_non_exhaustive!(MonoPopupMenuItem, id);

impl MonoPopupMenuItem {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            subtitle: None,
            icon: None,
            checked: None,
            disabled: false,
            destructive: false,
            mono: false,
            is_header: false,
            theme,
            trailing: None,
            action: None,
            on_click: None,
        }
    }

    builder_setters! {
        opt_into aria_label: SharedString;
        opt_into subtitle: SharedString;
        into icon: Option<IconName>;
        into checked: Option<bool>;
        disabled: bool;
        destructive: bool;
        mono: bool;
        /// Trailing element rendered at the logical end of a single-line menu row.
        opt_rc trailing: (&mut Window, &mut App) -> AnyElement;
        opt action: Box<dyn Action>;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
    }
}

/// Non-interactive muted section heading for [`super::menu::MonoPopupMenu`].
pub fn mono_popup_menu_header(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: MonoTheme,
) -> MonoPopupMenuItem {
    let mut item = MonoPopupMenuItem::new(id, label, theme).disabled(true);
    item.is_header = true;
    item
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoPopupMenu;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Entity, Focusable as _, Render, Subscription, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct MenuRowHarness {
        menu_focus: FocusHandle,
        checked: bool,
        theme: MonoTheme,
    }

    impl Render for MenuRowHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let menu_focus = self.menu_focus.clone();
            let view = cx.entity();
            div().id("menu-row-harness").size_full().p_4().child(
                mono_menu_surface("menu-surface", &self.theme)
                    .track_focus(&menu_focus)
                    .tab_group()
                    .key_context("FocusTrap")
                    .on_key_down(move |event, window, cx| {
                        move_menu_focus(&menu_focus, event, window, cx);
                    })
                    .child(
                        MonoMenuRow::new("row-check", "Show Artist", self.theme)
                            .role(Role::MenuItemCheckBox)
                            .checked(self.checked)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.checked = !this.checked;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        MonoMenuRow::new("row-radio", "Sort Ascending", self.theme)
                            .role(Role::MenuItemRadio)
                            .checked(false),
                    ),
            )
        }
    }

    #[gpui_kit::test]
    fn mono_menu_row_preserves_ids_checkbox_radio_roles_and_arrow_focus(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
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
            Some(size(px(360.), px(260.))),
            |_, cx| {
                cx.new(|cx| MenuRowHarness {
                    menu_focus: cx.focus_handle(),
                    checked: true,
                    theme,
                })
            },
        );

        let menu_focus = cx.update(|cx| entity.read(cx).menu_focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let check = window.find("row-check");
            assert_eq!(check.role(), Some(Role::MenuItemCheckBox));
            assert_eq!(check.checked(), Some(true));
            assert_eq!(check.bounds().size.height, px(28.));

            let radio = window.find("row-radio");
            assert_eq!(radio.role(), Some(Role::MenuItemRadio));
            assert_eq!(radio.checked(), Some(false));

            menu_focus.focus(window, cx);
            window.render_frame(cx);
            window.press("down", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("row-radio").focused(), Some(true));
            window.press("up", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));

            window.click("row-check", cx);
            window.render_frame(cx);
            assert_eq!(window.find("row-check").checked(), Some(false));
        })
        .expect("verify MonoMenuRow");
    }

    #[gpui_kit::test]
    fn popup_menu_item_builders_render_headers_and_two_line_rows(cx: &mut TestAppContext) {
        struct PopupItemsHarness {
            menu: Entity<MonoPopupMenu>,
            _sub: Subscription,
        }

        impl Render for PopupItemsHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .id("popup-items-harness")
                    .size_full()
                    .p_4()
                    .child(self.menu.clone())
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let clicks = Rc::new(std::cell::Cell::new(0));
        let clicks_clone = Rc::clone(&clicks);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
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
            Some(size(px(360.), px(280.))),
            |window, cx| {
                let menu = MonoPopupMenu::build(theme, window, cx, move |menu, _, _| {
                    menu.item(mono_popup_menu_header("pm-hdr", "Reasoning", theme))
                        .item(
                            MonoPopupMenuItem::new("pm-high", "High", theme)
                                .subtitle("Thinks longer before answering")
                                .checked(true)
                                .on_click(move |_, _, _| {
                                    clicks_clone.set(clicks_clone.get() + 1);
                                }),
                        )
                        .item(MonoPopupMenuItem::new("pm-disabled", "Locked", theme).disabled(true))
                });
                menu.focus_handle(cx).focus(window, cx);
                cx.new(|cx| {
                    let sub = cx.subscribe(
                        &menu,
                        |_: &mut PopupItemsHarness, _, _: &gpui_kit::DismissEvent, _| {},
                    );
                    PopupItemsHarness { menu, _sub: sub }
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(texts(window).iter().any(|t| t.text() == "Reasoning"));
            assert!(texts(window).iter().any(|t| t.text() == "High"));
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text() == "Thinks longer before answering")
            );
            assert_eq!(window.find("pm-high").checked(), Some(true));
            assert_eq!(window.find("pm-disabled").disabled(), Some(true));
            window.click("pm-high", cx);
            window.render_frame(cx);
            assert_eq!(clicks.get(), 1);
        })
        .expect("verify popup menu items");
    }
}
