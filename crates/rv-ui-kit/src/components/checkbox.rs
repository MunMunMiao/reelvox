//! [`MonoCheckbox`]: checkbox wrapper over `gpui_kit::component::checkbox::Checkbox`.
//!
//! Guarantees the unified interactive cursor contract (`PointingHand` when enabled, default
//! arrow when disabled) inside the primitive itself instead of repeating `.cursor_pointer()`
//! at every business call site.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, ParentElement, RenderOnce, SharedString,
    StyleRefinement, Styled, Window,
};
use std::fmt;

/// Themed checkbox with built-in pointer cursor semantics.
#[derive(IntoElement)]
pub struct MonoCheckbox {
    inner: Checkbox,
    disabled: bool,
    style: StyleRefinement,
}

impl fmt::Debug for MonoCheckbox {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MonoCheckbox")
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl MonoCheckbox {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            inner: Checkbox::new(id),
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.inner = self.inner.checked(checked);
        self
    }

    pub fn indeterminate(mut self, indeterminate: bool) -> Self {
        self.inner = self.inner.indeterminate(indeterminate);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.inner = self.inner.xsmall();
        self
    }

    pub fn small(mut self) -> Self {
        self.inner = self.inner.small();
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.inner = self.inner.on_change(handler);
        self
    }

    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }
}

impl Styled for MonoCheckbox {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for MonoCheckbox {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl RenderOnce for MonoCheckbox {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.inner
            .when(!self.disabled, |this| this.cursor_pointer())
            .when(self.disabled, |this| this.cursor_default())
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;
    use std::rc::Rc;

    struct CheckboxHarness {
        checked: Rc<Cell<bool>>,
    }

    impl Render for CheckboxHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let checked = Rc::clone(&self.checked);
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    MonoCheckbox::new("cb-enabled")
                        .xsmall()
                        .checked(self.checked.get())
                        .accessibility_label("Enabled option")
                        .on_change(move |next, _, _| checked.set(*next))
                        .child("Enabled option"),
                )
                .child(
                    MonoCheckbox::new("cb-disabled")
                        .xsmall()
                        .disabled(true)
                        .accessibility_label("Disabled option")
                        .child("Disabled option"),
                )
        }
    }

    #[gpui_kit::test]
    fn checkbox_shows_pointing_hand_when_enabled_and_toggles(cx: &mut TestAppContext) {
        let checked = Rc::new(Cell::new(false));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(160.))), |_, cx| {
                let checked = Rc::clone(&checked);
                cx.new(|_| CheckboxHarness { checked })
            });

        let hover_cursor = |cx: &mut TestAppContext, id: &'static str| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.hover(id, cx);
                window.render_frame(cx);
            })
            .expect("hover checkbox");
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
        };

        assert_eq!(
            hover_cursor(cx, "cb-enabled").as_deref(),
            Some("PointingHand"),
            "enabled checkbox must show PointingHand"
        );
        assert_ne!(
            hover_cursor(cx, "cb-disabled").as_deref(),
            Some("PointingHand"),
            "disabled checkbox must not show PointingHand"
        );

        cx.update_window(window, |_, window, cx| {
            assert_eq!(window.find("cb-enabled").role(), Some(Role::CheckBox));
            window.click("cb-enabled", cx);
            window.render_frame(cx);
        })
        .expect("click checkbox");
        assert!(checked.get());
    }
}
