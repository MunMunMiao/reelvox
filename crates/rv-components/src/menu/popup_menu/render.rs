//! Render and `Positioner::on_position` geometry pass for [`MonoPopupMenu`].

use std::rc::Rc;

use gpui_kit::base::{
    A11yDisabledExt as _, Align, ElementExt as _, LayoutDirection, LogicalStyledExt as _,
    POPUP_PRIORITY, Placement, Positioner, Side, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Bounds, Context, IntoElement, MouseButton, ParentElement, Pixels, Render, Role, SharedString,
    Styled, Toggled, Window, div, point, px, size,
};
use rv_core::ElevationLevel;

use super::{MonoPopupMenu, PopupEntry, ResolvedSubmenuGeometry};
use crate::menu_row::{MonoPopupMenuItem, mono_menu_separator};
use rv_ui_kit::cdk::overlay::{OverlayRegistry, OverlayScopeElement};
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::metrics;

const SUBMENU_OFFSET: Pixels = px(2.);
const MIN_SCROLL_BODY_H: Pixels = px(48.);

impl MonoPopupMenu {
    fn render_item_row(
        &self,
        ix: usize,
        item: &MonoPopupMenuItem,
        reserve_left_check: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = self.theme;
        if item.is_header {
            let label = item.label.clone();
            return div()
                .id(item.id.clone())
                .test_support()
                .cursor_default()
                .px(metrics::SPACE_8)
                .h(metrics::CONTROL_H_XS)
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_XS)
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme.fg_3)
                .aria_label(label.clone())
                .child(label.clone().test_text(label))
                .into_any_element();
        }

        let selected = self.selected_ix == Some(ix);
        let disabled = item.disabled;
        let destructive = item.destructive;
        let checked = item.checked;
        let check_on = checked == Some(true);
        let check_left = matches!(self.check_side, Side::Left);
        let fg = if disabled {
            theme.fg_3
        } else if destructive {
            theme.err
        } else {
            theme.fg
        };
        let icon_color = if disabled {
            theme.fg_3
        } else if destructive {
            theme.err
        } else {
            theme.fg_2
        };
        let highlight_bg = if destructive {
            theme.err_bg
        } else {
            theme.surface_menu_hover
        };
        let bg = if selected && !disabled {
            highlight_bg
        } else {
            gpui_kit::transparent_black()
        };
        let aria = item
            .aria_label
            .clone()
            .unwrap_or_else(|| item.label.clone());
        let trailing_el = item.trailing.as_ref().map(|build| build(window, cx));
        let view_click = cx.entity();

        let mut row = div()
            .id(item.id.clone())
            .test_support()
            .role(Role::MenuItem)
            .aria_label(aria)
            .when(selected && !disabled, |el| el.aria_active_descendant())
            .when_some(checked, |el, c| el.aria_toggled(Toggled::from(c)))
            .when(!disabled, |el| el.cursor_pointer())
            .when(disabled, |el| el.cursor_default().opacity(0.55))
            .w_full()
            .flex_shrink_0()
            .px(metrics::SPACE_8)
            .rounded(metrics::RADIUS_SM)
            .bg(bg)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(fg)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.handle_item_hover(ix, *hovered, window, cx);
            }));

        if !disabled {
            row = row
                .hover(move |s| s.bg(highlight_bg))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    view_click.update(cx, |this, cx| {
                        this.activate_entry(ix, event, window, cx);
                    });
                });
        }

        if item.subtitle.is_some() {
            row = row.min_h(metrics::MENU_ROW_H).py(metrics::SPACE_4);
        } else {
            row = row.h(metrics::MENU_ROW_H);
        }

        if check_left && (check_on || reserve_left_check) {
            row = row.child(
                div()
                    .w(metrics::ICON_SIZE_SM)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(check_on, |slot| {
                        slot.child(Icon::new(IconName::Check).small().text_color(fg))
                    }),
            );
        }

        if let Some(icon) = item.icon {
            row = row.child(Icon::new(icon).small().text_color(icon_color));
        }

        if let Some(sub) = &item.subtitle {
            let label = item.label.clone();
            let sub = sub.clone();
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(item.mono, |el| {
                                el.font_family(rv_ui_kit::theme::mono_font_family(cx))
                            })
                            .child(label.clone().test_text(label)),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg_3)
                            .child(sub.clone().test_text(sub)),
                    ),
            );
        } else {
            let label = item.label.clone();
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(item.mono, |el| {
                        el.font_family(rv_ui_kit::theme::mono_font_family(cx))
                    })
                    .child(label.clone().test_text(label)),
            );
        }

        if let Some(trailing) = trailing_el {
            row = row.child(div().flex_shrink_0().child(trailing));
        }

        if !check_left && check_on {
            row = row.child(Icon::new(IconName::Check).small().text_color(fg));
        }

        row.a11y_disabled(disabled).into_any_element()
    }

    fn render_submenu_row(
        &self,
        ix: usize,
        label: &SharedString,
        icon: Option<IconName>,
        disabled: bool,
        bounds_cell: &Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
        reserve_left_check: bool,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = self.theme;
        let is_open = self.active_submenu_ix == Some(ix);
        let selected = self.selected_ix == Some(ix) || is_open;
        let fg = if disabled { theme.fg_3 } else { theme.fg };
        let icon_color = if disabled { theme.fg_3 } else { theme.fg_2 };
        let bg = if selected && !disabled {
            theme.surface_menu_hover
        } else {
            gpui_kit::transparent_black()
        };
        let hover_bg = theme.surface_menu_hover;
        let chevron = if LayoutDirection::global(cx).is_rtl() {
            IconName::ChevronLeft
        } else {
            IconName::ChevronRight
        };
        let measure_cell = Rc::clone(bounds_cell);
        let view_click = cx.entity();
        let label_copy = label.clone();

        let mut row = div()
            .id(("submenu-trigger", ix))
            .test_support()
            .relative()
            .role(Role::MenuItem)
            .aria_label(label_copy.clone())
            .aria_expanded(is_open)
            .when(selected && !disabled, |el| el.aria_active_descendant())
            .when(!disabled, |el| el.cursor_pointer())
            .when(disabled, |el| el.cursor_default().opacity(0.55))
            .w_full()
            .flex_shrink_0()
            .h(metrics::MENU_ROW_H)
            .px(metrics::SPACE_8)
            .rounded(metrics::RADIUS_SM)
            .bg(bg)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(fg)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.handle_submenu_hover(ix, *hovered, window, cx);
            }));

        if !disabled {
            row = row
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    view_click.update(cx, |this, cx| {
                        this.activate_entry(ix, event, window, cx);
                    });
                });
        }

        if matches!(self.check_side, Side::Left) && reserve_left_check {
            row = row.child(div().w(metrics::ICON_SIZE_SM).flex_shrink_0());
        }
        if let Some(icon) = icon {
            row = row.child(Icon::new(icon).small().text_color(icon_color));
        }

        row.child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label_copy.clone().test_text(label_copy)),
        )
        .child(Icon::new(chevron).small().text_color(icon_color))
        .on_prepaint(move |bounds, window, _| {
            let was_none = measure_cell.replace(Some(bounds)).is_none();
            if was_none && is_open {
                window.request_animation_frame();
            }
        })
        .a11y_disabled(disabled)
        .into_any_element()
    }
}

impl Render for MonoPopupMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let in_modal = OverlayRegistry::is_inside_modal_scope(cx);
        let reserve_left_check = matches!(self.check_side, Side::Left)
            && self
                .entries
                .iter()
                .any(|e| matches!(e, PopupEntry::Item(it) if it.checked.is_some()));

        let mut rows = Vec::with_capacity(self.entries.len());
        for ix in 0..self.entries.len() {
            let rendered = match &self.entries[ix] {
                PopupEntry::Separator => mono_menu_separator(&theme).into_any_element(),
                PopupEntry::Item(item) => {
                    let snapshot = MonoPopupMenuItem {
                        id: item.id.clone(),
                        label: item.label.clone(),
                        aria_label: item.aria_label.clone(),
                        subtitle: item.subtitle.clone(),
                        icon: item.icon,
                        checked: item.checked,
                        disabled: item.disabled,
                        destructive: item.destructive,
                        mono: item.mono,
                        is_header: item.is_header,
                        theme: item.theme,
                        trailing: item.trailing.clone(),
                        action: item.action.as_ref().map(|a| a.boxed_clone()),
                        on_click: item.on_click.clone(),
                    };
                    self.render_item_row(ix, &snapshot, reserve_left_check, window, cx)
                }
                PopupEntry::Submenu {
                    label,
                    icon,
                    disabled,
                    bounds_cell,
                    ..
                } => {
                    let label = label.clone();
                    let icon = *icon;
                    let disabled = *disabled;
                    let cell = Rc::clone(bounds_cell);
                    self.render_submenu_row(
                        ix,
                        &label,
                        icon,
                        disabled,
                        &cell,
                        reserve_left_check,
                        cx,
                    )
                }
            };
            rows.push(rendered);
        }

        let open_submenu_overlay = self.active_submenu_ix.and_then(|sub_ix| {
            let Some(PopupEntry::Submenu {
                disabled: false,
                child,
                bounds_cell,
                submenu_geo,
                ..
            }) = self.entries.get(sub_ix)
            else {
                return None;
            };
            let raw = bounds_cell.get()?;
            let child = child.clone();
            let geo_cell = Rc::clone(submenu_geo);
            let child_depth = self.depth + 1;
            let preferred_side = if LayoutDirection::global(cx).is_rtl() {
                Placement::Left
            } else {
                Placement::Right
            };
            let rem = window.rem_size();
            let pad_x = metrics::SPACE_6.to_pixels(rem) + px(1.);
            let pad_y = metrics::SPACE_6.to_pixels(rem) + px(1.);
            let margin = metrics::SPACE_8.to_pixels(rem);
            let anchor = Bounds {
                origin: point(raw.origin.x - pad_x, raw.origin.y - pad_y),
                size: size(raw.size.width + pad_x * 2.0, raw.size.height),
            };
            let parent_overlay = OverlayRegistry::current_overlay_parent(cx);
            let scoped_child =
                OverlayScopeElement::new(parent_overlay, in_modal, child.into_any_element());
            let submenu_content = div().absolute().size_0().child(
                Positioner::side(anchor)
                    .placement(preferred_side)
                    .align(Align::Start)
                    .offset(SUBMENU_OFFSET)
                    .margin(margin)
                    .occlude()
                    .on_position(move |resolved| {
                        geo_cell.set(Some(ResolvedSubmenuGeometry {
                            bounds: resolved.bounds,
                            side: resolved.placement.unwrap_or(preferred_side),
                        }));
                    })
                    .child(scoped_child),
            );
            let overlay = ElementPortal::new(submenu_content)
                .priority(POPUP_PRIORITY + child_depth)
                .extend_beyond_window(true)
                .background_gate(in_modal)
                .build(window);
            Some(overlay)
        });

        let pad_v = metrics::SPACE_6.to_pixels(window.rem_size()) * 2.0;
        let inner_max_h = self
            .max_h
            .map(|max_h| (max_h - pad_v).max(MIN_SCROLL_BODY_H));

        let list = if self.scrollable {
            div()
                .id("menu-scroll-body")
                .flex()
                .flex_col()
                .w_full()
                .children(rows)
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handle)
                .when_some(inner_max_h, |el, h| el.max_h(h))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .w_full()
                .children(rows)
                .into_any_element()
        };

        div()
            .id(self.surface_id.clone())
            .test_support()
            .role(Role::Menu)
            .when_some(self.accessibility_label.clone(), |el, label| {
                el.aria_label(label)
            })
            .track_focus(&self.focus_handle)
            .key_context("MonoPopupMenu")
            .occlude()
            .text_start(cx)
            .flex()
            .flex_col()
            .py(metrics::SPACE_6)
            .px(metrics::SPACE_6)
            .when_some(self.min_w, |el, w| el.min_w(w))
            .when_some(self.max_w, |el, w| el.max_w(w))
            .bg(theme.bg_elev)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(metrics::RADIUS_LG)
            .shadow(rv_ui_kit::elevation::elevation_shadows(
                ElevationLevel::Popover,
                &theme,
            ))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_move(cx.listener(Self::handle_mouse_move))
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(list)
            .when_some(open_submenu_overlay, |el, sub| el.child(sub))
    }
}
