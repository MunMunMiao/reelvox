//! Pure `GPUI + gpui_kit::base::input` single-line (`MonoInput`) and multi-line (`MonoTextarea`)
//! fields with CJK UTF-16 `marked_text_range()` IME composition helpers and archival focus borders.

use std::time::Instant;

use gpui_kit::base::input::{
    InputAccessibility, InputBase, InputBaseState, InputEditorStyle, InputModeKind, Textarea,
};
use gpui_kit::base::{
    Button as BaseButton, LogicalStyledExt as _, StyledExt as _, TestSupportExt as _,
    TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, DefiniteLength, ElementId, Entity, Focusable as _, Hsla, IntoElement,
    MouseButton, Pixels, Rems, RenderOnce, Role, SharedString, StyleRefinement, Styled, Toggled,
    Window, div, px, relative, rems,
};

use rv_ui_kit::cdk::text_field::CdkTextareaAutosize;
pub use rv_ui_kit::cdk::text_field::{MaskPattern, ime_marked_utf16_range, is_ime_composing};
use rv_ui_kit::elevation::{
    error_border_color, focus_ring_shadows, pointer_focus_border_color, status_ring_shadows,
};
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

pub use gpui_kit::base::input::{InputEditsEvent, InputEvent, InputState, TextareaState};

const DEFAULT_TEXTAREA_H: Rems = rems(88.0 / rv_core::REM_BASE_PX);
const SHAKE_AMPLITUDE_PX: f32 = 6.0;
const SHAKE_CYCLES: f32 = 2.0;

/// Validation feedback state for form fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldStatus {
    #[default]
    Default,
    Warn,
    Error,
}

/// Height mode for [`MonoTextarea`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextareaHeight {
    /// Fixed height matching an explicit pixel size.
    Fixed(Pixels),
    /// Intrinsic content-driven height clamped between `min_rows` and `max_rows`.
    AutoGrow { min_rows: usize, max_rows: usize },
}

#[derive(Default)]
struct ShakeState {
    last_epoch: u64,
    started_at: Option<Instant>,
}

fn sample_shake_offset(id: &ElementId, epoch: u64, window: &mut Window, cx: &mut App) -> Pixels {
    let state = window.use_keyed_state((id.clone(), "shake"), cx, |_, _| ShakeState::default());
    if epoch == 0 {
        state.update(cx, |s, _| {
            s.last_epoch = 0;
            s.started_at = None;
        });
        return px(0.);
    }
    let now = cx.background_executor().now();
    state.update(cx, |s, _| {
        if s.last_epoch != epoch {
            s.last_epoch = epoch;
            s.started_at = Some(now);
        }
    });
    if !motion::should_animate(cx) {
        return px(0.);
    }
    let Some(started_at) = state.read(cx).started_at else {
        return px(0.);
    };
    let dur = motion::dur_error_shake();
    let elapsed = now.saturating_duration_since(started_at);
    if elapsed >= dur || dur.is_zero() {
        return px(0.);
    }
    window.request_animation_frame();
    let t = (elapsed.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0);
    let dx = SHAKE_AMPLITUDE_PX * (t * std::f32::consts::TAU * SHAKE_CYCLES).sin() * (1.0 - t);
    px(dx)
}

use super::control_size::ControlSize;

fn field_fill(theme: &MonoTheme, read_only: bool) -> Hsla {
    if read_only {
        theme.bg_subtle
    } else {
        theme.surface_field
    }
}

pub(crate) fn field_border_spec(
    theme: &MonoTheme,
    status: FieldStatus,
    focused: bool,
    keyboard: bool,
) -> (Hsla, bool) {
    match status {
        FieldStatus::Error => (error_border_color(theme), true),
        FieldStatus::Warn => (theme.warn, true),
        FieldStatus::Default if focused && keyboard => {
            // Keyboard focus paints a clean 1.5px outer `theme.focus` ring via `focus_ring_shadows`;
            // keep the 1px inner border transparent so border + shadow never double up.
            (gpui_kit::transparent_black(), false)
        }
        FieldStatus::Default if focused => (pointer_focus_border_color(theme), false),
        FieldStatus::Default => (theme.input_border, false),
    }
}

fn project_editor_style<M: InputModeKind>(
    state: &Entity<InputBaseState<M>>,
    theme: &MonoTheme,
    disabled: bool,
    read_only: bool,
    aria_label: Option<SharedString>,
    role: Role,
    cx: &mut App,
) {
    let editor_style = InputEditorStyle {
        foreground: if disabled { theme.fg_3 } else { theme.fg },
        muted_foreground: theme.fg_3,
        background: field_fill(theme, read_only),
        border: theme.input_border,
        selection: theme.selection_bg,
        caret: theme.fg,
        ..InputEditorStyle::default()
    };
    state.update(cx, |s, cx| {
        s.set_disabled(disabled, cx);
        s.set_readonly(read_only, cx);
        s.set_editor_style(editor_style);
        let placeholder = s.presentation().placeholder().clone();
        let placeholder_opt = (!placeholder.is_empty()).then_some(placeholder);
        s.set_accessibility(
            InputAccessibility::new(Some(role))
                .with_label(aria_label)
                .with_placeholder(placeholder_opt),
        );
    });
}

/// Pure `GPUI + gpui_kit::base::input::Input` single-line field.
#[derive(IntoElement)]
pub struct MonoInput {
    state: Entity<InputState>,
    id: Option<ElementId>,
    theme: MonoTheme,
    size: ControlSize,
    appearance: bool,
    bordered: bool,
    disabled: bool,
    read_only: bool,
    status: FieldStatus,
    shake_epoch: u64,
    cleanable: bool,
    mask_toggle: bool,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    aria_label: Option<SharedString>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoInput, id);

impl MonoInput {
    pub fn new(state: &Entity<InputState>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            id: None,
            theme,
            size: ControlSize::default(),
            appearance: true,
            bordered: true,
            disabled: false,
            read_only: false,
            status: FieldStatus::Default,
            shake_epoch: 0,
            cleanable: false,
            mask_toggle: false,
            prefix: None,
            suffix: None,
            aria_label: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        size: ControlSize;
        appearance: bool;
        bordered: bool;
        status: FieldStatus;
        shake_epoch: u64;
        disabled: bool;
        read_only: bool;
        cleanable: bool;
        flag mask_toggle;
        opt_el prefix;
        opt_el suffix;
        opt_into aria_label: SharedString;
    }

    pub fn error(mut self, error: bool) -> Self {
        self.status = if error {
            FieldStatus::Error
        } else if self.status == FieldStatus::Error {
            FieldStatus::Default
        } else {
            self.status
        };
        self
    }
}

impl_styled!(MonoInput);

impl RenderOnce for MonoInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (height, font, line, pad_x, radius) = self.size.input_metrics();
        project_editor_style(
            &self.state,
            &self.theme,
            self.disabled,
            self.read_only,
            self.aria_label.clone(),
            Role::TextInput,
            cx,
        );
        let (focused, has_value, is_masked) = {
            let s = self.state.read(cx);
            (
                !self.disabled && s.focus_handle(cx).is_focused(window),
                !s.value().is_empty(),
                s.presentation().is_masked(),
            )
        };
        let keyboard = window.last_input_was_keyboard();
        let (border_color, emphasized) =
            field_border_spec(&self.theme, self.status, focused, keyboard);
        let bg_color = field_fill(&self.theme, self.read_only);
        let focus_ring = focus_ring_shadows(&self.theme, bg_color);
        let frame_id = self
            .id
            .unwrap_or_else(|| ("mono-input", self.state.entity_id()).into());
        let shake_dx = sample_shake_offset(&frame_id, self.shake_epoch, window, cx);
        let theme = self.theme;
        let state_for_clear = self.state.clone();
        let state_for_mask = self.state.clone();
        let state_for_focus = self.state.clone();

        let clear_btn =
            (self.cleanable && has_value && !self.disabled && !self.read_only).then(|| {
                BaseButton::new("input-clear")
                    .focusable(false)
                    .accessibility_label("Clear")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .w(metrics::CONTROL_H_XS)
                    .h(metrics::CONTROL_H_XS)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::RADIUS_XS)
                    .text_color(theme.fg_3)
                    .hover(move |s| s.text_color(theme.fg))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        state_for_clear.update(cx, |s, cx| {
                            s.replace_all("", window, cx);
                        });
                        let handle = state_for_clear.read(cx).focus_handle(cx);
                        if !handle.is_focused(window) {
                            window.focus(&handle, cx);
                        }
                    })
                    .child(Icon::new(IconName::X).xsmall())
            });

        let mask_btn = (self.mask_toggle && !self.disabled).then(|| {
            let eye_icon = if is_masked {
                IconName::EyeOff
            } else {
                IconName::Eye
            };
            let mask_label = if is_masked {
                "Show value"
            } else {
                "Hide value"
            };
            BaseButton::new("input-mask-toggle")
                .focusable(false)
                .accessibility_label(mask_label)
                .aria_toggled(Toggled::from(!is_masked))
                .cursor_pointer()
                .flex_shrink_0()
                .w(metrics::CONTROL_H_XS)
                .h(metrics::CONTROL_H_XS)
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::RADIUS_XS)
                .text_color(theme.fg_3)
                .hover(move |s| s.text_color(theme.fg))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, window, cx| {
                    state_for_mask.update(cx, |s, cx| {
                        s.toggle_masked(window, cx);
                    });
                    let handle = state_for_mask.read(cx).focus_handle(cx);
                    if !handle.is_focused(window) {
                        window.focus(&handle, cx);
                    }
                })
                .child(Icon::new(eye_icon).small())
        });

        let disabled = self.disabled;
        InputBase::new(frame_id)
            .semantic_owner(self.state.entity_id())
            .focused(focused)
            .disabled(disabled)
            .w_full()
            .h(height)
            .px(pad_x)
            .py(metrics::SPACE_0)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .text_size(font)
            .line_height(line)
            .text_color(if disabled { theme.fg_3 } else { theme.fg })
            .rounded(radius)
            .when(shake_dx != px(0.), |el| el.relative().left(shake_dx))
            .when(!disabled, |el| {
                el.cursor_text()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let handle = state_for_focus.read(cx).focus_handle(cx);
                        if !handle.is_focused(window) {
                            window.focus(&handle, cx);
                        }
                    })
            })
            .when(disabled, |el| el.cursor_default().opacity(0.5))
            .when(self.appearance, |el| el.bg(bg_color))
            .when(self.appearance && self.bordered, |el| {
                el.border_1().border_color(border_color)
            })
            .when(self.appearance && emphasized, |el| {
                el.shadow(status_ring_shadows(border_color, 1.0))
            })
            .when(
                self.appearance && !emphasized && focused && keyboard,
                |el| el.shadow(focus_ring),
            )
            .when_some(self.prefix, |el, p| {
                el.child(div().flex_shrink_0().child(p))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(div().w_full().min_w_0().child(self.state.clone())),
            )
            .when_some(clear_btn, |el, btn| el.child(btn))
            .when_some(mask_btn, |el, btn| el.child(btn))
            .when_some(self.suffix, |el, s| {
                el.child(div().flex_shrink_0().child(s))
            })
            .refine_style(&self.style)
    }
}

/// Pure `GPUI + gpui_kit::base::input::Textarea` multi-line editor frame.
#[derive(IntoElement)]
pub struct MonoTextarea {
    state: Entity<TextareaState>,
    theme: MonoTheme,
    id: Option<ElementId>,
    label: Option<SharedString>,
    size: ControlSize,
    height: DefiniteLength,
    auto_grow: Option<(usize, usize)>,
    max_length: Option<usize>,
    show_count: bool,
    block_start: Option<AnyElement>,
    block_end: Option<AnyElement>,
    disabled: bool,
    read_only: bool,
    status: FieldStatus,
    shake_epoch: u64,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoTextarea, id);

impl MonoTextarea {
    /// Unframed multi-line editor for composites (such as [`super::ChatComposerBar`]) that own
    /// their outer capsule border and focus treatment.
    pub fn unframed(state: &Entity<TextareaState>, theme: &MonoTheme, cx: &mut App) -> AnyElement {
        project_editor_style(
            state,
            theme,
            false,
            false,
            None,
            Role::MultilineTextInput,
            cx,
        );
        div()
            .w_full()
            .text_size(metrics::FONT_SIZE_MD)
            .line_height(metrics::LINE_HEIGHT_MD)
            .text_color(theme.fg)
            .child(Textarea::new(state))
            .into_any_element()
    }

    pub fn new(state: &Entity<TextareaState>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            theme,
            id: None,
            label: None,
            size: ControlSize::default(),
            height: DEFAULT_TEXTAREA_H.into(),
            auto_grow: None,
            max_length: None,
            show_count: false,
            block_start: None,
            block_end: None,
            disabled: false,
            read_only: false,
            status: FieldStatus::Default,
            shake_epoch: 0,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        size: ControlSize;
        status: FieldStatus;
        shake_epoch: u64;
        opt max_length: usize;
        show_count: bool;
        opt_el block_start;
        opt_el block_end;
        disabled: bool;
        read_only: bool;
    }

    pub fn height(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.height = height.into();
        self.auto_grow = None;
        self
    }

    pub fn height_mode(mut self, mode: TextareaHeight) -> Self {
        match mode {
            TextareaHeight::Fixed(px_h) => {
                self.height = px_h.into();
                self.auto_grow = None;
            }
            TextareaHeight::AutoGrow { min_rows, max_rows } => {
                self.auto_grow = Some((min_rows, max_rows));
            }
        }
        self
    }

    pub fn auto_grow(mut self, min_rows: usize, max_rows: usize) -> Self {
        self.auto_grow = Some((min_rows, max_rows));
        self
    }

    pub fn error(mut self, error: bool) -> Self {
        self.status = if error {
            FieldStatus::Error
        } else if self.status == FieldStatus::Error {
            FieldStatus::Default
        } else {
            self.status
        };
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
}

impl_styled!(MonoTextarea);

impl RenderOnce for MonoTextarea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (_, font, line, _, _) = self.size.input_metrics();
        let frame_id = self
            .id
            .unwrap_or_else(|| ("mono-textarea", self.state.entity_id()).into());

        // Keyed guard ensures `set_auto_grow` (which triggers `cx.notify()`) only runs when changed.
        let grow_guard = window.use_keyed_state((frame_id.clone(), "auto-grow"), cx, |_, _| {
            None::<(usize, usize)>
        });
        if let Some((min_rows, max_rows)) = self.auto_grow {
            let clamped = CdkTextareaAutosize::new(min_rows, max_rows).clamped_bounds();
            if *grow_guard.read(cx) != Some(clamped) {
                grow_guard.update(cx, |g, _| *g = Some(clamped));
                self.state
                    .update(cx, |s, cx| s.set_auto_grow(clamped.0, clamped.1, cx));
            }
        }

        project_editor_style(
            &self.state,
            &self.theme,
            self.disabled,
            self.read_only,
            self.label.clone(),
            Role::MultilineTextInput,
            cx,
        );
        let (focused, char_count) = {
            let s = self.state.read(cx);
            (
                !self.disabled && s.focus_handle(cx).is_focused(window),
                s.value().chars().count(),
            )
        };
        let keyboard = window.last_input_was_keyboard();
        let (border_color, emphasized) =
            field_border_spec(&self.theme, self.status, focused, keyboard);
        let bg_color = field_fill(&self.theme, self.read_only);
        let focus_ring = focus_ring_shadows(&self.theme, bg_color);
        let shake_dx = sample_shake_offset(&frame_id, self.shake_epoch, window, cx);
        let state_for_focus = self.state.clone();
        let is_auto_grow = self.auto_grow.is_some();

        let count_el = self.show_count.then(|| {
            let over = self.max_length.is_some_and(|max| char_count > max);
            let label = match self.max_length {
                Some(max) => SharedString::from(format!("{char_count}/{max}")),
                None => SharedString::from(format!("{char_count}")),
            };
            div()
                .id((frame_id.clone(), "count"))
                .test_support()
                .flex_shrink_0()
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(if over {
                    self.theme.err
                } else {
                    self.theme.fg_3
                })
                .child(label.clone().test_text(label))
        });

        let has_footer = self.block_end.is_some() || count_el.is_some();
        let theme = self.theme;
        let disabled = self.disabled;

        InputBase::new(frame_id)
            .role(Role::MultilineTextInput)
            .semantic_owner(self.state.entity_id())
            .focused(focused)
            .disabled(disabled)
            .w_full()
            .flex()
            .flex_col()
            .when(!is_auto_grow, |el| el.h(self.height).min_h(self.height))
            .text_size(font)
            .line_height(line)
            .text_color(if disabled { theme.fg_3 } else { theme.fg })
            .rounded(metrics::RADIUS_MD)
            .bg(bg_color)
            .border_1()
            .border_color(border_color)
            .when(shake_dx != px(0.), |el| el.relative().left(shake_dx))
            .when(!disabled, |el| {
                el.cursor_text()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let handle = state_for_focus.read(cx).focus_handle(cx);
                        if !handle.is_focused(window) {
                            window.focus(&handle, cx);
                        }
                    })
            })
            .when(emphasized, |this| {
                this.shadow(status_ring_shadows(border_color, 1.0))
            })
            .when(!emphasized && focused && keyboard, |this| {
                this.shadow(focus_ring)
            })
            .when(disabled, |this| this.cursor_default().opacity(0.5))
            .refine_style(&self.style)
            .when_some(self.block_start, |el, start| {
                el.child(
                    div()
                        .w_full()
                        .px(metrics::SPACE_8)
                        .pt(metrics::SPACE_6)
                        .pb(metrics::SPACE_4)
                        .border_b_1()
                        .border_color(theme.divider_subtle)
                        .child(start),
                )
            })
            .child(if is_auto_grow {
                div()
                    .w_full()
                    .min_h_0()
                    .p(metrics::SPACE_8)
                    .overflow_hidden()
                    .child(self.state.clone())
            } else {
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .p(metrics::SPACE_8)
                    .overflow_hidden()
                    .child(div().size_full().h(relative(1.0)).child(self.state.clone()))
            })
            .when(has_footer, |el| {
                el.child(
                    div()
                        .w_full()
                        .px(metrics::SPACE_8)
                        .pb(metrics::SPACE_6)
                        .flex_row_dir(cx)
                        .items_center()
                        .justify_between()
                        .gap(metrics::SPACE_8)
                        .child(div().min_w_0().flex_1().children(self.block_end))
                        .children(count_el),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::{TestInput, TestWindowExt};
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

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
                    [
                        ControlSize::Compact,
                        ControlSize::Default,
                        ControlSize::Large,
                    ]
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

    fn assert_border(window: &Window, id: impl Into<ElementId>, width: Pixels, color: Hsla) {
        let scale = window.scale_factor();
        let bounds = window.find(id).bounds().scale(scale);
        let expected_w = width.scale(scale);
        assert!(
            window.painted_quads().iter().any(|quad| {
                quad.bounds == bounds
                    && quad.border_color == color
                    && (quad.border_widths.top - expected_w).0.abs() < 0.05
            }),
            "expected {width:?} border {color:?} at {bounds:?}"
        );
    }

    #[gpui_kit::test]
    fn fields_keep_pixel_heights_and_distinguish_pointer_keyboard_and_error_borders(
        cx: &mut TestAppContext,
    ) {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            for locale in [Locale::EnUs, Locale::Ar] {
                cx.update(|cx| {
                    rv_ui_kit::theme::init(cx);
                    apply_theme_to_gpui(
                        ColorThemeId::ArchivalStone,
                        preference,
                        locale,
                        false,
                        UiFontSize::Default,
                        cx,
                    );
                });
                let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
                let (window, entity) = rv_ui_kit::test_support::open_test_window(
                    cx,
                    Some(size(px(320.), px(360.))),
                    |window, cx| {
                        cx.new(|cx| Fields {
                            inputs: std::array::from_fn(|_| {
                                cx.new(|cx| InputState::new(window, cx).placeholder("Type here"))
                            }),
                            textarea: cx.new(|cx| TextareaState::new(window, cx)),
                            theme,
                            error: false,
                            disabled: false,
                        })
                    },
                );
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    for (ix, height) in [24., 28., 32.].into_iter().enumerate() {
                        let field = window.find(("field", ix));
                        assert_eq!(field.bounds().size.height, px(height));
                        assert_eq!(field.label(), Some(format!("Field {ix}").as_str()));
                        assert_border(window, ("field", ix), px(1.0), theme.input_border);
                    }
                    assert_eq!(window.find("notes").bounds().size.height, px(96.));
                    assert_eq!(window.find("notes").label(), Some("Notes"));

                    // Pointer click -> 1px graphite pointer focus border (no focus-visible ring).
                    window.click(("field", 0_usize), cx);
                    window.render_frame(cx);
                    assert_border(window, ("field", 0_usize), px(1.0), theme.border_strong);

                    // Keyboard Tab -> clean 1.5px outer focus ring without doubling a 1px inner border.
                    window.press("tab", cx);
                    window.render_frame(cx);
                    assert_eq!(window.find(("field", 1_usize)).focused(), Some(true));
                    assert!(
                        !window.painted_quads().iter().any(|quad| {
                            let bounds = window
                                .find(("field", 1_usize))
                                .bounds()
                                .scale(window.scale_factor());
                            quad.bounds == bounds && quad.border_color == theme.focus
                        }),
                        "keyboard-focused field must not double a theme.focus inner border inside its 1.5px focus ring"
                    );
                })
                .expect("verify pointer and keyboard focus borders");

                cx.update(|cx| {
                    entity.update(cx, |view, cx| {
                        view.error = true;
                        cx.notify();
                    });
                });
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    assert_border(window, "notes", px(1.0), theme.err);
                })
                .expect("verify 1px vermilion error border with outer emphasis shadow");

                cx.update(|cx| {
                    entity.update(cx, |view, cx| {
                        view.disabled = true;
                        cx.notify();
                    });
                });
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    window.click(("field", 0_usize), cx);
                    window.input("blocked", cx);
                    assert_eq!(window.find(("field", 0_usize)).value(), Some(""));
                })
                .expect("verify disabled field blocks input");
            }
        }
    }

    #[gpui_kit::test]
    fn ime_composition_helper_tracks_utf16_marked_text_range(cx: &mut TestAppContext) {
        cx.update(rv_ui_kit::theme::init);
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(200.))),
            |window, cx| {
                cx.new(|cx| Fields {
                    inputs: std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx))),
                    textarea: cx.new(|cx| TextareaState::new(window, cx)),
                    theme,
                    error: false,
                    disabled: false,
                })
            },
        );
        let first_input = cx.read(|cx| entity.read(cx).inputs[0].clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(("field", 0_usize), cx);
            window.render_frame(cx);
            assert!(!is_ime_composing(&first_input, cx));
            assert_eq!(ime_marked_utf16_range(&first_input, window, cx), None);

            // Simulate CJK IME preedit composition ("nihao").
            TestInput::new(
                gpui_kit::ElementInputHandler::new(
                    gpui_kit::Bounds::default(),
                    first_input.clone(),
                ),
                window,
            )
            .compose_text(None, "nihao", None, cx);
            window.render_frame(cx);
            assert!(
                is_ime_composing(&first_input, cx),
                "is_ime_composing must be true while CJK preedit is uncommitted"
            );
            assert_eq!(ime_marked_utf16_range(&first_input, window, cx), Some(0..5));

            // Commit CJK candidate ("你好").
            TestInput::new(
                gpui_kit::ElementInputHandler::new(
                    gpui_kit::Bounds::default(),
                    first_input.clone(),
                ),
                window,
            )
            .commit_text("你好", cx);
            window.render_frame(cx);
            assert!(!is_ime_composing(&first_input, cx));
            assert_eq!(ime_marked_utf16_range(&first_input, window, cx), None);
            assert_eq!(first_input.read(cx).value().as_str(), "你好");
        })
        .expect("verify IME marked_text_range guard");
    }

    #[gpui_kit::test]
    fn readonly_clear_mask_warn_shake_and_textarea_autogrow_behave_cleanly(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::base::test_support::texts;

        struct RichFields {
            ro_input: Entity<InputState>,
            edit_input: Entity<InputState>,
            secret_input: Entity<InputState>,
            notes: Entity<TextareaState>,
            theme: MonoTheme,
            shake_epoch: u64,
            status: FieldStatus,
        }

        impl Render for RichFields {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        MonoInput::new(&self.ro_input, self.theme)
                            .id("ro-field")
                            .read_only(true)
                            .cleanable(true)
                            .status(self.status)
                            .shake_epoch(self.shake_epoch)
                            .w(px(220.)),
                    )
                    .child(
                        MonoInput::new(&self.edit_input, self.theme)
                            .id("clear-field")
                            .cleanable(true)
                            .w(px(220.)),
                    )
                    .child(
                        MonoInput::new(&self.secret_input, self.theme)
                            .id("mask-field")
                            .mask_toggle()
                            .w(px(220.)),
                    )
                    .child(
                        MonoTextarea::new(&self.notes, self.theme)
                            .id("auto-notes")
                            .auto_grow(2, 4)
                            .max_length(5)
                            .show_count(true)
                            .block_start(div().id("ta-header").test_support().child("Header"))
                            .block_end(div().id("ta-footer").test_support().child("Hint")),
                    )
            }
        }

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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(420.))),
            |window, cx| {
                let ro = cx.new(|cx| InputState::new(window, cx).default_value("Locked text"));
                let edit = cx.new(|cx| InputState::new(window, cx).default_value("Remove me"));
                let secret = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .default_value("s3cr3t")
                });
                let notes = cx.new(|cx| TextareaState::new(window, cx).default_value("abcdef"));
                cx.new(|_| RichFields {
                    ro_input: ro,
                    edit_input: edit,
                    secret_input: secret,
                    notes,
                    theme,
                    shake_epoch: 0,
                    status: FieldStatus::Warn,
                })
            },
        );

        let edit_entity = cx.read(|cx| entity.read(cx).edit_input.clone());
        let ro_entity = cx.read(|cx| entity.read(cx).ro_input.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Warn status paints 1px theme.warn layout border + outer status shadow (0px jitter).
            assert_border(window, "ro-field", px(1.0), theme.warn);
            // Read-only input blocks edits and hides clear button.
            assert!(window.within("ro-field").try_find("input-clear").is_none());
            window.click("ro-field", cx);
            window.input("extra", cx);
            assert_eq!(ro_entity.read(cx).value().as_str(), "Locked text");

            // Clear button has Role::Button, clears via replace_all, and restores input focus.
            let clear = window.within("clear-field").find("input-clear");
            assert_eq!(clear.role(), Some(Role::Button));
            window.click("input-clear", cx);
            window.render_frame(cx);
            assert_eq!(edit_entity.read(cx).value().as_str(), "");
            assert_eq!(window.find("clear-field").focused(), Some(true));

            // Mask toggle has Role::Button + aria_toggled.
            let mask_btn = window.within("mask-field").find("input-mask-toggle");
            assert_eq!(mask_btn.role(), Some(Role::Button));
            assert_eq!(mask_btn.checked(), Some(false));
            window.click("input-mask-toggle", cx);
            window.render_frame(cx);
            assert_eq!(
                window
                    .within("mask-field")
                    .find("input-mask-toggle")
                    .checked(),
                Some(true)
            );

            // Textarea addons & count render; 6/5 is over limit.
            assert!(window.try_find("ta-header").is_some());
            assert!(window.try_find("ta-footer").is_some());
            assert!(texts(window).iter().any(|t| t.text() == "6/5"));
        })
        .unwrap();

        // Non-reduced motion shake moves X offset on epoch increment and settles back to 0.
        let rest_x = cx
            .update_window(window, |_, window, _| {
                window.find("ro-field").bounds().origin.x
            })
            .unwrap();
        cx.update(|cx| cx.set_reduce_motion(false));
        entity.update(cx, |v, cx| {
            v.shake_epoch = 1;
            v.status = FieldStatus::Error;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(40));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let moved_x = window.find("ro-field").bounds().origin.x;
            assert!(
                (moved_x - rest_x).abs() > px(1.0),
                "expected shake displacement, got rest={rest_x:?}, moved={moved_x:?}"
            );
        })
        .unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(320));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("ro-field").bounds().origin.x, rest_x);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn mono_input_and_textarea_keep_constant_inner_bounds_across_status_transitions(
        cx: &mut TestAppContext,
    ) {
        struct StatusHarness {
            input: Entity<InputState>,
            textarea: Entity<TextareaState>,
            theme: MonoTheme,
            status: FieldStatus,
        }
        impl Render for StatusHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        MonoInput::new(&self.input, self.theme)
                            .id("jitter-input")
                            .status(self.status)
                            .prefix(div().id("jitter-in-prefix").test_support().child("P"))
                            .w(px(240.)),
                    )
                    .child(
                        MonoTextarea::new(&self.textarea, self.theme)
                            .id("jitter-textarea")
                            .status(self.status)
                            .block_start(div().id("jitter-ta-start").test_support().child("H"))
                            .height(px(80.)),
                    )
            }
        }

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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(240.))),
            |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx));
                let textarea = cx.new(|cx| TextareaState::new(window, cx));
                cx.new(|_| StatusHarness {
                    input,
                    textarea,
                    theme,
                    status: FieldStatus::Default,
                })
            },
        );

        let before = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                (
                    window.find("jitter-in-prefix").bounds(),
                    window.find("jitter-ta-start").bounds(),
                )
            })
            .unwrap();

        for status in [FieldStatus::Warn, FieldStatus::Error] {
            entity.update(cx, |v, cx| {
                v.status = status;
                cx.notify();
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let after = (
                    window.find("jitter-in-prefix").bounds(),
                    window.find("jitter-ta-start").bounds(),
                );
                assert_eq!(
                    after.0, before.0,
                    "MonoInput prefix must have 0px layout shift on {status:?}"
                );
                assert_eq!(
                    after.1, before.1,
                    "MonoTextarea block_start must have 0px layout shift on {status:?}"
                );
            })
            .unwrap();
        }
    }
}
