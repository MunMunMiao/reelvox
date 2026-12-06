//! Neutral progress tracks with accessible determinate and reduced-motion loading states.

use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{
    LogicalStyledExt as _, Progress, ProgressIndicator, ProgressTrack, StyledExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, App, ElementId, Hsla, IntoElement, Pixels, RenderOnce,
    SharedString, StyleRefinement, Styled, Window, px, relative,
};
use std::time::Duration;

/// Progress track height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoProgressSize {
    Xs,
    #[default]
    Sm,
    Md,
}

impl MonoProgressSize {
    fn height(self) -> Pixels {
        match self {
            Self::Xs => metrics::SPACE_4,
            Self::Sm => metrics::SPACE_6,
            Self::Md => metrics::SPACE_8,
        }
    }
}

#[derive(Debug, IntoElement)]
pub struct MonoProgress {
    id: ElementId,
    theme: MonoTheme,
    value: f32,
    loading: bool,
    size: MonoProgressSize,
    color: Option<Hsla>,
    label: Option<SharedString>,
    style: StyleRefinement,
}

impl MonoProgress {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            value: 0.,
            loading: false,
            size: MonoProgressSize::default(),
            color: None,
            label: None,
            style: StyleRefinement::default(),
        }
    }
    pub fn value(mut self, value: f32) -> Self {
        self.value = if value.is_finite() {
            value.clamp(0., 100.)
        } else {
            0.
        };
        self
    }
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
    pub fn size(mut self, size: MonoProgressSize) -> Self {
        self.size = size;
        self
    }
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
}

impl Styled for MonoProgress {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl MonoProgress {
    fn into_progress(self, cx: &App) -> Progress {
        let indicator = ProgressIndicator::new()
            .absolute()
            .inset_s(px(0.), cx)
            .h_full()
            .w(relative(if self.loading {
                0.35
            } else {
                self.value / 100.
            }))
            .rounded_full()
            .bg(self.color.unwrap_or(self.theme.accent));
        let indicator = if self.loading && crate::motion::should_animate(cx) {
            let rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
            indicator
                .with_animation(
                    (self.id.clone(), "loading"),
                    Animation::new(Duration::from_millis(1400)).repeat(),
                    move |bar, phase| {
                        let offset = relative(phase * 1.35 - 0.35);
                        if rtl {
                            bar.right(offset)
                        } else {
                            bar.left(offset)
                        }
                    },
                )
                .into_any_element()
        } else {
            indicator.into_any_element()
        };
        Progress::new(self.id)
            .value(self.value)
            .indeterminate(self.loading)
            .w_full()
            .h(self.size.height())
            .when_some(self.label, |this, label| this.accessibility_label(label))
            .child(
                ProgressTrack::new()
                    .relative()
                    .size_full()
                    .rounded_full()
                    .when(self.loading, |this| this.overflow_hidden())
                    .bg(self.theme.border_strong)
                    .child(indicator),
            )
            .refine_style(&self.style)
    }
}

impl RenderOnce for MonoProgress {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.into_progress(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, accesskit, div, size};
    use rv_core::{Locale, ThemePreference};

    struct ProgressBars(MonoTheme);
    impl Render for ProgressBars {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .children(
                    [
                        MonoProgressSize::Xs,
                        MonoProgressSize::Sm,
                        MonoProgressSize::Md,
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, size)| {
                        MonoProgress::new(("progress", ix), self.0)
                            .size(size)
                            .value(25.)
                            .accessibility_label("Encoding")
                            .w(px(200.))
                    }),
                )
                .child(
                    MonoProgress::new("loading", self.0)
                        .loading(true)
                        .accessibility_label("Loading")
                        .w(px(200.)),
                )
        }
    }

    #[gpui_kit::test]
    fn progress_exposes_value_sizes_and_logical_start_in_both_directions(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(ThemePreference::Light, locale, false, cx);
                cx.set_reduce_motion(true);
            });
            let theme = MonoTheme::resolve(ThemePreference::Light, false);
            let window = cx.open_window(size(px(300.), px(160.)), |_, _| ProgressBars(theme));
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                for (ix, height) in [4., 6., 8.].into_iter().enumerate() {
                    let bar = window.find(("progress", ix));
                    assert_eq!(bar.role(), Some(Role::ProgressIndicator));
                    assert_eq!(bar.label(), Some("Encoding"));
                    assert_eq!(bar.bounds().size.height, px(height));
                    let bounds = bar.bounds().scale(window.scale_factor());
                    let quads = window.painted_quads();
                    let fill = quads
                        .iter()
                        .find(|quad| {
                            quad.background.as_solid() == Some(theme.accent)
                                && quad.bounds.origin.y == bounds.origin.y
                        })
                        .expect("accent indicator");
                    assert_eq!(fill.bounds.size.width, bounds.size.width * 0.25);
                    if locale == Locale::Ar {
                        assert_eq!(fill.bounds.right(), bounds.right());
                    } else {
                        assert_eq!(fill.bounds.origin.x, bounds.origin.x);
                    }
                }
                for (value, loading, expected) in [
                    (130., false, Some(100.)),
                    (f32::NAN, false, Some(0.)),
                    (25., true, None),
                ] {
                    let mut node = accesskit::Node::new(Role::ProgressIndicator);
                    let progress = MonoProgress::new("semantic-progress", theme)
                        .value(value)
                        .loading(loading)
                        .accessibility_label("Progress");
                    let element = progress.into_progress(cx).render(window, cx).into_element();
                    element.write_a11y_info(&mut node);
                    assert_eq!(node.numeric_value(), expected);
                    assert_eq!(node.label(), Some("Progress"));
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn loading_stops_scheduling_frames_when_motion_is_reduced(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
        });
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let window = cx.open_window(size(px(300.), px(160.)), |_, _| ProgressBars(theme));
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                assert!(window.simulate_next_frame(cx) > 0);
                cx.set_reduce_motion(true);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                assert_eq!(window.simulate_next_frame(cx), 0);
                assert_eq!(window.find("loading").role(), Some(Role::ProgressIndicator));
            })
            .unwrap();
    }
}
