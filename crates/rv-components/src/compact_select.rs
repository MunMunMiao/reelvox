//! [`MonoDropdownSelect`] & [`compact_select`]: pure-GPUI dropdown pickers backed by [`MonoMenu`](crate::MonoMenu).
//!
//! Supports fixed-width Settings dropdowns (`MonoDropdownSelect`), per-option disabled states,
//! leading vector icons, trailing badges, logical edge anchoring, and preserves caller-set
//! trigger disabled states (never clobbering `.disabled(true)` when `options` is non-empty).

use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt as _, TestTextExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, ElementId, FocusHandle, IntoElement, ParentElement as _, Pixels, RenderOnce,
    SharedString, Styled as _, Transformation, Window, div, px, radians, relative,
};

use super::badges::{BadgeVariant, StatusBadge};
use super::button::{BuiltButton, MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use super::menu::MenuInitialSelection;
use super::menu_row::MonoPopupMenuItem;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Picker menus stay within a 260 px width / 280 px height scrollable viewport.
const PICKER_MENU_MAX_W: Pixels = px(260.);
const PICKER_MENU_MAX_H: Pixels = px(280.);

/// One option inside [`MonoDropdownSelect`].
#[derive(Clone, Debug)]
pub struct SelectOption<T: Clone + 'static> {
    pub id: SharedString,
    pub label: SharedString,
    pub value: T,
    pub selected: bool,
    pub disabled: bool,
    pub icon: Option<IconName>,
    pub badge: Option<(SharedString, SharedString, BadgeVariant, bool)>,
}

impl<T: Clone + 'static> SelectOption<T> {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: T,
        selected: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value,
            selected,
            disabled: false,
            icon: None,
            badge: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Attaches a trailing [`StatusBadge`] (for example Linux ALSA `hw:` or `需要 FFmpeg`).
    pub fn badge(
        mut self,
        badge_id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        variant: BadgeVariant,
        mono: bool,
    ) -> Self {
        self.badge = Some((badge_id.into(), label.into(), variant, mono));
        self
    }
}

type SelectHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// Standardized pure-GPUI dropdown picker (`Field` / `Secondary` / `Ghost` trigger + `MonoMenu`).
///
/// Replaces ad-hoc `settings_dropdown_select` and per-plugin `.dropdown_menu_with_anchor` wrappers.
#[derive(IntoElement)]
pub struct MonoDropdownSelect<T: Clone + 'static> {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    leading_icon: Option<IconName>,
    variant: MonoButtonVariant,
    size: ControlSize,
    anchor: Anchor,
    trigger_width: Option<Pixels>,
    min_menu_width: Option<Pixels>,
    max_menu_width: Pixels,
    max_menu_height: Pixels,
    disabled: bool,
    loop_focus: bool,
    focus_handle: Option<FocusHandle>,
    options: Vec<SelectOption<T>>,
    theme: MonoTheme,
    on_select: Option<SelectHandler<T>>,
}

impl<T: Clone + 'static> std::fmt::Debug for MonoDropdownSelect<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonoDropdownSelect")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + 'static> MonoDropdownSelect<T> {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        options: Vec<SelectOption<T>>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            leading_icon: None,
            variant: MonoButtonVariant::Field,
            size: ControlSize::Default,
            anchor: Anchor::TopLeft,
            trigger_width: None,
            min_menu_width: None,
            max_menu_width: PICKER_MENU_MAX_W,
            max_menu_height: PICKER_MENU_MAX_H,
            disabled: false,
            loop_focus: true,
            focus_handle: None,
            options,
            theme,
            on_select: None,
        }
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    pub fn variant(mut self, variant: MonoButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// Anchors the popup to the logical trailing edge (`TopRight` in LTR, flipped in RTL).
    pub fn align_end(mut self) -> Self {
        self.anchor = Anchor::TopRight;
        self
    }

    /// Sets a uniform fixed trigger width (recommended for right-aligned Settings dropdowns).
    pub fn trigger_width(mut self, width: Pixels) -> Self {
        self.trigger_width = Some(width);
        self
    }

    pub fn min_menu_width(mut self, width: Pixels) -> Self {
        self.min_menu_width = Some(width);
        self
    }

    pub fn max_menu_width(mut self, width: Pixels) -> Self {
        self.max_menu_width = width;
        self
    }

    pub fn max_menu_height(mut self, height: Pixels) -> Self {
        self.max_menu_height = height;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn loop_focus(mut self, loop_focus: bool) -> Self {
        self.loop_focus = loop_focus;
        self
    }

    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    pub fn on_select(mut self, handler: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + 'static> RenderOnce for MonoDropdownSelect<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let effective_disabled = self.disabled || self.options.is_empty();
        let open_state = window.use_keyed_state(
            SharedString::from(format!("mono-select-open:{:?}", self.id)),
            cx,
            |_, _| false,
        );
        let open = !effective_disabled && *open_state.read(cx);
        let chevron_t = motion::sample_bool(
            (self.id.clone(), "select-chevron"),
            open,
            motion::transition_micro(),
            window,
            cx,
        );
        let chevron_angle = std::f32::consts::PI * chevron_t;
        let aria_label = self.aria_label.unwrap_or_else(|| self.label.clone());
        let label = self.label;
        let leading_icon = self.leading_icon;
        let label_row = div()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .when_some(leading_icon, |row, icon| {
                row.child(Icon::new(icon).small().flex_shrink_0())
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(relative(1.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_start(cx)
                    .test_text(label.clone())
                    .child(label),
            );
        let mut trigger = MonoButton::bare(self.id)
            .variant(self.variant)
            .size(self.size)
            .build(&theme, cx)
            .accessibility_label(aria_label)
            .dropdown_caret(false)
            .px(metrics::SPACE_10)
            .justify_between()
            .gap(metrics::SPACE_8)
            .disabled(effective_disabled)
            .child(label_row)
            .child(
                Icon::new(IconName::ChevronDown)
                    .xsmall()
                    .flex_shrink_0()
                    .text_color(theme.fg_3)
                    .transform(Transformation::rotate(radians(chevron_angle))),
            );
        if let Some(width) = self.trigger_width {
            trigger = trigger.w(width);
        }
        if let Some(handle) = self.focus_handle {
            trigger = trigger.track_focus(&handle);
        }
        let options = self.options;
        let on_select = self.on_select;
        let min_w = self.min_menu_width.or(self.trigger_width);
        let max_w = self.max_menu_width;
        let max_h = self.max_menu_height;
        let loop_focus = self.loop_focus;
        let open_state_cb = open_state.clone();
        trigger
            .dropdown_menu_with_anchor(self.anchor, move |menu, _, _| {
                let base = menu
                    .max_w(max_w)
                    .max_h(max_h)
                    .scrollable(true)
                    .initial_selection(MenuInitialSelection::CheckedOrFirst)
                    .loop_focus(loop_focus)
                    .close_on_tab(true);
                let base = if let Some(min_w) = min_w {
                    base.min_w(min_w)
                } else {
                    base
                };
                options.iter().cloned().fold(base, |menu, opt| {
                    let mut item = MonoPopupMenuItem::new(opt.id, opt.label, theme)
                        .checked(opt.selected)
                        .disabled(opt.disabled);
                    if let Some(icon) = opt.icon {
                        item = item.icon(icon);
                    }
                    if let Some((badge_id, badge_label, variant, mono)) = opt.badge {
                        item = item.trailing(move |_, _| {
                            StatusBadge::new(badge_id.clone(), badge_label.clone(), variant, theme)
                                .mono(mono)
                                .into_any_element()
                        });
                    }
                    if !opt.disabled
                        && let Some(on_select) = on_select.clone()
                    {
                        let value = opt.value;
                        item = item
                            .on_click(move |_, window, cx| on_select(value.clone(), window, cx));
                    }
                    menu.item(item)
                })
            })
            .on_open_change(move |&next, _, cx| {
                open_state_cb.update(cx, |s, _| *s = next);
            })
    }
}

/// Options are `(element id, label, value, checked)`.
pub fn compact_select<T: Copy + 'static>(
    trigger: BuiltButton,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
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
    trigger: BuiltButton,
    anchor: Anchor,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    let on_select = Rc::new(on_select);
    let empty = options.is_empty();
    let trigger = trigger.dropdown_caret(true);
    let trigger = if empty {
        trigger.disabled(true)
    } else {
        trigger
    };
    trigger.dropdown_menu_with_anchor(anchor, move |menu, _, _| {
        options.iter().cloned().fold(
            menu.max_w(PICKER_MENU_MAX_W)
                .max_h(PICKER_MENU_MAX_H)
                .scrollable(true)
                .initial_selection(MenuInitialSelection::CheckedOrFirst)
                .close_on_tab(true),
            |menu, (id, label, value, selected)| {
                let on_select = Rc::clone(&on_select);
                menu.item(
                    MonoPopupMenuItem::new(
                        SharedString::from(id),
                        SharedString::from(label),
                        theme,
                    )
                    .checked(selected)
                    .on_click(move |_, _, cx| on_select(value, cx)),
                )
            },
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoButton;
    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{
        AppContext as _, Context, InteractiveElement as _, Render, TestAppContext, Window, div,
        size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::{apply_theme_to_gpui, metrics};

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
                    rv_ui_kit::theme::init(cx);
                    cx.set_reduce_motion(true);
                    apply_theme_to_gpui(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Light,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme =
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
                let (window, _) = rv_ui_kit::test_support::open_test_window(
                    cx,
                    Some(size(px(600.), px(300.))),
                    |_, cx| cx.new(|_| Picker(theme, end)),
                );
                cx.update_window(window, |_, window, cx| {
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
                        (row.size.height - metrics::MENU_ROW_H.to_pixels(window.rem_size())).abs()
                            <= px(1.),
                        "compact_select row must match MonoMenu's 28px rem-based item height"
                    );
                    if (locale == Locale::Ar) != end {
                        assert!(option.origin.x < trigger.origin.x);
                        assert!(option.right() <= trigger.right());
                    } else {
                        assert!(option.origin.x >= trigger.origin.x);
                        assert!(option.right() > trigger.right());
                    }
                })
                .expect("verify compact_select alignment");
            }
        }
    }

    #[gpui_kit::test]
    fn dropdown_select_opens_with_arrow_down_prehighlights_checked_and_dismisses_on_tab(
        cx: &mut TestAppContext,
    ) {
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        struct DropdownHarness {
            focus: FocusHandle,
            next_focus: FocusHandle,
            selected: Rc<std::cell::Cell<u8>>,
            theme: MonoTheme,
        }
        impl Render for DropdownHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let sink = Rc::clone(&self.selected);
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        MonoDropdownSelect::new(
                            "dd-sel",
                            "Beta",
                            vec![
                                SelectOption::new("dd-1", "Alpha", 1_u8, false),
                                SelectOption::new("dd-2", "Beta", 2_u8, true),
                                SelectOption::new("dd-3", "Gamma", 3_u8, false),
                            ],
                            self.theme,
                        )
                        .track_focus(&self.focus)
                        .on_select(move |val, _, _| sink.set(val)),
                    )
                    .child(
                        div()
                            .id("dd-after")
                            .test_support()
                            .track_focus(&self.next_focus)
                            .tab_stop(true)
                            .child("After"),
                    )
            }
        }
        let selected = Rc::new(std::cell::Cell::new(2_u8));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(260.))),
            |_, cx| {
                let s = Rc::clone(&selected);
                cx.new(|cx| DropdownHarness {
                    focus: cx.focus_handle(),
                    next_focus: cx.focus_handle(),
                    selected: s,
                    theme,
                })
            },
        );
        let focus = cx.update(|cx| entity.read(cx).focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            focus.focus(window, cx);
            window.press("down", cx);
            window.render_frame(cx);
            // Pre-highlights checked item "Beta" ("dd-2").
            assert_eq!(window.find("dd-2").checked(), Some(true));
            window.press("down", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(selected.get(), 3);

            // Re-open with ArrowUp and close with Tab.
            focus.focus(window, cx);
            window.press("up", cx);
            window.render_frame(cx);
            assert!(window.try_find("dd-1").is_some());
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(window.try_find("dd-1").is_none());
        })
        .unwrap();
    }
}
