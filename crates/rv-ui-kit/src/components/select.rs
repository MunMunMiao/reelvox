//! [`MonoSelect`]: the recessed dropdown matching [`MonoInput`](super::MonoInput).
//!
//! `gpui_kit`'s [`Select`] owns the popup, keyboard navigation and accessible combobox
//! semantics; this wrapper paints the same field fill, border, radius and keyboard focus
//! halo as [`MonoInput`](super::MonoInput) so forms read as one control family.

use super::input::MonoInputSize;
use crate::elevation;
use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::component::select::{Select, SelectDelegate, SelectItem, SelectState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, Entity, Focusable as _, IntoElement, Pixels, Rems, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, rems,
};

/// Matches upstream `SearchableListItemElement`'s `.py_1()` (`0.25rem`) vertical padding
/// so edge-to-edge pointer hit areas stay exact at any `window.rem_size()`.
const SELECT_ITEM_PAD_Y: Rems = rems(0.25);

/// Standard dropdown option for [`MonoSelect`], owning `.id(...)`, `.test_support()`,
/// `aria_label`, and edge-to-edge `.cursor_pointer()` inside upstream `SearchableListItemElement`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonoSelectItem<V> {
    id: SharedString,
    title: SharedString,
    value: V,
}

impl<V> MonoSelectItem<V> {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, value: V) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            value,
        }
    }
}

impl<V: Clone + PartialEq + 'static> SelectItem for MonoSelectItem<V> {
    type Value = V;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .id(self.id.clone())
            .test_support()
            .aria_label(self.title.clone())
            .w_full()
            .my(-SELECT_ITEM_PAD_Y)
            .py(SELECT_ITEM_PAD_Y)
            .cursor_pointer()
            .child(self.title.clone())
    }
}

fn select_metrics(size: MonoInputSize) -> (Rems, Rems, Rems, Pixels) {
    match size {
        MonoInputSize::Sm => (
            metrics::CONTROL_H_SM,
            metrics::FONT_SIZE_SM,
            metrics::SPACE_8,
            metrics::RADIUS_SM,
        ),
        MonoInputSize::Md => (
            metrics::CONTROL_H_MD,
            metrics::FONT_SIZE_SM,
            metrics::SPACE_10,
            metrics::RADIUS_SM,
        ),
        MonoInputSize::Lg => (
            metrics::CONTROL_H_LG,
            metrics::FONT_SIZE_MD,
            metrics::SPACE_10,
            metrics::RADIUS_MD,
        ),
    }
}

/// A themed dropdown picker over a [`SelectState`].
#[derive(IntoElement)]
pub struct MonoSelect<D: SelectDelegate + 'static>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    state: Entity<SelectState<D>>,
    theme: MonoTheme,
    id: Option<ElementId>,
    size: MonoInputSize,
    accessibility_label: Option<SharedString>,
    disabled: bool,
    style: StyleRefinement,
}

impl<D: SelectDelegate + 'static> std::fmt::Debug for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoSelect")
            .field("id", &self.id)
            .field("size", &self.size)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<D: SelectDelegate + 'static> MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    pub fn new(state: &Entity<SelectState<D>>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            theme,
            id: None,
            size: MonoInputSize::Lg,
            accessibility_label: None,
            disabled: false,
            style: StyleRefinement::default(),
        }
    }

    /// Overrides the trigger element id (defaults to the [`Select`]'s own identity).
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Matches the recessed field control heights (24 / 28 / 32 px).
    pub fn size(mut self, size: MonoInputSize) -> Self {
        self.size = size;
        self
    }

    /// Accessible name announced by assistive technology.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// Disables pointer and keyboard selection.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl<D: SelectDelegate + 'static> Styled for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<D: SelectDelegate + 'static> RenderOnce for MonoSelect<D>
where
    <D::Item as SelectItem>::Value: PartialEq + Clone,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            state,
            theme,
            id,
            size,
            accessibility_label,
            disabled,
            style,
        } = self;
        let (height, font, pad_x, radius) = select_metrics(size);
        let keyboard_focused = !disabled
            && state.read(cx).focus_handle(cx).is_focused(window)
            && window.last_input_was_keyboard();
        let border = if keyboard_focused {
            theme.focus
        } else {
            theme.input_border
        };

        let mut select = Select::new(&state)
            .appearance(false)
            .h(height)
            .py(metrics::SPACE_0)
            .px(pad_x)
            .text_size(font)
            .text_color(theme.fg)
            .rounded(radius)
            .border_1()
            .border_color(border)
            .when(keyboard_focused, |select| {
                select.shadow(elevation::focus_ring_shadows(&theme, theme.surface_field))
            })
            .when(!disabled, |select| select.cursor_pointer())
            .disabled(disabled);
        if let Some(id) = id {
            select = select.id(id);
        }
        if let Some(label) = accessibility_label {
            select = select.accessibility_label(label);
        }

        div()
            .h(height)
            .bg(theme.surface_field)
            .rounded(radius)
            .hover(move |style| style.bg(theme.surface_menu_hover))
            .when(disabled, |wrapper| wrapper.opacity(0.5))
            .refine_style(&style)
            .child(select)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct SelectHarness {
        state: Entity<SelectState<Vec<MonoSelectItem<&'static str>>>>,
        theme: MonoTheme,
    }

    impl Render for SelectHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().items_start().child(
                MonoSelect::new(&self.state, self.theme)
                    .id("select")
                    .size(MonoInputSize::Lg)
                    .accessibility_label("Language"),
            )
        }
    }

    fn open(cx: &mut TestAppContext) -> gpui_kit::AnyWindowHandle {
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
            cx.set_reduce_motion(true);
        });
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(240.))),
            |window, cx| {
                cx.new(|cx| {
                    let state = cx.new(|cx| {
                        SelectState::new(
                            vec![
                                MonoSelectItem::new("choice-en", "English", "English"),
                                MonoSelectItem::new("choice-fr", "French", "French"),
                            ],
                            Some(gpui_kit::component::IndexPath::new(0)),
                            window,
                            cx,
                        )
                    });
                    SelectHarness { state, theme }
                })
            },
        );
        cx.run_until_parked();
        window
    }

    #[gpui_kit::test]
    fn renders_field_border_label_and_keyboard_focus_ring(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let window = open(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let select = window.find("select");
            assert_eq!(select.label(), Some("Language"));
            assert_eq!(
                select.bounds().size.height,
                metrics::CONTROL_H_LG.to_pixels(window.rem_size())
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.input_border),
                "resting border uses input_border"
            );

            for _ in 0..20 {
                if window.find("select").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("select").focused(), Some(true));
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.focus),
                "keyboard focus paints the accent border"
            );

            window.click("select", cx);
            window.render_frame(cx);
            window.hover("choice-fr", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
            .as_deref(),
            Some("PointingHand"),
            "opened MonoSelect dropdown options must show PointingHand cursor"
        );
    }
}
