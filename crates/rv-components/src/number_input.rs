//! Pure `GPUI + gpui_kit::base::input` numeric editor ([`MonoNumberInput`]) with
//! [`ClampBehavior`], `HoldSpinSession` continuous stepping, `Shift`/`Alt` precision multipliers,
//! focused-only wheel stepping, and optional horizontal scrub-label drag.

use std::time::Instant;

use gpui_kit::base::input::{InputAccessibility, InputBase, InputEditorStyle, InputState};
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt as _, StepAction, StyledExt as _, TestSupportExt as _,
    TestTextExt as _, step_value,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, Focusable as _, IntoElement, Modifiers, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, RenderOnce, Role, SharedString, StyleRefinement, Styled,
    Window, accesskit, div, px,
};

use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use super::input::{FieldStatus, field_border_spec};
use rv_ui_kit::cdk::drag_drop::WindowDragCapture;
use rv_ui_kit::cdk::text_field::is_ime_composing;
use rv_ui_kit::elevation::{focus_ring_shadows, status_ring_shadows};
use rv_ui_kit::icon::IconName;
use rv_ui_kit::interaction::{HoldSpinSession, step_multiplier};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

const SCRUB_PX_PER_STEP: f32 = 6.0;
const SHAKE_AMPLITUDE_PX: f32 = 6.0;
const SHAKE_CYCLES: f32 = 2.0;

/// When [`MonoNumberInput`] clamps an out-of-range typed numeric value into `[min, max]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClampBehavior {
    /// Allow intermediate typing while focused and clamp when focus leaves or `Enter` is pressed.
    #[default]
    Blur,
    /// Clamp parsed values immediately on change/render.
    Always,
    /// Never rewrite out-of-range typed text automatically (stepper & wheel still respect bounds).
    None,
}

#[derive(Clone, Copy, Debug, Default)]
struct NumberSpec {
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    precision: Option<usize>,
}

impl NumberSpec {
    fn clamp(self, value: f64) -> f64 {
        let mut out = value;
        if let Some(min) = self.min {
            out = out.max(min);
        }
        if let Some(max) = self.max {
            out = out.min(max);
        }
        out
    }

    fn format(self, value: f64) -> String {
        let clamped = self.clamp(value);
        match self.precision {
            Some(digits) => format!("{clamped:.digits$}"),
            None => {
                let step_digits = fraction_digits(&self.step.to_string());
                if step_digits > 0 {
                    format!("{clamped:.step_digits$}")
                } else {
                    let rounded = clamped.round();
                    if (clamped - rounded).abs() < 1e-9 {
                        format!("{}", rounded as i64)
                    } else {
                        format!("{clamped}")
                    }
                }
            }
        }
    }
}

fn fraction_digits(text: &str) -> usize {
    text.split('.').nth(1).map_or(0, str::len)
}

#[derive(Default)]
struct ShakeState {
    last_epoch: u64,
    started_at: Option<Instant>,
}

#[derive(Default)]
struct ScrubState {
    active: bool,
    last_x: Pixels,
    accum_value: f64,
    initial_text: SharedString,
}

fn sample_shake_offset(id: &ElementId, epoch: u64, window: &mut Window, cx: &mut App) -> Pixels {
    let state = window.use_keyed_state((id.clone(), "num-shake"), cx, |_, _| ShakeState::default());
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
    px(SHAKE_AMPLITUDE_PX * (t * std::f32::consts::TAU * SHAKE_CYCLES).sin() * (1.0 - t))
}

fn is_at_bound(text: &str, action: StepAction, spec: NumberSpec) -> bool {
    let bound = match action {
        StepAction::Increment => spec.max,
        StepAction::Decrement => spec.min,
    };
    let Some(bound) = bound else {
        return false;
    };
    let Ok(val) = text.trim().parse::<f64>() else {
        return action == StepAction::Decrement;
    };
    match action {
        StepAction::Increment => val >= bound,
        StepAction::Decrement => val <= bound,
    }
}

fn apply_number_step(
    state: &Entity<InputState>,
    spec: NumberSpec,
    action: StepAction,
    multiplier: f64,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let current_text = state.read(cx).value().to_string();
    let effective_step = (spec.step.abs().max(f64::MIN_POSITIVE)) * multiplier;
    let next_opt = step_value(&current_text, action, effective_step, spec.min, spec.max);
    let Some(mut next_text) = next_opt else {
        return false;
    };
    if let (Some(digits), Ok(parsed)) = (spec.precision, next_text.parse::<f64>()) {
        next_text = format!("{:.digits$}", spec.clamp(parsed));
    }
    state.update(cx, |s, cx| {
        s.replace_all(next_text.clone(), window, cx);
    });
    !is_at_bound(&next_text, action, spec)
}

fn clamp_editor_value(
    state: &Entity<InputState>,
    spec: NumberSpec,
    window: &mut Window,
    cx: &mut App,
) {
    let current = state.read(cx).value().to_string();
    let Ok(parsed) = current.trim().parse::<f64>() else {
        return;
    };
    let clamped = spec.clamp(parsed);
    if (clamped - parsed).abs() <= 1e-12 && spec.precision.is_none() {
        return;
    }
    let formatted = spec.format(clamped);
    if formatted != current {
        state.update(cx, |s, cx| {
            s.replace_all(formatted, window, cx);
        });
    }
}

/// Pure `GPUI` archival numeric field with stepper buttons, keyboard & wheel stepping,
/// blur clamping, `Shift ×10` / `Alt ×0.1` step modifiers, and optional scrub-label drag.
#[derive(IntoElement)]
pub struct MonoNumberInput {
    state: Entity<InputState>,
    id: Option<ElementId>,
    theme: MonoTheme,
    size: ControlSize,
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
    precision: Option<usize>,
    clamp_behavior: ClampBehavior,
    stepper: bool,
    controls_right: bool,
    scrub_label: Option<SharedString>,
    unit: Option<SharedString>,
    prefix: Option<AnyElement>,
    suffix: Option<AnyElement>,
    disabled: bool,
    read_only: bool,
    status: FieldStatus,
    shake_epoch: u64,
    aria_label: Option<SharedString>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoNumberInput, id);

impl MonoNumberInput {
    pub fn new(state: &Entity<InputState>, theme: MonoTheme) -> Self {
        Self {
            state: state.clone(),
            id: None,
            theme,
            size: ControlSize::default(),
            min: None,
            max: None,
            step: 1.0,
            precision: None,
            clamp_behavior: ClampBehavior::Blur,
            stepper: true,
            controls_right: false,
            scrub_label: None,
            unit: None,
            prefix: None,
            suffix: None,
            disabled: false,
            read_only: false,
            status: FieldStatus::Default,
            shake_epoch: 0,
            aria_label: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        size: ControlSize;
        opt min: f64;
        opt max: f64;
        step: f64;
        opt precision: usize;
        clamp_behavior: ClampBehavior;
        stepper: bool;
        flag controls_right;
        opt_into scrub_label: SharedString;
        opt_into unit: SharedString;
        opt_el prefix;
        opt_el suffix;
        disabled: bool;
        read_only: bool;
        status: FieldStatus;
        shake_epoch: u64;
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

impl_styled!(MonoNumberInput);

impl RenderOnce for MonoNumberInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame_id = self
            .id
            .unwrap_or_else(|| ("mono-number-input", self.state.entity_id()).into());
        let spec = NumberSpec {
            min: self.min,
            max: self.max,
            step: if self.step.is_finite() && self.step != 0.0 {
                self.step.abs()
            } else {
                1.0
            },
            precision: self.precision,
        };

        // Ensure default numeric mask once without triggering notifications inside render.
        let mask_guard = window.use_keyed_state((frame_id.clone(), "num-mask"), cx, |_, _| false);
        if !*mask_guard.read(cx) {
            mask_guard.update(cx, |done, _| *done = true);
            self.state.update(cx, |s, _| s.ensure_number_mask());
        }

        let theme = self.theme;
        let bg = if self.read_only {
            theme.bg_subtle
        } else {
            theme.surface_field
        };
        let editor_style = InputEditorStyle {
            foreground: if self.disabled { theme.fg_3 } else { theme.fg },
            muted_foreground: theme.fg_3,
            background: bg,
            border: theme.input_border,
            selection: theme.selection_bg,
            caret: theme.fg,
            ..InputEditorStyle::default()
        };
        let aria_label = self.aria_label.clone();
        let disabled = self.disabled;
        let read_only = self.read_only;
        self.state.update(cx, |s, cx| {
            s.set_disabled(disabled, cx);
            s.set_readonly(read_only, cx);
            s.set_editor_style(editor_style);
            let placeholder = s.presentation().placeholder().clone();
            let placeholder_opt = (!placeholder.is_empty()).then_some(placeholder);
            s.set_accessibility(
                InputAccessibility::new(Some(Role::SpinButton))
                    .with_label(aria_label)
                    .with_placeholder(placeholder_opt),
            );
        });

        let focus_handle = self.state.read(cx).focus_handle(cx);
        let focused = !disabled && focus_handle.is_focused(window);
        let was_focused =
            window.use_keyed_state((frame_id.clone(), "was-focused"), cx, |_, _| false);
        let prev_focused = *was_focused.read(cx);
        if prev_focused != focused {
            was_focused.update(cx, |f, _| *f = focused);
            if prev_focused && !focused && self.clamp_behavior == ClampBehavior::Blur {
                clamp_editor_value(&self.state, spec, window, cx);
            }
        } else if self.clamp_behavior == ClampBehavior::Always {
            clamp_editor_value(&self.state, spec, window, cx);
        }

        let current_text = self.state.read(cx).value().to_string();
        let current_num = current_text.trim().parse::<f64>().ok();
        let interactive = !disabled && !read_only;
        let dec_disabled = !interactive || is_at_bound(&current_text, StepAction::Decrement, spec);
        let inc_disabled = !interactive || is_at_bound(&current_text, StepAction::Increment, spec);

        let spin_session = window.use_keyed_state((frame_id.clone(), "spin"), cx, |_, _| {
            HoldSpinSession::default()
        });
        let scrub_state = window.use_keyed_state((frame_id.clone(), "scrub"), cx, |_, _| {
            ScrubState::default()
        });
        let spin_mods = window.use_keyed_state((frame_id.clone(), "spin-mods"), cx, |_, _| {
            Modifiers::default()
        });

        let make_spin_btn = |action: StepAction, btn_disabled: bool, icon: IconName, a11y: &str| {
            let suffix = match action {
                StepAction::Decrement => "dec",
                StepAction::Increment => "inc",
            };
            let btn = MonoButton::icon_only((frame_id.clone(), suffix), icon, a11y)
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .focusable(false)
                .disabled(btn_disabled);

            if btn_disabled {
                return btn;
            }
            let st_down = self.state.clone();
            let sess_down = spin_session.clone();
            let sess_up = spin_session.clone();
            let sess_out = spin_session.clone();
            let mods_down = spin_mods.clone();
            let st_a11y = self.state.clone();
            btn.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                let st = st_down.clone();
                let fh = st.read(cx).focus_handle(cx);
                if !fh.is_focused(window) {
                    window.focus(&fh, cx);
                }
                mods_down.update(cx, |m, _| *m = ev.modifiers);
                let mods_tick = mods_down.clone();
                HoldSpinSession::start(&sess_down, window, cx, move |window, cx| {
                    let mult = f64::from(step_multiplier(*mods_tick.read(cx)));
                    let keep = apply_number_step(&st, spec, action, mult, window, cx);
                    window.refresh();
                    keep
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                HoldSpinSession::stop(&sess_up, cx);
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                HoldSpinSession::stop(&sess_out, cx);
            })
            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                apply_number_step(&st_a11y, spec, action, 1.0, window, cx);
            })
        };

        let (dec_icon, inc_icon) = if self.controls_right {
            (IconName::ChevronDown, IconName::ChevronUp)
        } else {
            (IconName::Minus, IconName::Plus)
        };
        let dec_btn = self
            .stepper
            .then(|| make_spin_btn(StepAction::Decrement, dec_disabled, dec_icon, "Decrease"));
        let inc_btn = self
            .stepper
            .then(|| make_spin_btn(StepAction::Increment, inc_disabled, inc_icon, "Increase"));

        let scrub_el = self.scrub_label.map(|label| {
            let st_scrub = self.state.clone();
            let ss = scrub_state.clone();
            div()
                .id((frame_id.clone(), "scrub"))
                .test_support()
                .flex_shrink_0()
                .px(metrics::SPACE_4)
                .h_full()
                .flex()
                .items_center()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(if disabled { theme.fg_3 } else { theme.fg_2 })
                .when(interactive, |el| {
                    el.cursor_ew_resize()
                        .hover(move |s| s.text_color(theme.fg))
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            let fh = st_scrub.read(cx).focus_handle(cx);
                            if !fh.is_focused(window) {
                                window.focus(&fh, cx);
                            }
                            let text = st_scrub.read(cx).value();
                            let initial_val = text.trim().parse::<f64>().unwrap_or(0.0);
                            ss.update(cx, |s, _| {
                                s.active = true;
                                s.last_x = ev.position.x;
                                s.accum_value = initial_val;
                                s.initial_text = text;
                            });
                        })
                })
                .child(label.clone().test_text(label))
        });

        let unit_el = self.unit.map(|u| {
            div()
                .flex_shrink_0()
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(u.clone().test_text(u))
        });

        let (height, font, pad_x, radius) = self.size.number_input_metrics();
        let keyboard = window.last_input_was_keyboard();
        let (border_color, emphasized) = field_border_spec(&theme, self.status, focused, keyboard);
        let focus_ring = focus_ring_shadows(&theme, bg);
        let shake_dx = sample_shake_offset(&frame_id, self.shake_epoch, window, cx);

        let st_focus = self.state.clone();
        let st_keys = self.state.clone();
        let st_wheel = self.state.clone();
        let st_move = self.state.clone();
        let st_esc = self.state.clone();
        let scrub_move = scrub_state.clone();
        let scrub_esc = scrub_state.clone();
        let scrub_up = scrub_state;
        let rtl = LayoutDirection::global(cx).is_rtl();

        let (left_dec, right_dec) = if self.controls_right {
            (None, dec_btn)
        } else {
            (dec_btn, None)
        };
        let (left_inc, right_inc) = if self.controls_right {
            (None, inc_btn)
        } else {
            (inc_btn, None)
        };

        InputBase::new(frame_id)
            .semantic_owner(self.state.entity_id())
            .focused(focused)
            .disabled(disabled)
            .role(Role::SpinButton)
            .when_some(self.aria_label, |el, l| el.aria_label(l))
            .when_some(current_num, |el, v| el.aria_numeric_value(v))
            .when_some(spec.min, |el, v| el.aria_min_numeric_value(v))
            .when_some(spec.max, |el, v| el.aria_max_numeric_value(v))
            .aria_numeric_value_step(spec.step)
            .w_full()
            .h(height)
            .px(pad_x)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .font_features(tabular_font_features())
            .text_size(font)
            .text_color(if disabled { theme.fg_3 } else { theme.fg })
            .rounded(radius)
            .bg(bg)
            .border_1()
            .border_color(border_color)
            .when(emphasized, |el| {
                el.shadow(status_ring_shadows(border_color, 1.0))
            })
            .when(!emphasized && focused && keyboard, |el| {
                el.shadow(focus_ring)
            })
            .when(shake_dx != px(0.), |el| el.relative().left(shake_dx))
            .when(!disabled, |el| {
                el.cursor_text()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let fh = st_focus.read(cx).focus_handle(cx);
                        if !fh.is_focused(window) {
                            window.focus(&fh, cx);
                        }
                    })
            })
            .when(disabled, |el| el.cursor_default().opacity(0.5))
            .when(interactive, |el| {
                el.on_key_down(move |ev, window, cx| {
                    if is_ime_composing(&st_keys, cx) {
                        return;
                    }
                    let key = ev.keystroke.key.as_str();
                    if key == "escape" && scrub_esc.read(cx).active {
                        let restore = scrub_esc.update(cx, |s, _| {
                            s.active = false;
                            s.initial_text.clone()
                        });
                        st_esc.update(cx, |s, cx| s.replace_all(restore, window, cx));
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                    if key == "enter" {
                        if self.clamp_behavior != ClampBehavior::None {
                            clamp_editor_value(&st_keys, spec, window, cx);
                        }
                        return;
                    }
                    let mult = f64::from(step_multiplier(ev.keystroke.modifiers));
                    match key {
                        "up" | "arrowup" => {
                            apply_number_step(
                                &st_keys,
                                spec,
                                StepAction::Increment,
                                mult,
                                window,
                                cx,
                            );
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                        "down" | "arrowdown" => {
                            apply_number_step(
                                &st_keys,
                                spec,
                                StepAction::Decrement,
                                mult,
                                window,
                                cx,
                            );
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                        "pageup" => {
                            apply_number_step(
                                &st_keys,
                                spec,
                                StepAction::Increment,
                                10.0,
                                window,
                                cx,
                            );
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                        "pagedown" => {
                            apply_number_step(
                                &st_keys,
                                spec,
                                StepAction::Decrement,
                                10.0,
                                window,
                                cx,
                            );
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                        "home" if !ev.keystroke.modifiers.modified() => {
                            if let Some(min) = spec.min {
                                let txt = spec.format(min);
                                st_keys.update(cx, |s, cx| s.replace_all(txt, window, cx));
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        }
                        "end" if !ev.keystroke.modifiers.modified() => {
                            if let Some(max) = spec.max {
                                let txt = spec.format(max);
                                st_keys.update(cx, |s, cx| s.replace_all(txt, window, cx));
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                        }
                        _ => {}
                    }
                })
                .on_scroll(move |ev, window, cx| {
                    if !st_wheel.read(cx).focus_handle(cx).is_focused(window) {
                        return;
                    }
                    let delta = ev.delta.pixel_delta(window.line_height());
                    if delta.y == px(0.) {
                        return;
                    }
                    let action = if delta.y > px(0.) {
                        StepAction::Increment
                    } else {
                        StepAction::Decrement
                    };
                    let mult = f64::from(step_multiplier(ev.modifiers));
                    apply_number_step(&st_wheel, spec, action, mult, window, cx);
                    cx.stop_propagation();
                })
                .child(WindowDragCapture::new(
                    move |ev: &MouseMoveEvent, window, cx| {
                        if !scrub_move.read(cx).active {
                            return;
                        }
                        if !ev.dragging() {
                            scrub_move.update(cx, |s, _| s.active = false);
                            return;
                        }
                        let next_val = scrub_move.update(cx, |s, _| {
                            let raw_dx = (ev.position.x - s.last_x).as_f32();
                            let dx = if rtl { -raw_dx } else { raw_dx };
                            s.last_x = ev.position.x;
                            let mult = f64::from(step_multiplier(ev.modifiers));
                            let delta =
                                (f64::from(dx) / f64::from(SCRUB_PX_PER_STEP)) * spec.step * mult;
                            s.accum_value = spec.clamp(s.accum_value + delta);
                            s.accum_value
                        });
                        let formatted = spec.format(next_val);
                        st_move.update(cx, |s, cx| {
                            if s.value().as_str() != formatted {
                                s.replace_all(formatted, window, cx);
                            }
                        });
                        cx.stop_propagation();
                    },
                    move |ev: &MouseUpEvent, _, cx| {
                        if ev.button == MouseButton::Left && scrub_up.read(cx).active {
                            scrub_up.update(cx, |s, _| s.active = false);
                        }
                    },
                ))
            })
            .when_some(scrub_el, |el, s| el.child(s))
            .when_some(self.prefix, |el, p| {
                el.child(div().flex_shrink_0().child(p))
            })
            .when_some(left_dec, |el, b| el.child(b))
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
            .when_some(unit_el, |el, u| el.child(u))
            .when_some(self.suffix, |el, s| {
                el.child(div().flex_shrink_0().child(s))
            })
            .when_some(left_inc, |el, b| el.child(b))
            .when(self.controls_right && self.stepper, |el| {
                el.child(
                    div()
                        .h_full()
                        .flex()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_2)
                        .when_some(right_dec, |row, b| row.child(b))
                        .when_some(right_inc, |row, b| row.child(b)),
                )
            })
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, InputEvent as _, Modifiers, MouseDownEvent, MouseUpEvent, Render, ScrollDelta,
        ScrollEvent, TestAppContext, point, px, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct NumHarness {
        state: Entity<InputState>,
        theme: MonoTheme,
    }

    impl Render for NumHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    MonoNumberInput::new(&self.state, self.theme)
                        .id("gain-num")
                        .min(-12.0)
                        .max(12.0)
                        .step(1.0)
                        .unit("dB")
                        .scrub_label("Gain")
                        .aria_label("Gain")
                        .w(px(260.)),
                )
                .child(MonoButton::new("blur-sink", "Done").build(&self.theme, cx))
        }
    }

    #[gpui_kit::test]
    fn number_input_steps_clamps_on_blur_keeps_focus_and_supports_shift_modifiers_and_wheel(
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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(200.))),
            |window, cx| {
                let state = cx.new(|cx| InputState::new(window, cx).default_value("0"));
                cx.new(|_| NumHarness { state, theme })
            },
        );
        let input_entity = cx.read(|cx| entity.read(cx).state.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("gain-num").role(), Some(Role::SpinButton));

            // Click increment keeps editor focused and steps once.
            window.click((ElementId::from("gain-num"), "inc"), cx);
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "1");
            assert_eq!(window.find("gain-num").focused(), Some(true));

            // Up arrow steps +1; Shift+Down steps -10 -> -8.
            window.press("up", cx);
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "2");

            window.dispatch_event(
                gpui_kit::KeyDownEvent {
                    keystroke: gpui_kit::Keystroke {
                        modifiers: Modifiers::shift(),
                        key: "down".into(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "-8");

            // Focused mouse wheel up increments by 1 -> -7.
            let center = window.find("gain-num").bounds().center();
            window.dispatch_event(
                ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(gpui_kit::point(0., 1.0)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "-7");

            // Out-of-range typed value stays while editing until blur clamp.
            input_entity.update(cx, |s, cx| s.replace_all("99", window, cx));
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "99");
            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(input_entity.read(cx).value().as_str(), "12");
            assert_eq!(
                window.find((ElementId::from("gain-num"), "inc")).disabled(),
                Some(true)
            );
        })
        .unwrap();

        // Hold decrement continuously steps after 400ms -> 60ms.
        cx.update_window(window, |_, window, cx| {
            let center = window
                .find((ElementId::from("gain-num"), "dec"))
                .bounds()
                .center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        assert_eq!(
            cx.read(|cx| input_entity.read(cx).value().to_string()),
            "11"
        );
        cx.executor().advance_clock(motion::dur_step_hold_delay());
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| input_entity.read(cx).value().to_string()),
            "10"
        );
        cx.executor()
            .advance_clock(motion::dur_step_hold_interval());
        cx.run_until_parked();
        assert_eq!(cx.read(|cx| input_entity.read(cx).value().to_string()), "9");

        cx.update_window(window, |_, window, cx| {
            let center = window
                .find((ElementId::from("gain-num"), "dec"))
                .bounds()
                .center();
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn number_input_scrub_continues_when_pointer_leaves_field_hitbox(cx: &mut TestAppContext) {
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
            Some(size(px(400.), px(260.))),
            |window, cx| {
                let state = cx.new(|cx| InputState::new(window, cx).default_value("0"));
                cx.new(|_| NumHarness { state, theme })
            },
        );
        let input_entity = cx.read(|cx| entity.read(cx).state.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let field_bounds = window.find("gain-num").bounds();
            let scrub_center = window
                .find((ElementId::from("gain-num"), "scrub"))
                .bounds()
                .center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: scrub_center,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            let outside_pos = point(scrub_center.x + px(60.), field_bounds.bottom() + px(110.));
            assert!(!field_bounds.contains(&outside_pos));
            window.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position: outside_pos,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let scrubbed: f64 = input_entity.read(cx).value().parse().expect("numeric");
            assert!(
                scrubbed > 0.0,
                "scrubbing outside field vertical hitbox must still change value, got {scrubbed}"
            );

            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: outside_pos,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position: point(scrub_center.x, scrub_center.y),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            let after_release: f64 = input_entity.read(cx).value().parse().expect("numeric");
            assert!(
                (after_release - scrubbed).abs() < 1e-4,
                "mouse up outside must stop scrubbing"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn number_input_keeps_constant_inner_bounds_between_default_and_error_status(
        cx: &mut TestAppContext,
    ) {
        struct StatusNumHarness {
            state: Entity<InputState>,
            theme: MonoTheme,
            status: FieldStatus,
        }
        impl Render for StatusNumHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().p_4().child(
                    MonoNumberInput::new(&self.state, self.theme)
                        .id("jitter-num")
                        .status(self.status)
                        .scrub_label("Gain")
                        .w(px(220.)),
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
            Some(size(px(320.), px(160.))),
            |window, cx| {
                let state = cx.new(|cx| InputState::new(window, cx).default_value("0"));
                cx.new(|_| StatusNumHarness {
                    state,
                    theme,
                    status: FieldStatus::Default,
                })
            },
        );
        let before = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window
                    .find((ElementId::from("jitter-num"), "scrub"))
                    .bounds()
            })
            .unwrap();

        entity.update(cx, |v, cx| {
            v.status = FieldStatus::Error;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let after = window
                .find((ElementId::from("jitter-num"), "scrub"))
                .bounds();
            assert_eq!(
                after, before,
                "MonoNumberInput scrub label must have 0px layout shift on Error status"
            );
        })
        .unwrap();
    }
}
