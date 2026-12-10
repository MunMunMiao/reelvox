//! Menu surface, semantic menu rows, and keyboard focus navigation.
use super::button::{MonoButton, MonoButtonVariant};

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{
    A11yDisabledExt as _, Button as BaseButton, LogicalStyledExt, ObservedElement, StyledExt as _,
    TestSupportExt, TestTextExt,
};
use gpui_kit::component::Icon;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, Hsla, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, RenderOnce, Role, ScrollHandle, SharedString,
    Stateful, StyleRefinement, Styled, Toggled, Window, canvas, div, px,
};
use rv_core::ElevationLevel;
use std::rc::Rc;

/// Height of a non-interactive section label inside a menu surface.
const SECTION_LABEL_H: gpui_kit::Rems = metrics::CONTROL_H_XS;

/// Elevated container for menu rows and popovers.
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
        .gap(metrics::SPACE_2)
        .p(metrics::SPACE_6)
        .bg(theme.bg_elev)
        .border_1()
        .border_color(theme.border_strong)
        .rounded(metrics::RADIUS_XL)
        .shadow(crate::elevation::elevation_shadows(
            ElevationLevel::Popover,
            theme,
        ))
        .occlude()
}

/// Horizontal hairline separator between menu sections.
pub fn mono_menu_separator(theme: &MonoTheme) -> Div {
    div()
        .h(px(1.))
        .my_1()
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
        .px_2()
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

type MenuClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type MenuHoverHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Semantic menu row preserving per-row `.id(...)`, `.test_support()`,
/// and `Role::MenuItem` / `MenuItemCheckBox` / `MenuItemRadio` / `ListBoxOption`.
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

impl std::fmt::Debug for MonoMenuRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoMenuRow")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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

    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    pub fn icon(mut self, icon: impl Into<Option<IconName>>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn checked(mut self, checked: impl Into<Option<bool>>) -> Self {
        self.checked = checked.into();
        self
    }

    /// Reserves a 12px leading check-indicator column even when unchecked.
    pub fn reserve_check_slot(mut self, reserve: bool) -> Self {
        self.reserve_check_slot = reserve;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    pub fn label_color(mut self, color: Hsla) -> Self {
        self.label_color = Some(color);
        self
    }

    pub fn label_mono(mut self, mono: bool) -> Self {
        self.label_mono = mono;
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn aria_expanded(mut self, expanded: bool) -> Self {
        self.aria_expanded = Some(expanded);
        self
    }

    pub fn aria_active_descendant(mut self, active: bool) -> Self {
        self.aria_active_descendant = active;
        self
    }

    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    pub fn focus_handle(mut self, focus: &FocusHandle) -> Self {
        self.focus_handle = Some(focus.clone());
        self
    }

    pub fn scroll_into_view(mut self, scroll: &ScrollHandle) -> Self {
        self.scroll_handle = Some(scroll.clone());
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    pub fn on_click(
        mut self,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(on_click));
        self
    }

    pub fn on_hover(mut self, on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(on_hover));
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
        let focus_ring = crate::elevation::focus_ring_shadows(&self.theme, self.theme.bg_elev);
        let focus_border = self.theme.focus;

        let button = MonoButton::bare(self.id)
            .variant(MonoButtonVariant::Subtle)
            .build_base(&self.theme)
            .disabled(self.disabled)
            .role(self.role)
            .tab_stop(self.tab_stop)
            .w_full()
            .flex_shrink_0()
            .h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_10)
            .flex_row_dir(cx)
            .items_center()
            .justify_flex_start()
            .gap_2()
            .rounded(metrics::RADIUS_SM)
            .focus_visible(move |style| style.border_color(focus_border).shadow(focus_ring.clone()))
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
                            slot.child(
                                Icon::new(IconName::Check)
                                    .size(metrics::ICON_SIZE_SM)
                                    .text_color(fg),
                            )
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
                        .child(Icon::new(icon).size(metrics::ICON_SIZE_SM).text_color(
                            if self.disabled {
                                self.theme.fg_3
                            } else if self.destructive {
                                self.theme.err
                            } else {
                                self.theme.fg_2
                            },
                        )),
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
                        this.font_family(crate::theme::mono_font_family(cx))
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

impl std::fmt::Debug for ScrollMenuRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ScrollMenuRow")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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

/// Non-interactive muted section heading for `gpui_kit::component::menu::PopupMenu`.
pub fn mono_popup_menu_header(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: MonoTheme,
) -> PopupMenuItem {
    let id = id.into();
    let label = label.into();
    PopupMenuItem::element(move |_, cx| {
        div()
            .id(id.clone())
            .test_support()
            .cursor_default()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(theme.fg_3)
            .aria_label(label.clone())
            .child(label.clone().test_text(label.clone()))
    })
    .disabled(true)
}

type TrailingBuilder = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Compact `PopupMenu` item builder (rem-aligned with `PopupMenu`, single or two-line, stable ID).
///
/// Implements `Into<PopupMenuItem>` so callers can pass it directly to `PopupMenu::item(...)`.
pub struct MonoPopupMenuItem {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    subtitle: Option<SharedString>,
    icon: Option<IconName>,
    checked: Option<bool>,
    disabled: bool,
    destructive: bool,
    mono: bool,
    theme: MonoTheme,
    trailing: Option<TrailingBuilder>,
    action: Option<Box<dyn Action>>,
    on_click: Option<MenuClickHandler>,
}

impl std::fmt::Debug for MonoPopupMenuItem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoPopupMenuItem")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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
            theme,
            trailing: None,
            action: None,
            on_click: None,
        }
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<Option<IconName>>) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn checked(mut self, checked: impl Into<Option<bool>>) -> Self {
        self.checked = checked.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    /// Trailing element rendered at the logical end of a single-line menu row
    /// (for example a count badge, status indicator, or drill-in chevron).
    pub fn trailing(
        mut self,
        builder: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.trailing = Some(Rc::new(builder));
        self
    }

    pub fn action(mut self, action: Box<dyn Action>) -> Self {
        self.action = Some(action);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    pub fn into_item(self) -> PopupMenuItem {
        let id = self.id;
        let label = self.label;
        let effective_aria = self.aria_label.unwrap_or_else(|| label.clone());
        let inner_aria = effective_aria.clone();
        let subtitle = self.subtitle;
        let checked = self.checked;
        let disabled = self.disabled;
        let destructive = self.destructive;
        let mono = self.mono;
        let theme = self.theme;
        let trailing = self.trailing;
        let fg = if disabled {
            theme.fg_3
        } else if destructive {
            theme.err
        } else {
            theme.fg
        };

        let mut item = PopupMenuItem::element(move |window, cx| {
            let row = div()
                .id(id.clone())
                .test_support()
                .aria_label(inner_aria.clone())
                .when_some(checked, |this, c| this.aria_toggled(Toggled::from(c)))
                .when(!disabled, |this| this.cursor_pointer())
                .when(disabled, |this| this.cursor_default())
                .flex_1()
                .min_w_0();

            if let Some(sub) = &subtitle {
                row.flex()
                    .flex_col()
                    .gap(px(1.))
                    .py_0p5()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(fg)
                            .when(mono, |this| {
                                this.font_family(crate::theme::mono_font_family(cx))
                            })
                            .child(label.clone().test_text(label.clone())),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(theme.fg_3)
                            .child(sub.clone().test_text(sub.clone())),
                    )
                    .a11y_disabled(disabled)
                    .into_any_element()
            } else {
                let trailing_el = trailing.as_ref().map(|build| build(window, cx));
                // Inherit `PopupMenu`'s `rems(1.625)` row height and `.text_sm()` typography
                // so custom items stay pixel-identical in height and font size to built-in
                // `PopupMenuItem::Item` and `PopupMenuItem::Submenu` rows at any `rem_size`.
                row.flex_row_dir(cx)
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .text_color(fg)
                    .when(mono, |this| {
                        this.font_family(crate::theme::mono_font_family(cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(label.clone().test_text(label.clone())),
                    )
                    .when_some(trailing_el, |this, el| {
                        this.child(div().flex_shrink_0().child(el))
                    })
                    .a11y_disabled(disabled)
                    .into_any_element()
            }
        })
        .accessibility_label(effective_aria)
        .disabled(disabled);

        if let Some(icon) = self.icon {
            item = item.icon(Icon::new(icon).text_color(if disabled {
                theme.fg_3
            } else if destructive {
                theme.err
            } else {
                theme.fg_2
            }));
        }
        if let Some(checked) = checked {
            item = item.checked(checked);
        }
        if let Some(action) = self.action {
            item = item.action(action);
        }
        if let Some(on_click) = self.on_click {
            item = item.on_click(move |event, window, cx| on_click(event, window, cx));
        }
        item
    }
}

impl From<MonoPopupMenuItem> for PopupMenuItem {
    fn from(value: MonoPopupMenuItem) -> Self {
        value.into_item()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(260.))), |_, cx| {
                cx.new(|cx| MenuRowHarness {
                    menu_focus: cx.focus_handle(),
                    checked: true,
                    theme,
                })
            });

        let menu_focus = cx.update(|cx| entity.read(cx).menu_focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let check = window.find("row-check");
            assert_eq!(check.role(), Some(Role::MenuItemCheckBox));
            assert_eq!(check.checked(), Some(true));

            let radio = window.find("row-radio");
            assert_eq!(radio.role(), Some(Role::MenuItemRadio));
            assert_eq!(radio.checked(), Some(false));

            menu_focus.focus(window, cx);
            window.render_frame(cx);
            window.press("down", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));
            window.press("right", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));
            window.press("left", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("row-radio").focused(), Some(true));
            window.press("up", cx);
            assert_eq!(window.find("row-check").focused(), Some(true));

            window.click("row-check", cx);
            window.render_frame(cx);
            assert_eq!(window.find("row-check").checked(), Some(false));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn popup_menu_item_builders_render_headers_and_two_line_rows(cx: &mut TestAppContext) {
        use gpui_kit::base::test_support::texts;
        use gpui_kit::component::menu::PopupMenu;
        use gpui_kit::{Entity, Focusable as _, Subscription};

        struct PopupItemsHarness {
            menu: Entity<PopupMenu>,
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

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let clicks = Rc::new(std::cell::Cell::new(0));
        let clicks_clone = Rc::clone(&clicks);
        cx.update(|cx| {
            gpui_kit::init(cx);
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
            Some(size(px(360.), px(280.))),
            |window, cx| {
                let menu = PopupMenu::build(window, cx, move |menu, _, _| {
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
            assert!(window.find("pm-hdr").visible());
            assert_eq!(window.find("pm-high").checked(), Some(true));
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text() == "Thinks longer before answering")
            );
            window.click("pm-disabled", cx);
            window.render_frame(cx);
            assert_eq!(clicks.get(), 0);
            window.click("pm-high", cx);
            window.render_frame(cx);
            assert_eq!(clicks.get(), 1);
        })
        .unwrap();
    }
}
