//! Section and form chrome: [`SectionHeader`], single-line `36px` description-free
//! [`FieldRow`], [`StepperControl`], [`FieldLabel`], and [`Panel`].

use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt as _, StyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, IntoElement, Modifiers, MouseButton,
    ParentElement, RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, accesskit, div,
    px,
};

use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use rv_ui_kit::elevation::focus_ring_shadows;
use rv_ui_kit::icon::IconName;
use rv_ui_kit::interaction::{HoldSpinSession, step_multiplier};
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

/// Attach `text` as a synthetic `Role::Label` description of the node being built.
pub fn describe(builder: &mut gpui_kit::A11ySubtreeBuilder, text: impl Into<String>) {
    let id = builder.synthetic_node_id("description");
    let mut description = gpui_kit::accesskit::Node::new(Role::Label);
    description.set_label(text.into());
    if builder.push_child(id, description) {
        builder.parent_node().set_described_by(vec![id]);
    }
}

/// Heading above a group of [`FieldRow`]s. `highlighted` paints the search-jump target.
#[derive(Debug, IntoElement)]
pub struct SectionHeader {
    id: SharedString,
    title: SharedString,
    highlighted: bool,
    theme: MonoTheme,
}

impl SectionHeader {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            highlighted: false,
            theme,
        }
    }

    builder_setters! {
        highlighted: bool;
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        div()
            .id(self.id)
            .test_support()
            .flex_shrink_0()
            .pt(metrics::SPACE_16)
            .pb(metrics::SPACE_6)
            .px(metrics::SPACE_24)
            .text_size(metrics::FONT_SIZE_LG)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.fg)
            .when(self.highlighted, |this| {
                this.bg(theme.accent_soft).rounded(metrics::RADIUS_MD)
            })
            .aria_label(self.title.clone())
            .child(self.title.clone().test_text(self.title))
    }
}

/// Vertical height density of a [`FieldRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldRowDensity {
    /// `36px` (`2.25rem`) dense inspector / drawer row.
    #[default]
    Compact,
    /// `42px` (`2.625rem`) Sketch Page 05 Settings card row.
    Standard,
}

/// Horizontal padding preset of a [`FieldRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FieldRowInset {
    /// `24px` page-aligned inset (legacy default for standalone rows).
    #[default]
    Page,
    /// `16px` card-interior inset (used inside [`super::SettingsCard`]).
    Card,
    /// `0px` flush inset (when the caller already supplies horizontal padding).
    Flush,
}

/// Single-line description-free labelled settings row:
/// `Label` on the logical start side and `Control` on the logical end side.
///
/// Any optional `hint` is attached strictly as an accessible `aria_description` for assistive
/// technology — never painted as a second gray subtitle line under the label.
#[derive(IntoElement)]
pub struct FieldRow {
    id: SharedString,
    title: SharedString,
    hint: Option<SharedString>,
    highlighted: bool,
    density: FieldRowDensity,
    inset: FieldRowInset,
    divider: bool,
    control: Option<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(FieldRow, id);

impl FieldRow {
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            hint: None,
            highlighted: false,
            density: FieldRowDensity::Compact,
            inset: FieldRowInset::Page,
            divider: true,
            control: None,
            theme,
        }
    }

    builder_setters! {
        /// Optional screen-reader description (`aria_description`); never painted visually.
        hint: Option<SharedString>;
        /// Paint the search-jump highlight.
        highlighted: bool;
        /// Row height preset (`Compact = 36px`, `Standard = 42px`).
        density: FieldRowDensity;
        /// Horizontal padding preset (`Page = 24px`, `Card = 16px`, `Flush = 0px`).
        inset: FieldRowInset;
        /// Whether to paint the bottom hairline divider (defaults to `true`; `SettingsCard` clears
        /// this on the last row automatically).
        divider: bool;
        opt_el control;
    }

    /// Shorthand for `density(FieldRowDensity::Standard).inset(FieldRowInset::Card)`.
    pub fn in_card(mut self) -> Self {
        self.density = FieldRowDensity::Standard;
        self.inset = FieldRowInset::Card;
        self
    }

    /// Shorthand for `inset(FieldRowInset::Flush)`.
    pub fn flush(mut self) -> Self {
        self.inset = FieldRowInset::Flush;
        self
    }
}

impl RenderOnce for FieldRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let title = self.title;
        let hint = self.hint;
        let height = match self.density {
            FieldRowDensity::Compact => metrics::FIELD_ROW_H,
            FieldRowDensity::Standard => metrics::FIELD_ROW_STANDARD_H,
        };
        let pad_x = match self.inset {
            FieldRowInset::Page => metrics::SPACE_24,
            FieldRowInset::Card => metrics::SPACE_16,
            FieldRowInset::Flush => metrics::SPACE_0,
        };
        div()
            .id(self.id)
            .test_support()
            .flex_shrink_0()
            .h(height)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_16)
            .px(pad_x)
            .bg(if self.highlighted {
                theme.accent_soft
            } else {
                gpui_kit::transparent_black()
            })
            .when(self.divider || self.highlighted, |row| {
                row.border_b(px(1.)).border_color(if self.highlighted {
                    theme.accent
                } else {
                    theme.divider_subtle
                })
            })
            .role(Role::Group)
            .aria_label(title.clone())
            .when_some(hint, |row, hint| {
                row.aria_description(hint.clone())
                    .a11y_synthetic_children(move |builder| describe(builder, hint.to_string()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_start(cx)
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg)
                    .child(title.clone().test_text(title)),
            )
            .child(div().flex_shrink_0().children(self.control))
    }
}

type StepCallback = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type DeltaStepCallback = Rc<dyn Fn(f32, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug)]
struct StepperLiveBounds {
    can_dec: bool,
    can_inc: bool,
    value: Option<f64>,
    min: Option<f64>,
    max: Option<f64>,
    step: f64,
}

impl StepperLiveBounds {
    fn can_step(self, positive: bool) -> bool {
        if positive {
            self.can_inc
                && self
                    .value
                    .zip(self.max)
                    .is_none_or(|(v, max)| v < max - 1e-9)
        } else {
            self.can_dec
                && self
                    .value
                    .zip(self.min)
                    .is_none_or(|(v, min)| v > min + 1e-9)
        }
    }

    fn advance(&mut self, delta: f64) -> bool {
        if let Some(ref mut v) = self.value {
            *v += delta;
            if let Some(min) = self.min {
                *v = v.max(min);
            }
            if let Some(max) = self.max {
                *v = v.min(max);
            }
        }
        self.can_step(delta >= 0.0)
    }
}

/// Numeric stepper control with non-focusable `24×24px` (`1.5rem`) vector `Minus` / `Plus`
/// [`MonoButton`]s flanking a `Role::SpinButton` tabular-numeral readout, `HoldSpinSession`
/// (`400ms -> 60ms`), `Shift ×10` / `Alt ×0.1` multipliers, and focused-only scroll wheel stepping.
#[derive(IntoElement)]
pub struct StepperControl {
    id: SharedString,
    value_label: SharedString,
    accessibility_label: Option<SharedString>,
    decrement_label: SharedString,
    increment_label: SharedString,
    can_decrement: bool,
    can_increment: bool,
    numeric_value: Option<f64>,
    min_value: Option<f64>,
    max_value: Option<f64>,
    step_value: f64,
    disabled: bool,
    on_decrement: Option<StepCallback>,
    on_increment: Option<StepCallback>,
    on_step: Option<DeltaStepCallback>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(StepperControl, id, value_label);

impl StepperControl {
    pub fn new(
        id: impl Into<SharedString>,
        value_label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            value_label: value_label.into(),
            accessibility_label: None,
            decrement_label: SharedString::from("Decrease"),
            increment_label: SharedString::from("Increase"),
            can_decrement: true,
            can_increment: true,
            numeric_value: None,
            min_value: None,
            max_value: None,
            step_value: 1.0,
            disabled: false,
            on_decrement: None,
            on_increment: None,
            on_step: None,
            theme,
        }
    }

    builder_setters! {
        opt_into accessibility_label: SharedString;
        into decrement_label: SharedString;
        into increment_label: SharedString;
        can_decrement: bool;
        can_increment: bool;
        opt numeric_value: f64;
        opt min_value: f64;
        opt max_value: f64;
        step_value: f64;
        disabled: bool;
        opt_rc on_decrement: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_increment: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_step: (f32, &mut Window, &mut App);
    }
}

impl RenderOnce for StepperControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let dec_id = SharedString::from(format!("{}-dec", self.id));
        let inc_id = SharedString::from(format!("{}-inc", self.id));
        let val_id = SharedString::from(format!("{}-value", self.id));
        let step_base = if self.step_value.is_finite() && self.step_value != 0.0 {
            self.step_value.abs()
        } else {
            1.0
        };
        let live_bounds_spec = StepperLiveBounds {
            can_dec: !self.disabled && self.can_decrement,
            can_inc: !self.disabled && self.can_increment,
            value: self.numeric_value,
            min: self.min_value,
            max: self.max_value,
            step: step_base,
        };
        let dec_disabled = !live_bounds_spec.can_step(false);
        let inc_disabled = !live_bounds_spec.can_step(true);

        let root_id: ElementId = self.id.clone().into();
        let focus_handle = window
            .use_keyed_state((root_id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = !self.disabled && focus_handle.is_focused(window);
        let keyboard = window.last_input_was_keyboard();

        let bounds_state =
            window.use_keyed_state((root_id.clone(), "bounds"), cx, |_, _| live_bounds_spec);
        bounds_state.update(cx, |b, _| *b = live_bounds_spec);

        let spin_session = window.use_keyed_state((root_id.clone(), "spin"), cx, |_, _| {
            HoldSpinSession::default()
        });
        let spin_mods =
            window.use_keyed_state((root_id, "spin-mods"), cx, |_, _| Modifiers::default());

        let on_dec = self.on_decrement;
        let on_inc = self.on_increment;
        let on_step = self.on_step;

        let fire_step = Rc::new(
            move |positive: bool,
                  modifiers: Modifiers,
                  window: &mut Window,
                  cx: &mut App|
                  -> bool {
                let sign = if positive { 1.0 } else { -1.0 };
                let delta =
                    sign * bounds_state.read(cx).step * f64::from(step_multiplier(modifiers));
                if !bounds_state.read(cx).can_step(positive) {
                    return false;
                }
                if let Some(ref cb) = on_step {
                    cb(delta as f32, window, cx);
                } else if positive {
                    if let Some(ref cb) = on_inc {
                        cb(&ClickEvent::default(), window, cx);
                    }
                } else if let Some(ref cb) = on_dec {
                    cb(&ClickEvent::default(), window, cx);
                }
                let keep_going = bounds_state.update(cx, |b, _| b.advance(delta));
                window.refresh();
                keep_going
            },
        );

        let build_btn = |btn_id: SharedString,
                         icon: IconName,
                         label: SharedString,
                         positive: bool,
                         btn_disabled: bool| {
            let btn = MonoButton::icon_only(btn_id, icon, label)
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .focusable(false)
                .disabled(btn_disabled)
                .w(metrics::STEPPER_BTN_SIZE)
                .h(metrics::STEPPER_BTN_SIZE);
            if btn_disabled {
                return btn;
            }
            let sess_down = spin_session.clone();
            let sess_up = spin_session.clone();
            let sess_out = spin_session.clone();
            let mods_down = spin_mods.clone();
            let fire_hold = Rc::clone(&fire_step);
            let fire_a11y = Rc::clone(&fire_step);
            btn.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
                mods_down.update(cx, |m, _| *m = ev.modifiers);
                let mods_tick = mods_down.clone();
                let fire_tick = Rc::clone(&fire_hold);
                HoldSpinSession::start(&sess_down, window, cx, move |window, cx| {
                    let mods = *mods_tick.read(cx);
                    fire_tick(positive, mods, window, cx)
                });
            })
            .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                HoldSpinSession::stop(&sess_up, cx);
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                HoldSpinSession::stop(&sess_out, cx);
            })
            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                fire_a11y(positive, Modifiers::default(), window, cx);
            })
        };

        let dec_btn = build_btn(
            dec_id,
            IconName::Minus,
            self.decrement_label,
            false,
            dec_disabled,
        );
        let inc_btn = build_btn(
            inc_id,
            IconName::Plus,
            self.increment_label,
            true,
            inc_disabled,
        );

        let fire_keys = Rc::clone(&fire_step);
        let fire_wheel = fire_step;
        let wheel_focus = focus_handle.clone();

        div()
            .id(self.id)
            .test_support()
            .track_focus(&focus_handle.tab_stop(!self.disabled))
            .role(Role::SpinButton)
            .when_some(self.accessibility_label, |el, label| el.aria_label(label))
            .when_some(self.numeric_value, |el, v| el.aria_numeric_value(v))
            .when_some(self.min_value, |el, v| el.aria_min_numeric_value(v))
            .when_some(self.max_value, |el, v| el.aria_max_numeric_value(v))
            .aria_numeric_value_step(step_base)
            .rounded(metrics::RADIUS_CONTROL)
            .when(focused && keyboard, |el| {
                el.shadow(focus_ring_shadows(&theme, theme.bg))
            })
            .when(!self.disabled, |el| {
                el.on_key_down(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let dir = match key {
                        "up" | "arrowup" | "right" | "arrowright" => Some(true),
                        "down" | "arrowdown" | "left" | "arrowleft" => Some(false),
                        _ => None,
                    };
                    if let Some(positive) = dir {
                        fire_keys(positive, ev.keystroke.modifiers, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                })
                .on_scroll(move |ev, window, cx| {
                    if !wheel_focus.is_focused(window) {
                        return;
                    }
                    let delta = ev.delta.pixel_delta(window.line_height());
                    if delta.y == px(0.) {
                        return;
                    }
                    fire_wheel(delta.y > px(0.), ev.modifiers, window, cx);
                    cx.stop_propagation();
                })
            })
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .child(dec_btn)
            .child(
                div()
                    .id(val_id)
                    .test_support()
                    .min_w(metrics::SPACE_32)
                    .px(metrics::SPACE_4)
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_features(tabular_font_features())
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if self.disabled { theme.fg_3 } else { theme.fg })
                    .child(self.value_label.clone().test_text(self.value_label)),
            )
            .child(inc_btn)
    }
}

/// Small secondary label above a stacked form control.
#[derive(Debug, IntoElement)]
pub struct FieldLabel {
    id: Option<ElementId>,
    label: SharedString,
    theme: MonoTheme,
}

impl FieldLabel {
    pub fn new(label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: None,
            label: label.into(),
            theme,
        }
    }

    builder_setters! {
        opt_into id: ElementId;
    }
}

impl RenderOnce for FieldLabel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let label = div()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(self.theme.fg_2);
        let text = self.label.clone().test_text(self.label.clone());
        match self.id {
            Some(id) => label
                .id(id)
                .test_support()
                .aria_label(self.label)
                .child(text)
                .into_any_element(),
            None => label.child(text).into_any_element(),
        }
    }
}

/// Inset card: subtle fill, 1 px border, `RADIUS_MD`, `SPACE_12` padding and a column of
/// children `SPACE_8` apart.
#[derive(IntoElement)]
pub struct Panel {
    id: Option<ElementId>,
    aria_label: Option<SharedString>,
    theme: MonoTheme,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(Panel, id);

impl Panel {
    pub fn new(theme: MonoTheme) -> Self {
        Self {
            id: None,
            aria_label: None,
            theme,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        opt_into aria_label: SharedString;
    }
}

impl_parent_element!(Panel);
impl_styled!(Panel);

impl RenderOnce for Panel {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(metrics::RADIUS_MD)
            .bg(theme.surface_inset)
            .border_1()
            .border_color(theme.border_strong)
            .refine_style(&self.style)
            .children(self.children);
        match self.id {
            Some(id) => panel
                .id(id)
                .test_support()
                .when_some(self.aria_label, |panel, label| panel.aria_label(label))
                .into_any_element(),
            None => panel.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AnyWindowHandle, Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct FormHarness {
        theme: MonoTheme,
        steps: Rc<Cell<i32>>,
    }

    impl Render for FormHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let steps_dec = Rc::clone(&self.steps);
            let steps_inc = Rc::clone(&self.steps);
            let val = format!("{} px", self.steps.get());
            div()
                .id("form-root")
                .size_full()
                .flex()
                .flex_col()
                .child(SectionHeader::new("form-section", "Library", theme).highlighted(true))
                .child(
                    FieldRow::new("form-row", "Font size", theme)
                        .hint(Some("Accessible hint only".into()))
                        .control(
                            StepperControl::new("font-step", val, theme)
                                .accessibility_label("Font size stepper")
                                .on_decrement(move |_, _, _| {
                                    steps_dec.set(steps_dec.get() - 1);
                                })
                                .on_increment(move |_, _, _| {
                                    steps_inc.set(steps_inc.get() + 1);
                                }),
                        ),
                )
                .child(
                    Panel::new(theme)
                        .id("form-panel")
                        .aria_label("Summary")
                        .child(FieldLabel::new("Name", theme).id("form-label")),
                )
        }
    }

    fn open(cx: &mut TestAppContext, locale: Locale) -> (AnyWindowHandle, Rc<Cell<i32>>) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let steps = Rc::new(Cell::new(16));
        let steps_ref = Rc::clone(&steps);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(560.), px(320.))),
            |_, cx| {
                cx.new(|_| FormHarness {
                    theme,
                    steps: steps_ref,
                })
            },
        );
        (window, steps)
    }

    #[gpui_kit::test]
    fn field_row_is_single_line_36px_description_free_and_stepper_uses_24px_buttons(
        cx: &mut TestAppContext,
    ) {
        let (window, steps) = open(cx, Locale::EnUs);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let row = window.find("form-row");
            assert_eq!(row.role(), Some(Role::Group));
            assert_eq!(row.label(), Some("Font size"));
            assert_eq!(row.description(), Some("Accessible hint only"));
            assert_eq!(row.bounds().size.height, px(36.));
            assert!(
                !texts(window)
                    .iter()
                    .any(|t| t.text() == "Accessible hint only"),
                "FieldRow must remain visually description-free"
            );

            assert_eq!(
                window.find("font-step-dec").bounds().size,
                size(px(24.), px(24.))
            );
            assert_eq!(
                window.find("font-step-inc").bounds().size,
                size(px(24.), px(24.))
            );

            window.click("font-step-inc", cx);
            assert_eq!(steps.get(), 17);
            window.click("font-step-dec", cx);
            assert_eq!(steps.get(), 16);
        })
        .expect("verify FieldRow and StepperControl");
    }

    #[gpui_kit::test]
    fn field_row_mirrors_label_and_control_in_rtl(cx: &mut TestAppContext) {
        let (window, _) = open(cx, Locale::Ar);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let title = texts(window)
                .into_iter()
                .find(|t| t.text() == "Font size")
                .expect("Font size label")
                .bounds();
            let control = window.find("font-step").bounds();
            assert!(
                control.right() < title.left(),
                "RTL: control sits on the left end"
            );
        })
        .expect("verify RTL FieldRow");
    }

    #[gpui_kit::test]
    fn stepper_spin_button_focus_hold_modifiers_wheel_and_bounds(cx: &mut TestAppContext) {
        use gpui_kit::{
            FocusHandle, InputEvent as _, MouseDownEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
        };
        struct BoundHarness {
            theme: MonoTheme,
            value: Rc<Cell<i32>>,
            other_focus: FocusHandle,
        }

        impl Render for BoundHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let val_dec = Rc::clone(&self.value);
                let val_inc = Rc::clone(&self.value);
                let val_step = Rc::clone(&self.value);
                let v = self.value.get();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("sibling-focus")
                            .test_support()
                            .track_focus(&self.other_focus)
                            .child("Sibling"),
                    )
                    .child(
                        StepperControl::new("gain-step", format!("{v}"), self.theme)
                            .numeric_value(f64::from(v))
                            .min_value(0.0)
                            .max_value(25.0)
                            .step_value(1.0)
                            .on_step(move |delta, _, _| {
                                val_step.set((val_step.get() + delta.round() as i32).clamp(0, 25));
                            })
                            .on_decrement(move |_, _, _| val_dec.set(val_dec.get() - 1))
                            .on_increment(move |_, _, _| val_inc.set(val_inc.get() + 1)),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let value = Rc::new(Cell::new(5));
        let val_ref = Rc::clone(&value);
        cx.update(rv_ui_kit::theme::init);
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(200.))),
            |_, cx| {
                let other_focus = cx.focus_handle();
                cx.new(|_| BoundHarness {
                    theme,
                    value: val_ref,
                    other_focus,
                })
            },
        );
        let sibling = cx.read(|cx| entity.read(cx).other_focus.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("gain-step").role(), Some(Role::SpinButton));

            // Focused sibling retains focus when non-focusable -/+ buttons are clicked.
            window.focus(&sibling, cx);
            window.render_frame(cx);
            window.click("gain-step-inc", cx);
            window.render_frame(cx);
            assert_eq!(value.get(), 6);
            assert!(sibling.is_focused(window));

            // Focus SpinButton and use Shift+Up (+10) & focused wheel (+1).
            window.press("tab", cx);
            assert_eq!(window.find("gain-step").focused(), Some(true));
            window.dispatch_event(
                gpui_kit::KeyDownEvent {
                    keystroke: gpui_kit::Keystroke {
                        modifiers: Modifiers::shift(),
                        key: "up".into(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(value.get(), 16);

            let center = window.find("gain-step").bounds().center();
            window.dispatch_event(
                ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(gpui_kit::point(0., 1.0)),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(value.get(), 17);
        })
        .unwrap();

        // Hold + button to saturate max bound 25 and stop cleanly.
        cx.update_window(window, |_, window, cx| {
            let center = window.find("gain-step-inc").bounds().center();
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
        assert_eq!(value.get(), 18);
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_step_hold_delay());
        cx.run_until_parked();
        assert_eq!(value.get(), 19);
        for _ in 0..8 {
            cx.executor()
                .advance_clock(rv_ui_kit::motion::dur_step_hold_interval());
            cx.run_until_parked();
        }
        assert_eq!(value.get(), 25);
        cx.update_window(window, |_, window, cx| {
            let center = window.find("gain-step-inc").bounds().center();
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
            window.render_frame(cx);
            assert_eq!(window.find("gain-step-inc").disabled(), Some(true));
        })
        .unwrap();
    }
}
