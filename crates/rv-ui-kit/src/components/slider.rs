//! A fixed hit area around GPUI Base's accessible, RTL-aware slider.

use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{LogicalStyledExt as _, Slider, SliderIndicator, SliderThumb, SliderTrack};
use gpui_kit::component::slider::SliderState;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Element, ElementId, Entity, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, MouseButton, ParentElement, Pixels, RenderOnce, Role, SharedString, Styled, Window,
    accesskit, div, px, relative,
};

const HOVER_TRACK_H: Pixels = px(6.);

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
    hover_track_height: Pixels,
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
            hover_track_height: HOVER_TRACK_H,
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
    pub fn hover_track_height(mut self, height: Pixels) -> Self {
        self.hover_track_height = height;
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
        let show_thumb =
            (!self.disabled && (*drag.read(cx) || self.always_show_thumb)) || keyboard_focused;
        let position = relative(self.slider.read(cx).percentage().end);
        let theme = self.theme;
        let group: SharedString = format!("track-slider-{}", self.id).into();
        let hover_height = self.hover_track_height;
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
                    ),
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
    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, div, size};
    use rv_core::{Locale, ThemePreference};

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

    #[gpui_kit::test]
    fn track_slider_keeps_fixed_24px_bounds_across_rest_hover_and_focus(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(ThemePreference::Dark, locale, true, cx);
            });
            let (window, view) = cx.update(|cx| {
                gpui_kit::open_window(
                    gpui_kit::WindowOptions {
                        window_bounds: Some(gpui_kit::WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(300.), px(80.)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    |_, cx| {
                        cx.new(|cx| SliderHarness {
                            slider: cx.new(|_| SliderState::new().default_value(50.)),
                            disabled: false,
                            theme: MonoTheme::resolve(ThemePreference::Dark, true),
                            always: false,
                        })
                    },
                )
                .unwrap()
            });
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
            apply_theme_to_gpui(ThemePreference::Light, Locale::EnUs, false, cx);
        });
        let theme = MonoTheme::resolve(ThemePreference::Light, false);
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
