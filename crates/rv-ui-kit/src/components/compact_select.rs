//! [`compact_select`]: a small dropdown picker on a [`BuiltButton`] trigger.
//!
//! The trigger (usually a [`super::MonoButton`]) gains a caret and opens a scrollable
//! [`PopupMenu`](gpui_kit::component::menu::PopupMenu) of checkable rows whose long labels
//! truncate. Picking a row calls `on_select` with its value; an empty option list disables
//! the trigger.

use super::BuiltButton;
use super::overlay_layer::OverlayLayerRegistry;
use crate::theme::MonoTheme;
use gpui_kit::base::{Disableable as _, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, App, IntoElement, ParentElement, SharedString, Styled, Toggled, div, px};
use std::rc::Rc;

/// Picker menus stay within a 240 px square; rows inside truncate at 208 px.
const PICKER_MENU_MAX: gpui_kit::Pixels = px(240.);
const PICKER_ROW_MAX_W: gpui_kit::Pixels = px(208.);

/// Options are `(element id, label, value, checked)`.
pub fn compact_select<T: Copy + 'static>(
    trigger: BuiltButton,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    // GPUI's Popover mirrors logical anchors in RTL.
    compact_select_with_anchor(trigger, Anchor::TopLeft, options, theme, on_select)
}

/// Like [`compact_select`], anchored to the logical end edge (`TopRight` in LTR, `TopLeft` in
/// RTL) so dropdowns inside right-aligned popovers open inward and stay inside the viewport.
pub fn compact_select_end<T: Copy + 'static>(
    trigger: BuiltButton,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    compact_select_with_anchor(trigger, Anchor::TopRight, options, theme, on_select)
}

fn compact_select_with_anchor<T: Copy + 'static>(
    mut trigger: BuiltButton,
    anchor: Anchor,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    let menu_id = trigger
        .interactivity()
        .element_id
        .clone()
        .unwrap_or_else(|| 0.into());
    trigger
        .dropdown_caret(true)
        .disabled(options.is_empty())
        .dropdown_menu_with_anchor(anchor, move |menu, window, cx| {
            super::dismiss_popup_menu_on_modal(window, cx);
            options.iter().cloned().fold(
                menu.max_w(PICKER_MENU_MAX)
                    .max_h(PICKER_MENU_MAX)
                    .scrollable(true),
                |menu, (id, label, value, selected)| {
                    let on_select = on_select.clone();
                    // Keep an explicit inner max width so `PopupMenu::ElementItem`'s
                    // `h_flex()` still truncates 150-char playlist names cleanly.
                    menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            div()
                                .id(SharedString::from(id.clone()))
                                .test_support()
                                .aria_label(SharedString::from(label.clone()))
                                .aria_toggled(Toggled::from(selected))
                                .cursor_pointer()
                                .min_w(px(0.))
                                .max_w(PICKER_ROW_MAX_W)
                                .flex_row_dir(cx)
                                .items_center()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(theme.fg)
                                .child(label.clone().test_text(label.clone()))
                        })
                        .checked(selected)
                        .on_click(move |_, _, cx| on_select(value, cx)),
                    )
                },
            )
        })
        .on_open_change(move |&open, window, cx| {
            OverlayLayerRegistry::set_dropdown_menu_open(window, menu_id.clone(), open, cx);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{components::MonoButton, theme::apply_theme_to_gpui};
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{Context, Render, TestAppContext, Window, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct Picker(MonoTheme, bool);
    impl Render for Picker {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let trigger = MonoButton::new("picker", "Pick").build(&self.0, cx);
            let options = vec![("choice".into(), "A wider menu option".into(), 1, true)];
            let picker = if self.1 {
                compact_select_end(trigger, options, self.0, |_, _| {}).into_any_element()
            } else {
                compact_select(trigger, options, self.0, |_, _| {}).into_any_element()
            };
            div()
                .size_full()
                .p_4()
                .flex()
                .justify_center()
                .items_start()
                .child(picker)
        }
    }

    #[gpui_kit::test]
    fn picker_menu_aligns_with_both_logical_edges(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            for end in [false, true] {
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    apply_theme_to_gpui(
                        ColorThemeId::StudioStone,
                        ThemePreference::Light,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme =
                    MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
                let window = cx.open_window(size(px(600.), px(300.)), |_, _| Picker(theme, end));
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    let trigger = window.find("picker").bounds();
                    window.click("picker", cx);
                    window.render_frame(cx);
                    let option = window.find("choice").bounds();
                    let row = window
                        .find_all_by_role(gpui_kit::Role::MenuItem)
                        .into_iter()
                        .next()
                        .expect("popup menu row")
                        .bounds();
                    assert!(option.origin.y >= trigger.bottom());
                    assert!(
                        (row.size.height - gpui_kit::rems(1.625).to_pixels(window.rem_size()))
                            .abs()
                            <= px(1.),
                        "compact_select row must match PopupMenu's rem-based item height"
                    );
                    if (locale == Locale::Ar) != end {
                        assert!(option.origin.x < trigger.origin.x);
                        assert!(option.right() <= trigger.right());
                    } else {
                        assert!(option.origin.x >= trigger.origin.x);
                        assert!(option.right() > trigger.right());
                    }
                })
                .unwrap();
            }
        }
    }
}
