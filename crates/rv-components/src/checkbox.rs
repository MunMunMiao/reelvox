//! [`MonoCheckbox`]: pure `GPUI + gpui_kit::base::Checkbox` 3-state checkbox.
//!
//! Renders vector [`IconName::Check`] when checked and vector [`IconName::Minus`] when
//! indeterminate (**zero unicode characters**), with built-in pointer cursor semantics and
//! the `1.5px` solid zero-blur `Focus-Visible` ring.

use std::rc::Rc;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{Checkbox, CheckboxIndicator, LogicalStyledExt as _, StyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, IntoElement, MouseButton, ParentElement, Rems,
    RenderOnce, SharedString, StyleRefinement, Styled, Transformation, Window, div, px, rems, size,
};

use rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::{MonoPressState, PressActivation};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, ShellTheme, metrics};

pub use gpui_kit::base::CheckboxState;

const GLYPH_POP_BASE: f32 = 0.55;
const GLYPH_POP_DELTA: f32 = 0.45;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CheckboxSize {
    XSmall,
    #[default]
    Small,
}

impl CheckboxSize {
    const fn box_side(self) -> Rems {
        match self {
            Self::XSmall => rems(14.0 / rv_core::REM_BASE_PX),
            Self::Small => rems(16.0 / rv_core::REM_BASE_PX),
        }
    }

    const fn glyph_side(self) -> Rems {
        match self {
            Self::XSmall => rems(10.0 / rv_core::REM_BASE_PX),
            Self::Small => metrics::ICON_SIZE_XS,
        }
    }
}

type ChangeCallback = Rc<dyn Fn(&bool, &mut Window, &mut App)>;
type StateChangeCallback = Rc<dyn Fn(CheckboxState, &mut Window, &mut App)>;

/// Pure-GPUI 3-state checkbox (`Unchecked`, `Checked`, `Indeterminate`).
#[derive(IntoElement)]
pub struct MonoCheckbox {
    id: ElementId,
    state: CheckboxState,
    size: CheckboxSize,
    disabled: bool,
    theme: Option<MonoTheme>,
    accessibility_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    on_change: Option<ChangeCallback>,
    on_state_change: Option<StateChangeCallback>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoCheckbox, id, state, disabled);

impl MonoCheckbox {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: CheckboxState::Unchecked,
            size: CheckboxSize::Small,
            disabled: false,
            theme: None,
            accessibility_label: None,
            focus_handle: None,
            on_change: None,
            on_state_change: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    pub fn state(mut self, state: CheckboxState) -> Self {
        self.state = state;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        if !matches!(self.state, CheckboxState::Indeterminate) {
            self.state = if checked {
                CheckboxState::Checked
            } else {
                CheckboxState::Unchecked
            };
        } else if checked {
            self.state = CheckboxState::Checked;
        }
        self
    }

    pub fn indeterminate(mut self, indeterminate: bool) -> Self {
        if indeterminate {
            self.state = CheckboxState::Indeterminate;
        } else if matches!(self.state, CheckboxState::Indeterminate) {
            self.state = CheckboxState::Unchecked;
        }
        self
    }

    pub fn xsmall(mut self) -> Self {
        self.size = CheckboxSize::XSmall;
        self
    }

    pub fn small(mut self) -> Self {
        self.size = CheckboxSize::Small;
        self
    }

    builder_setters! {
        disabled: bool;
        opt theme: MonoTheme;
        opt_into accessibility_label: SharedString;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_change: (&bool, &mut Window, &mut App);
        opt_rc on_state_change: (CheckboxState, &mut Window, &mut App);
    }

    pub fn on_click(self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change(handler)
    }
}

impl_styled!(MonoCheckbox);
impl_parent_element!(MonoCheckbox);

impl RenderOnce for MonoCheckbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme.unwrap_or_else(|| ShellTheme::global(cx).theme);
        let filled = matches!(
            self.state,
            CheckboxState::Checked | CheckboxState::Indeterminate
        );
        let animate = motion::should_animate(cx);
        let fill_t = if animate {
            motion::sample_bool(
                (self.id.clone(), "cb-fill"),
                filled,
                motion::transition_fast(),
                window,
                cx,
            )
        } else if filled {
            1.0
        } else {
            0.0
        };
        let pop_t = if animate {
            motion::sample_spring(
                SharedString::from(format!("mono-cb:{:?}:pop", self.id)),
                if filled { 1.0 } else { 0.0 },
                motion::spring_micro_pop(),
                window,
                cx,
            )
        } else if filled {
            1.0
        } else {
            0.0
        };
        let box_bg = theme.surface_field.lerp(&theme.accent_fill, fill_t);
        let box_border = theme.input_border.lerp(&theme.accent_fill, fill_t);
        let focus_border = theme.focus;
        let glyph = match self.state {
            CheckboxState::Checked => Some(IconName::Check),
            CheckboxState::Indeterminate => Some(IconName::Minus),
            CheckboxState::Unchecked => None,
        };
        let last_glyph = window.use_keyed_state((self.id.clone(), "cb-glyph"), cx, |_, _| glyph);
        if let Some(g) = glyph {
            last_glyph.update(cx, |slot, _| *slot = Some(g));
        }
        let render_glyph = glyph.or_else(|| (pop_t > 0.05).then(|| *last_glyph.read(cx)).flatten());
        let icon_scale = (GLYPH_POP_BASE + GLYPH_POP_DELTA * pop_t).max(0.0);

        let indicator = CheckboxIndicator::new()
            .state(self.state)
            .disabled(self.disabled)
            .size(self.size.box_side())
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::RADIUS_KEYCAP)
            .bg(box_bg)
            .border(px(1.))
            .border_color(box_border)
            .when_some(render_glyph, |el, name| {
                let mut icon = Icon::new(name)
                    .with_size(self.size.glyph_side())
                    .text_color(theme.accent_fill_fg.opacity(pop_t.clamp(0.0, 1.0)));
                if (icon_scale - 1.0).abs() > 1e-3 {
                    icon = icon.transform(Transformation::scale(size(icon_scale, icon_scale)));
                }
                el.child(icon)
            });

        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let press_state = window.use_keyed_state((self.id.clone(), "press"), cx, |_, _| {
            MonoPressState::space_only()
        });
        let focused = !self.disabled && focus_handle.is_focused(window);
        if !focused && press_state.read(cx).is_active() {
            press_state.update(cx, |s, _| {
                s.sync_focused(false);
            });
        }

        let next_state = match self.state {
            CheckboxState::Unchecked | CheckboxState::Indeterminate => CheckboxState::Checked,
            CheckboxState::Checked => CheckboxState::Unchecked,
        };
        let on_change = self.on_change;
        let on_state_change = self.on_state_change;
        let fire_toggle = Rc::new(
            move |next: CheckboxState, window: &mut Window, cx: &mut App| {
                if let Some(ref cb) = on_state_change {
                    cb(next, window, cx);
                }
                if let Some(ref cb) = on_change {
                    let checked = matches!(next, CheckboxState::Checked);
                    cb(&checked, window, cx);
                }
            },
        );

        let mut checkbox = Checkbox::new(self.id)
            .state(self.state)
            .disabled(self.disabled)
            .track_focus(&focus_handle)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .rounded(metrics::RADIUS_KEYCAP)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(if self.disabled { theme.fg_3 } else { theme.fg })
            .border(FOCUS_VISIBLE_RING_PX)
            .border_color(gpui_kit::transparent_black())
            .focus_visible(move |s| s.border_color(focus_border))
            .when(!self.disabled, |this| this.cursor_pointer())
            .when(self.disabled, |this| this.cursor_default().opacity(0.55))
            .when_some(self.accessibility_label, |this, label| {
                this.accessibility_label(label)
            })
            .child(indicator);

        if !self.children.is_empty() {
            checkbox = checkbox.child(div().min_w_0().children(self.children));
        }

        if !self.disabled {
            let fire_click = Rc::clone(&fire_toggle);
            checkbox = checkbox.on_change(move |next, ev, window, cx| {
                // MonoPressState::space_only() owns Space KeyUp activation and leaves Enter free to bubble.
                if !matches!(ev, gpui_kit::ClickEvent::Keyboard(_)) {
                    fire_click(next, window, cx);
                }
            });
            let ps_down = press_state.clone();
            let ps_up = press_state.clone();
            let ps_out = press_state.clone();
            let ps_kd = press_state.clone();
            let ps_ku = press_state;
            let fire_ku = fire_toggle;
            let fh_ku = focus_handle;
            checkbox = checkbox
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    ps_down.update(cx, |s, _| {
                        s.on_pointer_down();
                    });
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    ps_up.update(cx, |s, _| {
                        s.on_pointer_up(true);
                    });
                })
                .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                    ps_out.update(cx, |s, _| {
                        s.on_pointer_up(false);
                    });
                })
                .on_key_down(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    if key == "enter" && !ev.keystroke.modifiers.modified() {
                        // WAI-ARIA CheckBox activates on Space only; prevent `div().on_click`'s
                        // Enter fallback without blocking Enter from bubbling to forms/dialogs.
                        window.prevent_default();
                        return;
                    }
                    let unmod_space =
                        !ev.keystroke.modifiers.modified() && (key == "space" || key == " ");
                    match ps_kd.update(cx, |s, _| s.on_key_down(ev)) {
                        PressActivation::StateChanged { .. } => {
                            window.prevent_default();
                            window.refresh();
                        }
                        PressActivation::Cancelled => {
                            window.prevent_default();
                            cx.stop_propagation();
                            window.refresh();
                        }
                        PressActivation::Ignored if unmod_space => {
                            window.prevent_default();
                        }
                        _ => {}
                    }
                })
                .on_key_up(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let cur_focused = fh_ku.is_focused(window);
                    match ps_ku.update(cx, |s, _| s.on_key_up(ev, cur_focused)) {
                        PressActivation::Activate => {
                            window.prevent_default();
                            fire_ku(next_state, window, cx);
                            window.refresh();
                        }
                        PressActivation::Cancelled => {
                            window.prevent_default();
                            window.refresh();
                        }
                        _ => {
                            if !ev.keystroke.modifiers.modified() && (key == "space" || key == " ")
                            {
                                window.prevent_default();
                            }
                        }
                    }
                });
        }

        checkbox.refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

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
                    MonoCheckbox::new("cb-mixed")
                        .indeterminate(true)
                        .accessibility_label("Mixed option"),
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
    fn checkbox_supports_three_vector_states_pointer_cursor_and_toggles(cx: &mut TestAppContext) {
        let checked = Rc::new(Cell::new(false));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(160.))),
            |_, cx| {
                let checked = Rc::clone(&checked);
                cx.new(|_| CheckboxHarness { checked })
            },
        );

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
        );
        assert_ne!(
            hover_cursor(cx, "cb-disabled").as_deref(),
            Some("PointingHand"),
        );

        cx.update_window(window, |_, window, cx| {
            assert_eq!(window.find("cb-enabled").role(), Some(Role::CheckBox));
            assert_eq!(window.find("cb-enabled").checked(), Some(false));
            assert_eq!(window.find("cb-mixed").indeterminate(), Some(true));
            window.click("cb-enabled", cx);
            window.render_frame(cx);
        })
        .expect("click checkbox");
        assert!(checked.get());
    }

    #[gpui_kit::test]
    fn checkbox_toggles_on_space_and_ignores_enter_without_blocking_bubble(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::test::TestEventExt;
        let state_seen = Rc::new(Cell::new(CheckboxState::Unchecked));
        let bubbled_enter = Rc::new(Cell::new(0usize));
        struct SpaceOnlyHarness {
            state: Rc<Cell<CheckboxState>>,
            bubbled: Rc<Cell<usize>>,
        }
        impl Render for SpaceOnlyHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let st = Rc::clone(&self.state);
                let bubbled = Rc::clone(&self.bubbled);
                div()
                    .size_full()
                    .on_key_down(move |ev, _, _| {
                        if ev.keystroke.key.as_str() == "enter" {
                            bubbled.set(bubbled.get() + 1);
                        }
                    })
                    .child(
                        MonoCheckbox::new("cb-space")
                            .state(self.state.get())
                            .accessibility_label("Space only")
                            .on_state_change(move |next, _, _| st.set(next)),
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
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(280.), px(100.))),
            |_, cx| {
                cx.new(|_| SpaceOnlyHarness {
                    state: Rc::clone(&state_seen),
                    bubbled: Rc::clone(&bubbled_enter),
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find("cb-space").focused(), Some(true));

            // Enter must NOT toggle checkbox, and MUST bubble to parent form/dialog.
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(state_seen.get(), CheckboxState::Unchecked);
            assert_eq!(bubbled_enter.get(), 1);

            // Space activates on KeyUp.
            window.key_down("space", false, cx);
            assert_eq!(state_seen.get(), CheckboxState::Unchecked);
            window.key_up("space", cx);
            assert_eq!(state_seen.get(), CheckboxState::Checked);
        })
        .unwrap();
    }
}
