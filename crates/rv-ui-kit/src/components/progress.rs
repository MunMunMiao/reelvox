//! [`MonoProgress`]: linear progress bar wrapper over `gpui_kit::component::progress::Progress`.
//!
//! Delegates determinate transitions, indeterminate loading motion, `reduce_motion`, RTL fill
//! direction, and accessibility value projection to upstream `gpui-component`, while preserving
//! the `MonoTheme` default accent fill and NaN/infinity input sanitization.

use crate::theme::MonoTheme;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{Sizable as _, Size};
use gpui_kit::{
    App, ElementId, Hsla, IntoElement, RenderOnce, SharedString, StyleRefinement, Styled, Window,
};

/// Progress track height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoProgressSize {
    Xs,
    #[default]
    Sm,
    Md,
}

/// Themed linear progress bar backed by `gpui_kit::component::progress::Progress`.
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

    fn into_upstream(self) -> Progress {
        let mut progress = Progress::new(self.id)
            .value(self.value)
            .loading(self.loading)
            .color(self.color.unwrap_or(self.theme.accent));
        progress = match self.size {
            MonoProgressSize::Xs => progress.xsmall(),
            MonoProgressSize::Sm => progress.small(),
            MonoProgressSize::Md => progress.with_size(Size::Medium),
        };
        if let Some(label) = self.label {
            progress = progress.accessibility_label(label);
        }
        progress.refine_style(&self.style)
    }
}

impl Styled for MonoProgress {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoProgress {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.into_upstream()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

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
                .child(
                    MonoProgress::new("clamped-high", self.0)
                        .value(130.)
                        .accessibility_label("High")
                        .w(px(200.)),
                )
                .child(
                    MonoProgress::new("clamped-nan", self.0)
                        .value(f32::NAN)
                        .accessibility_label("NaN")
                        .w(px(200.)),
                )
        }
    }

    #[gpui_kit::test]
    fn progress_exposes_value_sizes_and_logical_start_in_both_directions(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Light,
                    locale,
                    false,
                    UiFontSize::Default,
                    cx,
                );
                cx.set_reduce_motion(true);
            });
            let theme =
                MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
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
                assert_eq!(MonoProgress::new("h", theme).value(130.).value, 100.);
                assert_eq!(MonoProgress::new("n", theme).value(f32::NAN).value, 0.);
                assert_eq!(
                    window.find("clamped-high").role(),
                    Some(Role::ProgressIndicator)
                );
                assert_eq!(
                    window.find("clamped-nan").role(),
                    Some(Role::ProgressIndicator)
                );
                assert_eq!(window.find("loading").role(), Some(Role::ProgressIndicator));
                assert_eq!(window.find("loading").label(), Some("Loading"));
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn loading_stops_scheduling_frames_when_motion_is_reduced(cx: &mut TestAppContext) {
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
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
