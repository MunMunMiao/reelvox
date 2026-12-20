//! [`SelectableCard`]: a radio card with the full selected / highlighted / hover / focus
//! treatment.
//!
//! Wraps `gpui_kit::base::Radio` so theme pickers, layout presets and dispatch presets stop
//! hand-painting `.bg()` / `.border_color()` / `elevation_shadows` per call site.

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{LogicalStyledExt as _, Radio, ReducedMotion, StyledExt as _, Transition};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, IntoElement, MouseButton, ParentElement, Pixels,
    RenderOnce, SharedString, StyleRefinement, Styled, Window, div, px,
};
use rv_ui_kit::elevation;
use rv_ui_kit::interaction::MonoPressState;
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const RADIO_RING_BORDER: Pixels = px(1.5);
const DOT_POP_BASE: f32 = 0.55;
const DOT_POP_DELTA: f32 = 0.45;

/// A card-shaped radio option: rest, highlighted, selected, hover and keyboard-focus states.
#[derive(IntoElement)]
pub struct SelectableCard {
    id: ElementId,
    radio: Radio,
    theme: MonoTheme,
    checked: bool,
    highlighted: bool,
    disabled: bool,
    radio_indicator: bool,
    radius: Pixels,
    position: Option<(usize, usize)>,
    accessibility_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(
    SelectableCard,
    id,
    checked,
    highlighted,
    disabled,
    radio_indicator,
    position
);

impl SelectableCard {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            radio: Radio::new(id),
            theme,
            checked: false,
            highlighted: false,
            disabled: false,
            radio_indicator: false,
            radius: metrics::RADIUS_MD,
            position: None,
            accessibility_label: None,
            focus_handle: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        /// Paints the crisp elevated selected surface (`bg_elev`) and `1.5px` accent border.
        checked: bool;
        /// Paints the search-highlight fill (`accent_soft`) and accent border.
        highlighted: bool;
        /// Disables pointer and keyboard activation.
        disabled: bool;
        /// Prepends a `16×16` circular radio indicator ring with an `8×8` vermilion center dot
        /// when selected (Sketch Page 02·02 `Pod2_SelectableCard`).
        radio_indicator: bool;
        /// Accessible name announced by assistive technology.
        opt_into accessibility_label: SharedString;
        /// Corner radius (defaults to [`metrics::RADIUS_MD`]).
        radius: Pixels;
    }

    /// Announces the card's `pos`/`size` within its radio group.
    pub fn set_position(mut self, position: usize, size: usize) -> Self {
        self.position = Some((position, size));
        self
    }

    /// Uses a caller-owned focus handle instead of creating keyed state.
    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle.clone());
        self.radio = self.radio.track_focus(focus_handle);
        self
    }

    /// Fires when the user selects this card.
    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.radio = self
            .radio
            .on_change(move |checked, _event, window, cx| handler(&checked, window, cx));
        self
    }

    /// Fires on a left-button double click (welcome presets confirm the layout change).
    pub fn on_double_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.radio = self
            .radio
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                if event.click_count >= 2 {
                    handler(window, cx);
                }
            });
        self
    }
}

impl_styled!(SelectableCard);
impl_parent_element!(SelectableCard);

impl RenderOnce for SelectableCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            radio,
            theme,
            checked,
            highlighted,
            disabled,
            radio_indicator,
            radius,
            position,
            accessibility_label,
            focus_handle,
            style,
            children,
        } = self;

        let animate = motion::should_animate(cx);
        let crisp_snap = Transition::new(motion::dur_snap())
            .easing(motion::ease_crisp())
            .reduced_motion(ReducedMotion::Finish);
        let select_t = if animate {
            motion::sample_bool((id.clone(), "card-sel"), checked, crisp_snap, window, cx)
        } else if checked {
            1.0
        } else {
            0.0
        };

        let resolved_focus = focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state(id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let press_state = window.use_keyed_state((id.clone(), "card-press"), cx, |_, _| {
            MonoPressState::space_only()
        });
        let focused = !disabled && resolved_focus.is_focused(window);
        if !focused && press_state.read(cx).is_active() {
            press_state.update(cx, |s, _| {
                s.sync_focused(false);
            });
        }
        let is_pressed = !disabled && press_state.read(cx).is_active();
        let press_t = if !disabled && animate {
            motion::sample_bool(
                (id.clone(), "card-press-t"),
                is_pressed,
                motion::transition_fast(),
                window,
                cx,
            )
        } else {
            0.0
        };

        let base_fill = if highlighted {
            theme.accent_soft
        } else {
            theme.bg
        };
        let fill = if select_t > 0.0 {
            base_fill.lerp(&theme.bg_elev, select_t)
        } else {
            base_fill
        };
        let rest_border = if highlighted {
            theme.accent
        } else {
            theme.card_border
        };
        let border = if select_t > 0.0 {
            rest_border.lerp(&theme.accent, select_t)
        } else {
            rest_border
        };
        let ring_alpha = if highlighted { 1.0 } else { select_t };
        let ring = elevation::focus_ring_shadows(&theme, fill);

        let mut card = radio
            .checked(checked)
            .rounded(radius)
            .bg(fill)
            .border_1()
            .border_color(border)
            .shadow(elevation::selectable_card_shadows(
                &theme, border, ring_alpha, press_t,
            ))
            .when(!checked && !disabled, move |card| {
                card.hover(move |style| style.bg(theme.bg_hover).border_color(theme.border_strong))
            })
            .focus_visible(move |style| style.border_color(theme.focus).shadow(ring.clone()))
            .when(!disabled, |card| {
                let ps_down = press_state.clone();
                let ps_hover = press_state.clone();
                let ps_up = press_state.clone();
                let ps_out = press_state.clone();
                let ps_kd = press_state.clone();
                let ps_ku = press_state;
                card.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        ps_down.update(cx, |s, _| {
                            s.on_pointer_down();
                        });
                        window.refresh();
                    })
                    .on_hover(move |hovered, window, cx| {
                        let changed = ps_hover.update(cx, |s, _| {
                            s.on_pointer_move(*hovered)
                                != rv_ui_kit::interaction::PressActivation::Ignored
                        });
                        if changed {
                            window.refresh();
                        }
                    })
                    .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                        ps_up.update(cx, |s, _| {
                            s.on_pointer_up(true);
                        });
                        window.refresh();
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                        ps_out.update(cx, |s, _| {
                            s.on_pointer_up(false);
                        });
                        window.refresh();
                    })
                    .on_key_down(move |ev, window, cx| {
                        if let rv_ui_kit::interaction::PressActivation::StateChanged { .. }
                        | rv_ui_kit::interaction::PressActivation::Cancelled =
                            ps_kd.update(cx, |s, _| s.on_key_down(ev))
                        {
                            window.refresh();
                        }
                    })
                    .on_key_up(move |ev, window, cx| {
                        let cur = resolved_focus.is_focused(window);
                        let _ = ps_ku.update(cx, |s, _| s.on_key_up(ev, cur));
                        window.refresh();
                    })
            })
            .when(disabled, |card| card.opacity(0.5).cursor_default())
            .disabled(disabled);
        if let Some((position, size)) = position {
            card = card.set_position(position, size);
        }
        if let Some(label) = accessibility_label {
            card = card.accessibility_label(label);
        }
        if radio_indicator {
            let dot_t = if animate {
                motion::sample_spring(
                    SharedString::from(format!("mono-card:{id:?}:dot")),
                    if checked { 1.0 } else { 0.0 },
                    motion::spring_micro_pop(),
                    window,
                    cx,
                )
            } else if checked {
                1.0
            } else {
                0.0
            };
            let dot_side = metrics::SPACE_8.to_pixels(window.rem_size())
                * (DOT_POP_BASE + DOT_POP_DELTA * dot_t).max(0.0);
            let dot_visible = checked || dot_t > 0.02;
            let dot = div()
                .size(metrics::ICON_SIZE_MD)
                .flex_shrink_0()
                .rounded_full()
                .bg(if checked {
                    theme.bg_elev
                } else {
                    theme.surface_field
                })
                .border(RADIO_RING_BORDER)
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .when(dot_visible, |ring_el| {
                    ring_el.child(
                        div()
                            .size(dot_side)
                            .rounded_full()
                            .bg(theme.accent.opacity(dot_t.clamp(0.0, 1.0))),
                    )
                });
            card.px(metrics::SPACE_12)
                .py(metrics::SPACE_10)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_10)
                .refine_style(&style)
                .child(dot)
                .child(div().flex_1().min_w_0().children(children))
        } else {
            card.px(metrics::SPACE_12)
                .py(metrics::SPACE_10)
                .refine_style(&style)
                .children(children)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct Cards {
        theme: MonoTheme,
        changed: Rc<RefCell<Vec<bool>>>,
        doubled: Rc<Cell<usize>>,
    }

    impl Render for Cards {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let changed = self.changed.clone();
            let doubled = self.doubled.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    SelectableCard::new("card-a", theme)
                        .checked(true)
                        .set_position(1, 2)
                        .accessibility_label("Card A")
                        .on_change(move |checked, _, _| changed.borrow_mut().push(*checked))
                        .child(div().child("A")),
                )
                .child(
                    SelectableCard::new("card-b", theme)
                        .highlighted(true)
                        .set_position(2, 2)
                        .accessibility_label("Card B")
                        .on_change({
                            let changed = self.changed.clone();
                            move |checked, _, _| changed.borrow_mut().push(*checked)
                        })
                        .on_double_click(move |_, _| doubled.set(doubled.get() + 1))
                        .child(div().child("B")),
                )
        }
    }

    type Changes = Rc<RefCell<Vec<bool>>>;

    fn open(
        cx: &mut TestAppContext,
        locale: Locale,
    ) -> (gpui_kit::AnyWindowHandle, Changes, Rc<Cell<usize>>) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let changed = Rc::new(RefCell::new(Vec::new()));
        let doubled = Rc::new(Cell::new(0));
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
            cx.set_reduce_motion(true);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(560.), px(420.))),
            |_, cx| {
                cx.new(|_| Cards {
                    theme,
                    changed: changed.clone(),
                    doubled: doubled.clone(),
                })
            },
        );
        cx.run_until_parked();
        (window, changed, doubled)
    }

    #[gpui_kit::test]
    fn selected_and_highlighted_cards_paint_and_click(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let (window, changed, doubled) = open(cx, Locale::EnUs);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("card-a").role(), Some(Role::RadioButton));
            assert_eq!(window.find("card-a").checked(), Some(true));
            assert_eq!(window.find("card-a").label(), Some("Card A"));
            assert_eq!(window.find("card-b").role(), Some(Role::RadioButton));
            assert_eq!(window.find("card-b").checked(), Some(false));
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.bg_elev)),
                "selected card paints bg_elev"
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.accent),
                "selected card paints accent border"
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.accent_soft)),
                "highlighted card paints accent_soft"
            );

            window.hover("card-b", cx);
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
            "enabled selectable card must show PointingHand cursor"
        );
        cx.update_window(window, |_, window, cx| {
            window.click("card-b", cx);
            window.render_frame(cx);
            window.double_click("card-b", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(
            !changed.borrow().is_empty(),
            "clicking a card fires on_change"
        );
        assert_eq!(doubled.get(), 1, "double click fires once");
    }

    #[gpui_kit::test]
    fn keyboard_activation_selects_the_focused_card(cx: &mut TestAppContext) {
        let (window, changed, _doubled) = open(cx, Locale::EnUs);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for _ in 0..20 {
                if window.find("card-b").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("card-b").focused(), Some(true));
            window.press("space", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(
            !changed.borrow().is_empty(),
            "space activates the focused unchecked radio card"
        );
    }

    #[gpui_kit::test]
    fn cards_render_without_overlap_in_rtl(cx: &mut TestAppContext) {
        let (window, _changed, _doubled) = open(cx, Locale::Ar);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("card-a").role(), Some(Role::RadioButton));
            assert_eq!(window.find("card-b").role(), Some(Role::RadioButton));
            let first = window.find("card-a").bounds();
            let second = window.find("card-b").bounds();
            assert!(first.bottom() <= second.origin.y);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn selection_transition_causes_zero_layout_jitter_across_frames(cx: &mut TestAppContext) {
        use gpui_kit::TestSupportExt as _;
        use gpui_kit::base::RadioGroup;
        use std::time::Duration;

        struct AnimatedRadioStack {
            selected: usize,
            theme: MonoTheme,
        }

        impl Render for AnimatedRadioStack {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let group = (0..3).fold(
                    RadioGroup::new("jitter-group")
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap_1p5(),
                    |group, ix| {
                        group.child(
                            SelectableCard::new(SharedString::from(format!("opt-{ix}")), theme)
                                .checked(self.selected == ix)
                                .radio_indicator(true)
                                .set_position(ix + 1, 3)
                                .accessibility_label(format!("Option {ix}"))
                                .w_full()
                                .px(metrics::SPACE_12)
                                .py(metrics::SPACE_8)
                                .on_change(cx.listener(move |this, checked, _, cx| {
                                    if *checked {
                                        this.selected = ix;
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .w_full()
                                        .min_h(metrics::CONTROL_H_XS)
                                        .line_height(metrics::LINE_HEIGHT_SM)
                                        .text_size(metrics::FONT_SIZE_SM)
                                        .child(format!("Option {ix}")),
                                ),
                        )
                    },
                );
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(group)
                    .child(
                        div()
                            .id("below-sentinel")
                            .test_support()
                            .h(px(32.))
                            .w_full(),
                    )
            }
        }

        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(260.))),
            |_, cx| cx.new(|_| AnimatedRadioStack { selected: 0, theme }),
        );

        let snapshot_ids = ["opt-0", "opt-1", "opt-2", "below-sentinel"];
        let initial_bounds: Vec<_> = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let b: Vec<_> = snapshot_ids
                    .iter()
                    .map(|id| window.find(*id).bounds())
                    .collect();
                assert_eq!(
                    b[0].size.height, b[1].size.height,
                    "selected and unselected radio cards must share identical height"
                );
                assert_eq!(b[1].size.height, b[2].size.height);
                window.click("opt-1", cx);
                b
            })
            .unwrap();

        for step in 0..12 {
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                for (ix, id) in snapshot_ids.iter().enumerate() {
                    let current = window.find(*id).bounds();
                    assert_eq!(
                        current, initial_bounds[ix],
                        "frame {step}: {id} shifted from {:?} to {current:?}",
                        initial_bounds[ix]
                    );
                }
            })
            .unwrap();
        }
    }
}
