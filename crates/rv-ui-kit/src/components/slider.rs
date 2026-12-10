//! A fixed hit area around GPUI Base's accessible, RTL-aware slider.

use crate::theme::{MonoTheme, metrics, tabular_font_features};
use gpui_kit::base::{
    ElementExt as _, LayoutDirection, LogicalStyledExt as _, POPUP_PRIORITY, Positioner, Slider,
    SliderIndicator, SliderThumb, SliderTrack, TestSupportExt as _,
};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, App, Bounds, DefiniteLength, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, MouseButton, ParentElement, Pixels, RenderOnce,
    Role, SharedString, Styled, Window, accesskit, deferred, div, point, px, relative,
};
use std::cell::Cell;
use std::rc::Rc;

/// Domain-free slider skin; all input and accessibility behavior belongs to Base Slider.
#[derive(IntoElement, Debug)]
pub struct TrackSlider {
    id: &'static str,
    slider: Entity<SliderState>,
    label: SharedString,
    theme: MonoTheme,
    disabled: bool,
    always_show_thumb: bool,
    width: Option<Pixels>,
    min_width: Option<Pixels>,
    flex: bool,
    hover_track_height: DefiniteLength,
    drag_badge: Option<(&'static str, SharedString, SharedString)>,
}

impl TrackSlider {
    pub fn new(
        id: &'static str,
        slider: &Entity<SliderState>,
        label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id,
            slider: slider.clone(),
            label: label.into(),
            theme,
            disabled: false,
            always_show_thumb: false,
            width: None,
            min_width: None,
            flex: false,
            hover_track_height: metrics::SPACE_6.into(),
            drag_badge: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn always_show_thumb(mut self, show: bool) -> Self {
        self.always_show_thumb = show;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }
    pub fn min_width(mut self, width: Pixels) -> Self {
        self.min_width = Some(width);
        self
    }
    pub fn flex_1(mut self) -> Self {
        self.flex = true;
        self
    }
    pub fn hover_track_height(mut self, height: impl Into<DefiniteLength>) -> Self {
        self.hover_track_height = height.into();
        self
    }

    /// Shows `text` in a non-interactive floating readout above the thumb while
    /// the slider is being dragged or keyboard-focused.
    pub fn drag_badge(
        mut self,
        id: &'static str,
        text: impl Into<SharedString>,
        aria_label: impl Into<SharedString>,
    ) -> Self {
        self.drag_badge = Some((id, text.into(), aria_label.into()));
        self
    }
}

impl RenderOnce for TrackSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = window
            .use_keyed_state(self.id, cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = focus.is_focused(window);
        let keyboard_focused = focused && window.last_input_was_keyboard();
        let drag = window.use_keyed_state((ElementId::from(self.id), "dragging"), cx, |_, _| false);
        // A `Release` can arrive after the pointer-down that started the drag (keyboard
        // focus, a cancelled gesture, an unmounted-and-remounted slider). Clear the keyed
        // drag flag from the slider state itself so it never outlives the gesture.
        window.use_keyed_state((ElementId::from(self.id), "drag-release"), cx, {
            let slider = self.slider.clone();
            let drag = drag.clone();
            move |_, cx| {
                cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                    if matches!(event, SliderEvent::Release(_)) {
                        drag.update(cx, |dragging, cx| {
                            if *dragging {
                                *dragging = false;
                                cx.notify();
                            }
                        });
                    }
                })
            }
        });
        let show_thumb =
            (!self.disabled && (*drag.read(cx) || self.always_show_thumb)) || keyboard_focused;
        let show_badge = !self.disabled && (*drag.read(cx) || keyboard_focused);
        let percentage = self.slider.read(cx).percentage().end;
        let position = relative(percentage);
        let theme = self.theme;
        let group: SharedString = format!("track-slider-{}", self.id).into();
        let hover_height = self.hover_track_height;
        let drag_badge = self.drag_badge.filter(|_| show_badge);
        let rtl = LayoutDirection::global(cx).is_rtl();
        let badge_gap = metrics::SPACE_4.to_pixels(window.rem_size());
        let track_bounds = window
            .use_keyed_state((ElementId::from(self.id), "track-bounds"), cx, |_, _| {
                Rc::new(Cell::new(None::<Bounds<Pixels>>))
            })
            .read(cx)
            .clone();
        let control = Slider::new(&self.slider)
            .h(metrics::CONTROL_H_SM)
            .disabled(self.disabled)
            .accessibility_label(self.label)
            .when(self.disabled, |this| this.opacity(0.45).cursor_default())
            .when(!self.disabled || focused, |this| {
                this.track_focus(&focus.clone().tab_stop(!self.disabled))
            })
            .when(self.flex, |this| this.flex_1().min_w_0())
            .when_some(self.width, |this, width| this.w(width))
            .when_some(self.min_width, |this, width| this.min_w(width))
            .child(
                SliderTrack::new(&self.slider)
                    .disabled(self.disabled)
                    .group(group.clone())
                    .h(metrics::CONTROL_H_SM)
                    .w_full()
                    .flex()
                    .items_center()
                    .when(!self.disabled, |this| {
                        this.cursor_pointer().capture_any_mouse_down({
                            let drag = drag.clone();
                            move |event, window, cx| {
                                if event.button == MouseButton::Left {
                                    drag.update(cx, |drag, cx| {
                                        *drag = true;
                                        cx.notify();
                                    });
                                    focus.focus(window, cx);
                                }
                            }
                        })
                    })
                    .capture_any_mouse_up({
                        let drag = drag.clone();
                        move |event, _, cx| {
                            if event.button == MouseButton::Left {
                                drag.update(cx, |drag, cx| {
                                    if *drag {
                                        *drag = false;
                                        cx.notify();
                                    }
                                });
                            }
                        }
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        drag.update(cx, |drag, cx| {
                            if *drag {
                                *drag = false;
                                cx.notify();
                            }
                        });
                    })
                    .child(
                        SliderIndicator::new(&self.slider)
                            .relative()
                            .w_full()
                            .h(metrics::SPACE_4)
                            .rounded_full()
                            .bg(theme.border_strong)
                            .on_prepaint({
                                let track_bounds = Rc::clone(&track_bounds);
                                let badge_visible = show_badge;
                                move |bounds, window, cx| {
                                    let previous = track_bounds.replace(Some(bounds));
                                    // The deferred readout is anchored to prepaint bounds;
                                    // when those change while it is visible (first frame or
                                    // a resize during keyboard focus) redraw once so it
                                    // immediately tracks the new position.
                                    if badge_visible && previous != Some(bounds) {
                                        window.defer(cx, |window, _| window.refresh());
                                    }
                                }
                            })
                            .when(show_thumb, |this| this.h(hover_height))
                            .when(!self.disabled, |this| {
                                this.group_hover(group.clone(), move |style| style.h(hover_height))
                            })
                            .child(
                                div()
                                    .absolute()
                                    .inset_s(px(0.), cx)
                                    .w(position)
                                    .h_full()
                                    .rounded_full()
                                    .bg(theme.accent),
                            )
                            .child(
                                SliderThumb::new(&self.slider)
                                    .disabled(self.disabled)
                                    .absolute()
                                    .top(relative(0.5))
                                    .mt(-metrics::SPACE_6)
                                    .inset_s(position, cx)
                                    .ms(-metrics::SPACE_6, cx)
                                    .size(metrics::SPACE_12)
                                    .rounded_full()
                                    .bg(theme.slider_thumb)
                                    .border_1()
                                    .border_color(if keyboard_focused {
                                        theme.focus
                                    } else {
                                        theme.slider_thumb_border
                                    })
                                    .opacity(if show_thumb { 1. } else { 0. })
                                    .when(!self.disabled, |this| {
                                        this.group_hover(group, |style| style.opacity(1.))
                                    }),
                            ),
                    )
                    .when_some(drag_badge, |this, (badge_id, badge_text, badge_aria)| {
                        let Some(bounds) = track_bounds.get() else {
                            return this;
                        };
                        let thumb_x = if rtl {
                            bounds.right() - bounds.size.width * percentage
                        } else {
                            bounds.left() + bounds.size.width * percentage
                        };
                        this.child(
                            deferred(
                                Positioner::corner(
                                    Anchor::BottomCenter,
                                    point(thumb_x, bounds.top() - badge_gap),
                                )
                                .margin(badge_gap)
                                .child(
                                    div()
                                        .id(badge_id)
                                        .test_support()
                                        .aria_label(badge_aria)
                                        .bg(theme.fg)
                                        .text_color(theme.bg)
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .whitespace_nowrap()
                                        .font_features(tabular_font_features())
                                        .px(metrics::SPACE_6)
                                        .py(metrics::SPACE_2)
                                        .rounded(metrics::RADIUS_SM)
                                        .shadow(crate::elevation::elevation_shadows(
                                            rv_core::ElevationLevel::Popover,
                                            &theme,
                                        ))
                                        .child(badge_text),
                                ),
                            )
                            .with_priority(POPUP_PRIORITY),
                        )
                    }),
            );
        IdentifiedSlider {
            id: self.id,
            element: control.render(window, cx).into_element(),
        }
        .into_any_element()
    }
}

// GPUI Kit generates the slider ID. Supply the caller selector on that same element.
struct IdentifiedSlider<E> {
    id: &'static str,
    element: E,
}

impl<E: Element> Element for IdentifiedSlider<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.element
            .prepaint(id, inspector, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }

    fn a11y_role(&self) -> Option<Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, InputEvent as _, MouseDownEvent, MouseUpEvent, Render, TestAppContext, div, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct SliderHarness {
        slider: Entity<SliderState>,
        disabled: bool,
        theme: MonoTheme,
        always: bool,
    }

    impl Render for SliderHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .child(
                    TrackSlider::new("test-seek", &self.slider, "Seek", self.theme)
                        .always_show_thumb(self.always)
                        .width(px(200.))
                        .min_width(px(100.))
                        .hover_track_height(px(8.))
                        .disabled(self.disabled),
                )
                .child(div().id("outside-slider").test_support().size(px(40.)))
        }
    }

    struct DragBadgeHarness {
        slider: Entity<SliderState>,
        theme: MonoTheme,
    }

    impl Render for DragBadgeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .p(px(40.))
                .child(
                    TrackSlider::new("test-vol", &self.slider, "Volume", self.theme)
                        .width(px(120.))
                        .drag_badge("test-vol-badge", "75%", "Volume: 75%"),
                )
                .child(div().id("outside-slider").test_support().size(px(40.)))
        }
    }

    struct NarrowDragBadgeHarness {
        slider: Entity<SliderState>,
        theme: MonoTheme,
        label: SharedString,
        disabled: bool,
    }

    impl Render for NarrowDragBadgeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().p(px(40.)).child(
                TrackSlider::new("test-narrow", &self.slider, "Volume", self.theme)
                    .width(px(56.))
                    .disabled(self.disabled)
                    .drag_badge("test-narrow-badge", self.label.clone(), self.label.clone()),
            )
        }
    }

    #[gpui_kit::test]
    fn narrow_drag_badge_keeps_multi_word_muted_labels_on_one_line_and_disabled_suppresses_it(
        cx: &mut TestAppContext,
    ) {
        for label in ["Son coupé", "Без звука"] {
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
            });
            let label: SharedString = label.into();
            let (window, _) = crate::test_support::open_test_window(
                cx,
                Some(size(px(260.), px(140.))),
                |_, cx| {
                    cx.new(|cx| NarrowDragBadgeHarness {
                        slider: cx.new(|_| SliderState::new().default_value(75.)),
                        theme: MonoTheme::resolve(
                            ColorThemeId::StudioStone,
                            ThemePreference::Dark,
                            true,
                        ),
                        label: label.clone(),
                        disabled: false,
                    })
                },
            );
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.press("tab", cx);
                let badge = window.find("test-narrow-badge");
                assert!(badge.visible(), "{label} must surface while focused");
                let expected: &str = &label;
                assert_eq!(badge.label(), Some(expected));
                // The readout is content-sized: two wrapped lines would double this.
                assert!(
                    badge.bounds().size.height <= px(22.),
                    "{label} badge wrapped onto {}px",
                    f32::from(badge.bounds().size.height)
                );
            })
            .unwrap();
        }

        // A disabled slider never arms the badge, even under a press.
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
        });
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(260.), px(140.))), |_, cx| {
                cx.new(|cx| NarrowDragBadgeHarness {
                    slider: cx.new(|_| SliderState::new().default_value(75.)),
                    theme: MonoTheme::resolve(
                        ColorThemeId::StudioStone,
                        ThemePreference::Dark,
                        true,
                    ),
                    label: SharedString::from("Son coupé"),
                    disabled: true,
                })
            });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find("test-narrow").bounds().center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: center,
                    modifiers: window.modifiers(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window.try_find("test-narrow-badge").is_none(),
                "a disabled slider must not paint its drag badge"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn track_slider_drag_badge_shows_only_on_drag_or_keyboard_focus_and_preserves_24px_bounds(
        cx: &mut TestAppContext,
    ) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let (window, _) = crate::test_support::open_test_window(
                cx,
                Some(size(px(320.), px(160.))),
                |_, cx| {
                    cx.new(|cx| DragBadgeHarness {
                        slider: cx.new(|_| SliderState::new().default_value(75.)),
                        theme: MonoTheme::resolve(
                            ColorThemeId::StudioStone,
                            ThemePreference::Dark,
                            true,
                        ),
                    })
                },
            );
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let rest = window.find("test-vol").bounds();
                assert_eq!(rest.size, size(px(120.), px(24.)));
                assert!(window.try_find("test-vol-badge").is_none());

                // Passive hover never reveals the readout.
                window.hover("test-vol", cx);
                assert!(window.try_find("test-vol-badge").is_none());

                // Keyboard focus reveals it without changing the fixed control bounds.
                window.press("tab", cx);
                let badge = window.find("test-vol-badge");
                assert!(badge.visible());
                assert_eq!(badge.label(), Some("Volume: 75%"));
                assert_eq!(window.find("test-vol").bounds(), rest);

                // Blurring (pointer interaction elsewhere) hides it again.
                window.click("outside-slider", cx);
                assert!(window.try_find("test-vol-badge").is_none());

                // Pressing on the thumb shows it while the pointer stays down.
                let thumb = window
                    .within("test-vol")
                    .find(("slider-thumb", 0_u32))
                    .bounds()
                    .center();
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: thumb,
                        modifiers: window.modifiers(),
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                let badge = window.find("test-vol-badge");
                assert!(badge.visible());
                assert!(badge.bounds().bottom() <= window.find("test-vol").bounds().center().y);

                // Release ends the drag and hides it.
                window.dispatch_event(
                    MouseUpEvent {
                        button: MouseButton::Left,
                        position: thumb,
                        modifiers: window.modifiers(),
                        click_count: 1,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                assert!(window.try_find("test-vol-badge").is_none());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn track_slider_keeps_fixed_24px_bounds_across_rest_hover_and_focus(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let (window, view) = crate::test_support::open_test_window(
                cx,
                Some(size(px(300.), px(80.))),
                |_, cx| {
                    cx.new(|cx| SliderHarness {
                        slider: cx.new(|_| SliderState::new().default_value(50.)),
                        disabled: false,
                        theme: MonoTheme::resolve(
                            ColorThemeId::StudioStone,
                            ThemePreference::Dark,
                            true,
                        ),
                        always: false,
                    })
                },
            );
            cx.run_until_parked();
            let slider = cx.update(|cx| view.read(cx).slider.clone());
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let rest = window.find("test-seek");
                assert_eq!(rest.role(), Some(Role::Slider));
                assert_eq!(rest.label(), Some("Seek"));
                assert_eq!(rest.bounds().size, size(px(200.), px(24.)));
                assert_eq!(
                    window
                        .within("test-seek")
                        .find("slider-bar-container")
                        .bounds()
                        .size
                        .height,
                    px(24.)
                );
                assert_eq!(window.find("test-seek").focused(), Some(false));
                let thumb = window
                    .within("test-seek")
                    .find(("slider-thumb", 0_u32))
                    .bounds();
                assert_eq!(thumb.size, size(px(12.), px(12.)));
                assert_eq!(thumb.center().y, rest.bounds().center().y);
                window.hover("test-seek", cx);
                assert_eq!(window.find("test-seek").bounds(), rest.bounds());
                assert_eq!(
                    window
                        .within("test-seek")
                        .find(("slider-thumb", 0_u32))
                        .bounds()
                        .center()
                        .y,
                    thumb.center().y
                );
                window.press("tab", cx);
                assert_eq!(window.find("test-seek").focused(), Some(true));
                assert_eq!(window.find("test-seek").bounds(), rest.bounds());
                window.press("right", cx);
                assert_eq!(
                    slider.read(cx).value().end(),
                    if locale == Locale::Ar { 49. } else { 51. }
                );
            })
            .unwrap();
            view.update(cx, |view, cx| {
                view.disabled = true;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("test-seek").disabled(), Some(true));
                let before = slider.read(cx).value();
                window.press("right", cx);
                assert_eq!(slider.read(cx).value(), before);
            })
            .unwrap();
        }
    }
    #[gpui_kit::test]
    fn light_thumb_is_white_and_pointer_release_never_sticks_keyboard_focus(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
        assert_ne!(theme.slider_thumb, theme.fg);
        let thumb_rgb = gpui_kit::Rgba::from(theme.slider_thumb);
        assert_eq!((thumb_rgb.r, thumb_rgb.g, thumb_rgb.b), (1., 1., 1.));
        let window = cx.open_window(size(px(320.), px(100.)), |_, cx| SliderHarness {
            slider: cx.new(|_| SliderState::new().default_value(50.)),
            disabled: false,
            theme,
            always: false,
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("test-seek", cx);
            window.hover("outside-slider", cx);
            window.render_frame(cx);
            assert!(!window.last_input_was_keyboard());
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.focus)
            );
            let thumb = window
                .within("test-seek")
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();
            let outside = window.find("outside-slider").bounds().center();
            window.drag(thumb, outside, cx);
            window.render_frame(cx);
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.focus)
            );
        })
        .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.always = true;
                cx.notify();
            })
            .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.hover("outside-slider", cx);
            window.render_frame(cx);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background.as_solid() == Some(theme.slider_thumb))
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.slider_thumb_border)
            );
            assert_eq!(window.find("test-seek").bounds().size.height, px(24.));
        })
        .unwrap();
    }
}
