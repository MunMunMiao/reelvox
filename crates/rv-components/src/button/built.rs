//! Stateful built button element [`BuiltButton`] returned by [`super::MonoButton::build`].

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{
    A11yDisabledExt as _, Button as BaseButton, Disableable, FocusableExt, LogicalStyledExt as _,
    Placement, RoleOverride, Selectable, TestSupportExt as _, TestTextExt,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AbsoluteLength, Action, Anchor, AnyElement, App, ClickEvent, DefiniteLength, ElementId,
    FocusHandle, InteractiveElement as _, Interactivity, IntoElement, MouseButton, ParentElement,
    Refineable as _, Rems, RenderOnce, Role, SharedString, StatefulInteractiveElement as _,
    StyleRefinement, Styled, Toggled, Transformation, Window, accesskit, div, px, relative, size,
};

use super::dropdown::MonoDropdownButton;
use super::interaction::{resolve_loading_spinner_visible, wire_press_handlers};
use super::variants::{
    paint_base_variant, paint_disabled_override, variant_press_colors, with_focus_ring,
};
use super::{
    ClickHandler, Content, MonoButton, MonoButtonLoadingPlacement, MonoButtonVariant,
    PRESS_SCALE_DELTA,
};
use crate::control_size::ControlSize;
use crate::menu::MonoMenu;
use crate::spinner::MonoSpinner;
use crate::tooltip::build_shell_tooltip;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::MonoPressState;
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Pure `GPUI + gpui_kit::base::Button` element returned by [`MonoButton::build`].
#[derive(IntoElement)]
pub struct BuiltButton {
    pub(super) id: ElementId,
    pub(super) inner: BaseButton,
    pub(super) theme: MonoTheme,
    pub(super) variant: MonoButtonVariant,
    pub(super) size: ControlSize,
    pub(super) content: Content,
    pub(super) label: SharedString,
    pub(super) a11y_name: SharedString,
    pub(super) icon_override: Option<Icon>,
    pub(super) leading_element: Option<AnyElement>,
    pub(super) trailing_icon: Option<IconName>,
    pub(super) icon_size: Option<DefiniteLength>,
    pub(super) tooltip_text: Option<SharedString>,
    pub(super) pill: bool,
    pub(super) focus_ring_enabled: bool,
    pub(super) focusable: bool,
    pub(super) focusable_when_disabled: bool,
    pub(super) focus_handle: Option<FocusHandle>,
    pub(super) disabled: bool,
    pub(super) loading: bool,
    pub(super) loading_placement: MonoButtonLoadingPlacement,
    pub(super) loading_delay: Duration,
    pub(super) selected: bool,
    pub(super) open: bool,
    pub(super) toggled: Option<bool>,
    pub(super) dropdown_caret: bool,
    pub(super) compact: bool,
    pub(super) extra_children: Vec<AnyElement>,
    pub(super) on_click_handlers: Vec<ClickHandler>,
}

impl_debug_non_exhaustive!(BuiltButton, id, disabled, loading);

impl BuiltButton {
    delegate_inner! { inner;
        on_hover(handler: impl Fn(&bool, &mut Window, &mut App) + 'static);
        aria_expanded(expanded: bool);
        tab_index(tab_index: isize);
        tab_stop(tab_stop: bool);
    }

    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle.clone());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click_handlers.push(Rc::new(handler));
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click_handlers
            .push(Rc::new(move |_, window, cx| handler(window, cx)));
        self
    }

    pub fn pill(mut self, pill: bool) -> Self {
        self.pill = pill;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_a11y_action(
        mut self,
        action: accesskit::Action,
        listener: impl FnMut(Option<&accesskit::ActionData>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self.inner.on_a11y_action(action, listener);
        self
    }

    pub fn role(mut self, role: impl Into<RoleOverride>) -> Self {
        self.inner = self.inner.role(role);
        self
    }

    pub fn outline(self) -> Self {
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.label = label.clone();
        self.a11y_name = label;
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon_override = Some(icon.into());
        self
    }

    /// Replaces the leading icon slot with a custom element (e.g. concurrent icon cross-morph).
    pub(crate) fn leading_element(mut self, element: impl IntoElement) -> Self {
        self.leading_element = Some(element.into_any_element());
        self
    }

    pub fn trailing_icon(mut self, icon: IconName) -> Self {
        self.trailing_icon = Some(icon);
        self
    }

    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    pub fn focusable_when_disabled(mut self, enabled: bool) -> Self {
        self.focusable_when_disabled = enabled;
        self
    }

    pub fn loading_placement(mut self, placement: MonoButtonLoadingPlacement) -> Self {
        self.loading_placement = placement;
        self
    }

    pub fn loading_delay(mut self, delay: Duration) -> Self {
        self.loading_delay = delay;
        self
    }

    pub fn accessibility_id(self, _id: impl Into<SharedString>) -> Self {
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_name = label.into();
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        let tip = tooltip.into();
        self.tooltip_text = (!tip.is_empty()).then_some(tip);
        self
    }

    pub fn tooltip_placement(self, _placement: Placement) -> Self {
        self
    }

    pub fn tooltip_show_delay(self, _delay: Duration) -> Self {
        self
    }

    pub fn tooltip_with_action(
        mut self,
        tooltip: impl Into<SharedString>,
        _action: &dyn Action,
        _context: Option<&str>,
    ) -> Self {
        let tip = tooltip.into();
        self.tooltip_text = (!tip.is_empty()).then_some(tip);
        self
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn dropdown_caret(mut self, dropdown_caret: bool) -> Self {
        self.dropdown_caret = dropdown_caret;
        self
    }

    pub fn toggled(mut self, toggled: bool) -> Self {
        self.toggled = Some(toggled);
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Attaches a pure-GPUI [`MonoMenu`] dropdown anchored to the start edge of this button.
    pub fn dropdown_menu(
        self,
        build: impl Fn(MonoMenu, &mut Window, &mut App) -> MonoMenu + 'static,
    ) -> MonoDropdownButton {
        self.dropdown_menu_with_anchor(Anchor::TopLeft, build)
    }

    /// Attaches a pure-GPUI [`MonoMenu`] dropdown anchored to `anchor`.
    pub fn dropdown_menu_with_anchor(
        self,
        anchor: Anchor,
        build: impl Fn(MonoMenu, &mut Window, &mut App) -> MonoMenu + 'static,
    ) -> MonoDropdownButton {
        MonoDropdownButton {
            button: self,
            anchor,
            build: Rc::new(build),
            on_open_change: None,
        }
    }

    fn resolve_loading_placement(&self) -> MonoButtonLoadingPlacement {
        match self.loading_placement {
            MonoButtonLoadingPlacement::Auto => match &self.content {
                Content::Label(lead)
                    if self.icon_override.is_some()
                        || self.leading_element.is_some()
                        || lead.is_some() =>
                {
                    MonoButtonLoadingPlacement::Start
                }
                _ => MonoButtonLoadingPlacement::Overlay,
            },
            explicit => explicit,
        }
    }

    fn spinner_rems(&self) -> Rems {
        match self.icon_size {
            Some(DefiniteLength::Absolute(AbsoluteLength::Rems(r))) => r,
            _ => self.size.icon_rems(),
        }
    }
}

impl Disableable for BuiltButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl FocusableExt for BuiltButton {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.focus_ring_enabled
    }
}

impl Selectable for BuiltButton {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }

    fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    fn is_open(&self) -> bool {
        self.open
    }
}

impl Styled for BuiltButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl ParentElement for BuiltButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}

impl gpui_kit::InteractiveElement for BuiltButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}

impl RenderOnce for BuiltButton {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut instance_style = StyleRefinement::default();
        std::mem::swap(self.inner.style(), &mut instance_style);

        let show_spinner =
            resolve_loading_spinner_visible(&self.id, self.loading, self.loading_delay, window, cx);
        let resolved_placement = self.resolve_loading_placement();
        let spinner_rems = self.spinner_rems();
        let effective_disabled = self.disabled || self.loading;
        let is_selected = self.selected || self.toggled == Some(true) || self.open;
        let height = self.size.height();
        let (padding, font_size) = self.size.label_metrics();
        let pad_x = if self.compact {
            metrics::SPACE_6
        } else {
            padding
        };

        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let press_state = window.use_keyed_state((self.id.clone(), "press"), cx, |_, _| {
            MonoPressState::enter_and_space()
        });
        let focused = focus_handle.is_focused(window);
        if !focused && press_state.read(cx).is_active() {
            press_state.update(cx, |s, _| {
                s.sync_focused(false);
            });
        }
        let is_pressed = !effective_disabled && press_state.read(cx).is_active();
        let press_t = if !effective_disabled && motion::should_animate(cx) {
            motion::sample_bool(
                (self.id.clone(), "press-t"),
                is_pressed,
                motion::transition_fast(),
                window,
                cx,
            )
        } else if is_pressed {
            1.0
        } else {
            0.0
        };
        let icon_scale = 1.0 - PRESS_SCALE_DELTA * press_t;
        let scale_icon = |icon: Icon| -> Icon {
            if press_t > 0.0 {
                icon.transform(Transformation::scale(size(icon_scale, icon_scale)))
            } else {
                icon
            }
        };

        let sp_id = (self.id.clone(), "spinner");
        let make_spinner = || MonoSpinner::new(sp_id.clone()).custom_size(spinner_rems);

        let is_overlay = show_spinner && resolved_placement == MonoButtonLoadingPlacement::Overlay;
        let mut content_children: Vec<AnyElement> = Vec::new();
        let mut content_is_icon_only = false;
        let mut content_is_bare = false;
        match self.content {
            Content::IconOnly(icon) => {
                content_is_icon_only = true;
                if let Some(custom_el) = self.leading_element {
                    if is_overlay {
                        content_children.push(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.0)
                                .child(custom_el)
                                .into_any_element(),
                        );
                        content_children.push(spinner_overlay(make_spinner()).into_any_element());
                    } else if show_spinner {
                        content_children.push(make_spinner().into_any_element());
                    } else {
                        content_children.push(custom_el);
                    }
                } else {
                    let icon_el = if let Some(custom_icon) = self.icon_override {
                        scale_icon(custom_icon)
                    } else {
                        scale_icon(MonoButton::glyph(self.size, self.icon_size, icon))
                    };
                    if is_overlay {
                        content_children.push(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.0)
                                .child(icon_el)
                                .into_any_element(),
                        );
                        content_children.push(spinner_overlay(make_spinner()).into_any_element());
                    } else if show_spinner {
                        content_children.push(make_spinner().into_any_element());
                    } else {
                        content_children.push(icon_el.into_any_element());
                    }
                }
            }
            Content::Label(lead_icon) => {
                let mut inner_row = div()
                    .min_w_0()
                    .max_w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_center()
                    .gap(metrics::SPACE_4)
                    .when(is_overlay, |row| row.opacity(0.0));

                if show_spinner && resolved_placement == MonoButtonLoadingPlacement::Start {
                    inner_row = inner_row.child(make_spinner());
                } else if let Some(custom_el) = self.leading_element {
                    inner_row = inner_row.child(custom_el);
                } else if let Some(custom_icon) = self.icon_override {
                    inner_row = inner_row.child(scale_icon(custom_icon));
                } else if let Some(icon) = lead_icon {
                    inner_row = inner_row.child(scale_icon(MonoButton::glyph(
                        self.size,
                        self.icon_size,
                        icon,
                    )));
                }

                if !self.label.is_empty() {
                    inner_row = inner_row.child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .line_height(relative(1.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .test_text(self.label.clone())
                            .child(self.label),
                    );
                }

                if show_spinner && resolved_placement == MonoButtonLoadingPlacement::End {
                    inner_row = inner_row.child(make_spinner());
                } else if let Some(trailing) = self.trailing_icon {
                    inner_row = inner_row.child(scale_icon(MonoButton::glyph(
                        self.size,
                        self.icon_size,
                        trailing,
                    )));
                }

                if !self.extra_children.is_empty() {
                    inner_row = inner_row.children(self.extra_children);
                }
                if self.dropdown_caret {
                    inner_row =
                        inner_row.child(scale_icon(Icon::new(IconName::ChevronDown).xsmall()));
                }

                content_children.push(inner_row.into_any_element());
                if is_overlay {
                    content_children.push(spinner_overlay(make_spinner()).into_any_element());
                }
            }
            Content::Custom => {
                let mut inner_row = div()
                    .min_w_0()
                    .max_w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_center()
                    .gap(metrics::SPACE_4)
                    .when(is_overlay, |row| row.opacity(0.0))
                    .children(self.extra_children);
                if self.dropdown_caret {
                    inner_row =
                        inner_row.child(scale_icon(Icon::new(IconName::ChevronDown).xsmall()));
                }
                content_children.push(inner_row.into_any_element());
                if is_overlay {
                    content_children.push(spinner_overlay(make_spinner()).into_any_element());
                }
            }
            Content::Bare => {
                content_is_bare = true;
                content_children.extend(self.extra_children);
                if self.dropdown_caret {
                    content_children.push(
                        scale_icon(Icon::new(IconName::ChevronDown).xsmall()).into_any_element(),
                    );
                }
            }
        }

        let track_focus = self.focusable;
        if self.disabled && self.focusable_when_disabled {
            let focus_border = self.theme.focus;
            let mut el = div()
                .id(self.id)
                .test_support()
                .when(track_focus, |d| d.track_focus(&focus_handle.tab_stop(true)))
                .role(Role::Button)
                .aria_label(self.a11y_name)
                .when_some(self.toggled, |d, t| d.aria_toggled(Toggled::from(t)))
                .rounded(if self.pill {
                    metrics::RADIUS_FULL
                } else {
                    self.size.radius()
                })
                .h(height)
                .flex()
                .flex_row_dir(cx)
                .items_center()
                .justify_center()
                .line_height(relative(1.0))
                .text_size(font_size)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .when(self.focus_ring_enabled, move |d| {
                    d.focus_visible(move |s| {
                        s.border(rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX)
                            .border_color(focus_border)
                    })
                })
                .when(content_is_icon_only, |d| d.w(height).px(px(0.)).relative())
                .when(!content_is_icon_only && !content_is_bare, |d| {
                    d.px(pad_x).relative()
                })
                .when(self.loading, |d| {
                    d.a11y_synthetic_children(|b| b.parent_node().set_busy())
                })
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .children(content_children);
            el = paint_disabled_override(el, self.variant, &self.theme);
            if let Some(tip) = self.tooltip_text {
                el = el.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx));
            }
            el.style().refine(&instance_style);
            return el.cursor_default().a11y_disabled(true).into_any_element();
        }

        let mut base = self
            .inner
            .disabled(self.disabled)
            .focusable(track_focus)
            .when(track_focus, |b| b.track_focus(&focus_handle))
            .selected(is_selected)
            .open(self.open)
            .role(Role::Button)
            .accessibility_label(self.a11y_name)
            .when_some(self.toggled, |el, t| el.aria_toggled(Toggled::from(t)));

        if self.focus_ring_enabled {
            base = with_focus_ring(base, self.variant, &self.theme);
        } else {
            base = base.border_1().border_color(gpui_kit::transparent_black());
        }

        let interactive = !effective_disabled;
        base = paint_base_variant(base, self.variant, &self.theme, interactive)
            .rounded(if self.pill {
                metrics::RADIUS_FULL
            } else {
                self.size.radius()
            })
            .h(height)
            .flex()
            .flex_row_dir(cx)
            .items_center()
            .justify_center()
            .line_height(relative(1.0))
            .text_size(font_size)
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .when(content_is_icon_only, |b| b.w(height).px(px(0.)).relative())
            .when(!content_is_icon_only && !content_is_bare, |b| {
                b.px(pad_x).relative()
            })
            .children(content_children);

        if self.loading {
            base = base
                .a11y_synthetic_children(|b| b.parent_node().set_busy())
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                });
            if !self.disabled {
                base = base.opacity(0.85);
            }
        }

        if is_selected
            && matches!(
                self.variant,
                MonoButtonVariant::Ghost | MonoButtonVariant::Subtle
            )
        {
            base = base.bg(self.theme.bg_sel).text_color(self.theme.fg);
        }

        if interactive
            && press_t > 0.0
            && let Some((rest_bg, active_bg)) = variant_press_colors(self.variant, &self.theme)
        {
            base = base.bg(rest_bg.lerp(&active_bg, press_t));
        }

        if interactive {
            base = wire_press_handlers(
                base,
                press_state,
                focus_handle,
                track_focus,
                self.on_click_handlers,
            );
        }

        if let Some(tip) = self.tooltip_text
            && !effective_disabled
        {
            base = base.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx));
        }

        // Apply caller StyleRefinement overrides before cursor enforcement.
        base.style().refine(&instance_style);

        let base = if effective_disabled {
            base.cursor_default()
        } else if base.style().mouse_cursor.is_none() {
            base.cursor_pointer()
        } else {
            base
        };

        base.into_any_element()
    }
}

fn spinner_overlay(spinner: MonoSpinner) -> gpui_kit::Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(spinner)
}
