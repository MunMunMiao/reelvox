//! Recessed form fields with fixed pixel metrics and keyboard-only amber borders.

use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, DefiniteLength, ElementId, Entity, Focusable as _, Hsla, IntoElement, Pixels, Rems,
    RenderOnce, SharedString, StyleRefinement, Styled, Window, div, relative, rems,
};

const DEFAULT_TEXTAREA_H: Rems = rems(88. / rv_core::REM_BASE_PX);

/// Matches the 24 / 28 / 32 px button heights.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoInputSize {
    Sm,
    #[default]
    Md,
    Lg,
}

impl MonoInputSize {
    fn metrics(self) -> (Rems, Rems, Rems, Rems, Pixels) {
        match self {
            Self::Sm => (
                metrics::CONTROL_H_SM,
                metrics::FONT_SIZE_SM,
                metrics::LINE_HEIGHT_SM,
                metrics::SPACE_8,
                metrics::RADIUS_SM,
            ),
            Self::Md => (
                metrics::CONTROL_H_MD,
                metrics::FONT_SIZE_SM,
                metrics::LINE_HEIGHT_SM,
                metrics::SPACE_10,
                metrics::RADIUS_SM,
            ),
            Self::Lg => (
                metrics::CONTROL_H_LG,
                metrics::FONT_SIZE_MD,
                metrics::LINE_HEIGHT_MD,
                metrics::SPACE_10,
                metrics::RADIUS_MD,
            ),
        }
    }
}

fn field_fill(theme: &MonoTheme) -> Hsla {
    theme.surface_field
}

fn field_border(theme: &MonoTheme, error: bool, focused: bool, keyboard: bool) -> Hsla {
    if error {
        theme.err
    } else if focused && keyboard {
        theme.focus
    } else if focused {
        theme.fg_3
    } else {
        theme.input_border
    }
}

/// Single-line field; editing, selection, IME and accessible text belong to Input.
#[derive(IntoElement)]
pub struct MonoInput {
    state: Entity<InputState>,
    input: Input,
    theme: MonoTheme,
    size: MonoInputSize,
    appearance: bool,
    bordered: bool,
    disabled: bool,
    error: bool,
    style: StyleRefinement,
}

impl std::fmt::Debug for MonoInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonoInput").finish_non_exhaustive()
    }
}

impl MonoInput {
    pub fn new(state: &Entity<InputState>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            input: Input::new(state),
            theme,
            size: MonoInputSize::default(),
            appearance: true,
            bordered: true,
            disabled: false,
            error: false,
            style: StyleRefinement::default(),
        }
    }
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.input = self.input.id(id);
        self
    }
    pub fn size(mut self, size: MonoInputSize) -> Self {
        self.size = size;
        self
    }
    pub fn appearance(mut self, appearance: bool) -> Self {
        self.appearance = appearance;
        self
    }
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.input = self.input.cleanable(cleanable);
        self
    }
    pub fn mask_toggle(mut self) -> Self {
        self.input = self.input.mask_toggle();
        self
    }
    pub fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }
    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.input = self.input.prefix(prefix);
        self
    }
    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.input = self.input.suffix(suffix);
        self
    }
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.input = self.input.aria_label(label);
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for MonoInput {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font, line, pad_x, radius) = self.size.metrics();
        let focused = !self.disabled && self.state.read(cx).focus_handle(cx).is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let border = field_border(&self.theme, self.error, focused, keyboard);
        let focus_ring =
            crate::elevation::focus_ring_shadows(&self.theme, self.theme.surface_field);
        let input = self
            .input
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .disabled(self.disabled)
            .py(metrics::SPACE_0)
            .px(pad_x)
            .text_size(font)
            .line_height(line)
            .rounded(radius)
            .when(self.appearance, |this| this.bg(field_fill(&self.theme)))
            .when(self.appearance && self.bordered, |this| {
                this.border_1().border_color(border)
            })
            .when(focused && keyboard, |this| this.shadow(focus_ring))
            .when(self.disabled, |this| this.opacity(0.5));
        // Input::h only sizes multiline fields; Styled::h sizes the single-line frame.
        gpui_kit::Styled::h(input, height).refine_style(&self.style)
    }
}

/// One frame around the ordinary multiline editor, sharing the input focus policy.
#[derive(IntoElement)]
pub struct MonoTextarea {
    state: Entity<TextareaState>,
    theme: MonoTheme,
    id: Option<ElementId>,
    label: Option<SharedString>,
    size: MonoInputSize,
    height: DefiniteLength,
    disabled: bool,
    error: bool,
    style: StyleRefinement,
}

impl std::fmt::Debug for MonoTextarea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonoTextarea")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoTextarea {
    /// Auto-growing editor for a composite that owns its own frame and focus border.
    pub fn unframed(state: &Entity<TextareaState>) -> Textarea {
        Textarea::new(state)
            .appearance(false)
            .bordered(false)
            .p(metrics::SPACE_0)
            .text_size(metrics::FONT_SIZE_MD)
            .line_height(metrics::LINE_HEIGHT_MD)
    }

    pub fn new(state: &Entity<TextareaState>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            theme,
            id: None,
            label: None,
            size: MonoInputSize::default(),
            height: DEFAULT_TEXTAREA_H.into(),
            disabled: false,
            error: false,
            style: StyleRefinement::default(),
        }
    }
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }
    pub fn size(mut self, size: MonoInputSize) -> Self {
        self.size = size;
        self
    }
    pub fn height(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = height.into();
        self
    }
    pub fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for MonoTextarea {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoTextarea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (_, font, line, _, _) = self.size.metrics();
        let focus = self.state.read(cx).focus_handle(cx);
        let focused = !self.disabled && focus.is_focused(window);
        let keyboard = window.last_input_was_keyboard();
        let border = field_border(&self.theme, self.error, focused, keyboard);
        let focus_ring =
            crate::elevation::focus_ring_shadows(&self.theme, self.theme.surface_field);
        div()
            .id(self
                .id
                .unwrap_or_else(|| ("mono-textarea", self.state.entity_id()).into()))
            .test_support()
            .w_full()
            .h(self.height)
            .min_h(self.height)
            .p(metrics::SPACE_8)
            .text_size(font)
            .line_height(line)
            .rounded(metrics::RADIUS_MD)
            .bg(field_fill(&self.theme))
            .border_1()
            .border_color(border)
            .when(focused && keyboard, |this| this.shadow(focus_ring))
            .when(self.disabled, |this| this.opacity(0.5))
            .when_some(self.label.clone(), |this, label| this.aria_label(label))
            .refine_style(&self.style)
            .child(
                Textarea::new(&self.state)
                    .appearance(false)
                    .bordered(false)
                    .disabled(self.disabled)
                    .h(relative(1.))
                    .p(metrics::SPACE_0)
                    .text_size(font)
                    .line_height(line)
                    .when_some(self.label, |this, label| this.aria_label(label)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct Fields {
        inputs: [Entity<InputState>; 3],
        textarea: Entity<TextareaState>,
        theme: MonoTheme,
        error: bool,
        disabled: bool,
    }

    impl Render for Fields {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    [MonoInputSize::Sm, MonoInputSize::Md, MonoInputSize::Lg]
                        .into_iter()
                        .enumerate()
                        .map(|(ix, size)| {
                            MonoInput::new(&self.inputs[ix], self.theme)
                                .id(("field", ix))
                                .size(size)
                                .aria_label(format!("Field {ix}"))
                                .error(self.error)
                                .disabled(self.disabled)
                                .w(px(220.))
                        }),
                )
                .child(
                    MonoTextarea::new(&self.textarea, self.theme)
                        .id("notes")
                        .aria_label("Notes")
                        .error(self.error)
                        .disabled(self.disabled)
                        .height(px(96.)),
                )
        }
    }

    fn assert_border(window: &Window, id: impl Into<ElementId>, color: Hsla) {
        let bounds = window.find(id).bounds().scale(window.scale_factor());
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.bounds == bounds && quad.border_color == color),
            "expected border {color:?} at {bounds:?}"
        );
    }

    #[gpui_kit::test]
    fn fields_keep_pixel_heights_and_distinguish_pointer_keyboard_and_error_focus(
        cx: &mut TestAppContext,
    ) {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    gpui_kit::init(cx);
                    apply_theme_to_gpui(
                        ColorThemeId::StudioStone,
                        preference,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme = MonoTheme::resolve(ColorThemeId::StudioStone, preference, false);
                let window = cx.open_window(size(px(320.), px(360.)), |window, cx| Fields {
                    inputs: std::array::from_fn(|_| {
                        cx.new(|cx| InputState::new(window, cx).placeholder("Type here"))
                    }),
                    textarea: cx.new(|cx| TextareaState::new(window, cx)),
                    theme,
                    error: false,
                    disabled: false,
                });
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    for (ix, height) in [24., 28., 32.].into_iter().enumerate() {
                        let field = window.find(("field", ix));
                        assert_eq!(field.bounds().size.height, px(height));
                        assert_eq!(field.label(), Some(format!("Field {ix}").as_str()));
                        assert_border(window, ("field", ix), theme.input_border);
                    }
                    assert_eq!(window.find("notes").bounds().size.height, px(96.));
                    assert_eq!(window.find("notes").label(), Some("Notes"));
                    window.click(("field", 0_usize), cx);
                    window.render_frame(cx);
                    assert_border(window, ("field", 0_usize), theme.fg_3);
                    assert!(
                        !window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.border_color == theme.focus)
                    );
                    window.press("tab", cx);
                    window.render_frame(cx);
                    assert_border(window, ("field", 0_usize), theme.focus);
                    window.click("notes", cx);
                    window.render_frame(cx);
                    assert_border(window, "notes", theme.fg_3);
                    assert!(
                        !window
                            .painted_quads()
                            .iter()
                            .any(|quad| quad.border_color == theme.focus)
                    );
                    window.press("left", cx);
                    window.render_frame(cx);
                    assert_border(window, "notes", theme.focus);
                })
                .unwrap();
                window
                    .update(cx, |view, _, cx| {
                        view.error = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    assert_border(window, "notes", theme.err);
                })
                .unwrap();
                window
                    .update(cx, |view, _, cx| {
                        view.disabled = true;
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.click(("field", 0_usize), cx);
                    window.input("blocked", cx);
                    assert_eq!(
                        window
                            .within(("field", 0_usize))
                            .find("input-state")
                            .value(),
                        Some("")
                    );
                    assert_eq!(
                        window.find(("field", 0_usize)).bounds().size.height,
                        px(24.)
                    );
                })
                .unwrap();
            }
        }
    }
}
