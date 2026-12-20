//! [`MonoProgress`]: pure `GPUI + gpui_kit::base::Progress` linear progress bar.
//!
//! Zero `gpui-component` dependency: supports `4 / 6 / 8px` rem-scaled track heights,
//! [`MonoProgressOrigin::{Start, End, Center}`] fills (RTL-aware), optional buffered secondary
//! track, opt-in smooth `transition_snap()` value interpolation, indeterminate loading sweep
//! respecting [`rv_ui_kit::motion::should_animate`], and NaN/infinity input sanitization.

use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt as _, Progress, ProgressIndicator, ProgressTrack,
    StyledExt as _, TestSupportExt as _, transition,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, App, ElementId, Hsla, IntoElement, Rems, RenderOnce,
    SharedString, StyleRefinement, Styled, Window, div, px, relative, rems,
};

use rv_ui_kit::motion;
use rv_ui_kit::theme::MonoTheme;

const CENTER_NOTCH_W_PX: gpui_kit::Pixels = px(1.);

/// Progress track height (`4 / 6 / 8px` at `16px` rem).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoProgressSize {
    /// `4px` (`0.25rem`).
    Xs,
    /// `6px` (`0.375rem`, default).
    #[default]
    Sm,
    /// `8px` (`0.5rem`).
    Md,
}

impl MonoProgressSize {
    const fn track_height(self) -> Rems {
        match self {
            Self::Xs => rems(4.0 / rv_core::REM_BASE_PX),
            Self::Sm => rems(6.0 / rv_core::REM_BASE_PX),
            Self::Md => rems(8.0 / rv_core::REM_BASE_PX),
        }
    }
}

/// Anchor edge / origin from which determinate progress fills grow (RTL-aware).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoProgressOrigin {
    /// Grows from the logical start edge (`left` in LTR, `right` in RTL; default).
    #[default]
    Start,
    /// Grows inward from the logical end edge (`right` in LTR, `left` in RTL) — ideal for DSP GR meters.
    End,
    /// Grows bidirectionally outward from `50%` center (`0..=50` toward start, `50..=100` toward end).
    Center,
}

fn sanitize_pct(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Pure-GPUI linear progress bar backed by [`gpui_kit::base::Progress`].
#[derive(Debug, IntoElement)]
pub struct MonoProgress {
    id: ElementId,
    theme: MonoTheme,
    value: f32,
    buffered_value: Option<f32>,
    origin: MonoProgressOrigin,
    smooth: bool,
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
            value: 0.0,
            buffered_value: None,
            origin: MonoProgressOrigin::Start,
            smooth: false,
            loading: false,
            size: MonoProgressSize::default(),
            color: None,
            label: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn value(mut self, value: f32) -> Self {
        self.value = sanitize_pct(value);
        self
    }

    /// Sets an optional secondary buffered track value (`0..=100`), sanitized for NaN/inf.
    pub fn buffered_value(mut self, value: f32) -> Self {
        self.buffered_value = Some(sanitize_pct(value));
        self
    }

    builder_setters! {
        origin: MonoProgressOrigin;
        smooth: bool;
        loading: bool;
        size: MonoProgressSize;
        opt color: Hsla;
        opt_into_as accessibility_label -> label: SharedString;
    }
}

impl_styled!(MonoProgress);

impl RenderOnce for MonoProgress {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let fill = self.color.unwrap_or(self.theme.accent);
        let track_h = self.size.track_height();
        let anim_id = ElementId::Name(SharedString::from(format!("{:?}:sweep", self.id)));

        let display_value = if self.smooth && !self.loading {
            transition(
                (self.id.clone(), "smooth-val"),
                self.value,
                motion::transition_snap(),
                window,
                cx,
            )
            .clamp(0.0, 100.0)
        } else {
            self.value
        };

        let buffered_el = (!self.loading)
            .then_some(self.buffered_value)
            .flatten()
            .map(|buf| {
                let buf_ratio = (buf / 100.0).clamp(0.0, 1.0);
                let mut layer = div()
                    .id("progress-buffered")
                    .test_support()
                    .absolute()
                    .top_0()
                    .h(track_h)
                    .w(relative(buf_ratio))
                    .rounded_full()
                    .bg(fill.opacity(0.28));
                layer = match self.origin {
                    MonoProgressOrigin::End => layer.inset_e(px(0.), cx),
                    MonoProgressOrigin::Start | MonoProgressOrigin::Center => {
                        layer.inset_s(px(0.), cx)
                    }
                };
                layer
            });

        let center_notch =
            (!self.loading && self.origin == MonoProgressOrigin::Center).then(|| {
                div()
                    .absolute()
                    .top_0()
                    .inset_s(relative(0.5), cx)
                    .ms(-CENTER_NOTCH_W_PX * 0.5, cx)
                    .w(CENTER_NOTCH_W_PX)
                    .h(track_h)
                    .bg(self.theme.border_strong)
            });

        let indicator_probe = || div().id("progress-indicator").test_support().size_full();
        let indicator = if self.loading {
            let base = ProgressIndicator::new()
                .absolute()
                .top_0()
                .h(track_h)
                .w(relative(0.4))
                .rounded_full()
                .bg(fill)
                .child(indicator_probe());
            if motion::should_animate(cx) {
                let rtl = LayoutDirection::global(cx).is_rtl();
                base.with_animation(
                    anim_id,
                    Animation::new(motion::dur_indeterminate()).repeat(),
                    move |ind, delta| {
                        let start = (delta * 1.4) - 0.4;
                        if rtl {
                            ind.right(relative(start))
                        } else {
                            ind.left(relative(start))
                        }
                    },
                )
                .into_any_element()
            } else {
                base.inset_s(px(0.), cx).into_any_element()
            }
        } else {
            let ratio = (display_value / 100.0).clamp(0.0, 1.0);
            match self.origin {
                MonoProgressOrigin::Start => ProgressIndicator::new()
                    .flex_shrink_0()
                    .h(track_h)
                    .w(relative(ratio))
                    .rounded_full()
                    .bg(fill)
                    .child(indicator_probe())
                    .into_any_element(),
                MonoProgressOrigin::End => ProgressIndicator::new()
                    .absolute()
                    .top_0()
                    .inset_e(px(0.), cx)
                    .h(track_h)
                    .w(relative(ratio))
                    .rounded_full()
                    .bg(fill)
                    .child(indicator_probe())
                    .into_any_element(),
                MonoProgressOrigin::Center => {
                    let start = ratio.min(0.5);
                    let span = (ratio - 0.5).abs();
                    ProgressIndicator::new()
                        .absolute()
                        .top_0()
                        .inset_s(relative(start), cx)
                        .h(track_h)
                        .w(relative(span))
                        .rounded_full()
                        .bg(fill)
                        .child(indicator_probe())
                        .into_any_element()
                }
            }
        };

        let track = ProgressTrack::new()
            .relative()
            .flex_row_dir(cx)
            .w_full()
            .h(track_h)
            .rounded_full()
            .overflow_hidden()
            .bg(self.theme.bg_subtle)
            .when_some(buffered_el, |t, el| t.child(el))
            .when_some(center_notch, |t, notch| t.child(notch))
            .child(indicator);

        let mut progress = Progress::new(self.id)
            .value(self.value)
            .indeterminate(self.loading)
            .flex()
            .w_full()
            .h(track_h)
            .rounded_full()
            .child(track);

        if let Some(label) = self.label {
            progress = progress.accessibility_label(label);
        }

        progress.refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, div, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::time::Duration;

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
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Light,
                    locale,
                    false,
                    UiFontSize::Default,
                    cx,
                );
                cx.set_reduce_motion(true);
            });
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(300.), px(160.))),
                |_, cx| cx.new(|_| ProgressBars(theme)),
            );
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                for (ix, height) in [4., 6., 8.].into_iter().enumerate() {
                    let bar = window.find(("progress", ix));
                    assert_eq!(bar.role(), Some(Role::ProgressIndicator));
                    assert_eq!(bar.label(), Some("Encoding"));
                    assert_eq!(bar.bounds().size.height, px(height));
                    let bounds = bar.bounds();
                    let fill = window.within(("progress", ix)).find("progress-indicator");
                    assert!(fill.visible());
                    assert_eq!(fill.bounds().size.width, bounds.size.width * 0.25);
                    if locale == Locale::Ar {
                        assert_eq!(fill.bounds().right(), bounds.right());
                    } else {
                        assert_eq!(fill.bounds().origin.x, bounds.origin.x);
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
            .expect("verify MonoProgress");
        }
    }

    #[gpui_kit::test]
    fn loading_stops_scheduling_frames_when_motion_is_reduced(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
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
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(300.), px(160.))),
            |_, cx| cx.new(|_| ProgressBars(theme)),
        );
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
            cx.set_reduce_motion(true);
        })
        .expect("check active indeterminate animation");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
            assert_eq!(window.find("loading").role(), Some(Role::ProgressIndicator));
        })
        .expect("check reduced motion stops frames");
    }

    struct OriginAndSmoothHarness {
        theme: MonoTheme,
        smooth_val: f32,
    }

    impl Render for OriginAndSmoothHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    MonoProgress::new("gr-end", self.theme)
                        .origin(MonoProgressOrigin::End)
                        .value(30.0)
                        .buffered_value(60.0)
                        .w(px(200.)),
                )
                .child(
                    MonoProgress::new("bal-center-pos", self.theme)
                        .origin(MonoProgressOrigin::Center)
                        .value(75.0)
                        .w(px(200.)),
                )
                .child(
                    MonoProgress::new("bal-center-neg", self.theme)
                        .origin(MonoProgressOrigin::Center)
                        .value(25.0)
                        .w(px(200.)),
                )
                .child(
                    MonoProgress::new("smooth-bar", self.theme)
                        .smooth(true)
                        .value(self.smooth_val)
                        .w(px(200.)),
                )
        }
    }

    #[gpui_kit::test]
    fn progress_end_center_origins_rtl_and_smooth_interpolation(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                cx.set_reduce_motion(false);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Dark,
                    locale,
                    true,
                    UiFontSize::Default,
                    cx,
                );
            });
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
            let (window, entity) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(300.), px(160.))),
                |_, cx| {
                    cx.new(|_| OriginAndSmoothHarness {
                        theme,
                        smooth_val: 0.0,
                    })
                },
            );

            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);

                // End origin: anchored to physical right in LTR and physical left in RTL.
                let end_bounds = window.find("gr-end").bounds();
                let end_fill = window.within("gr-end").find("progress-indicator");
                let end_buf = window.within("gr-end").find("progress-buffered");
                assert!(end_fill.visible() && end_buf.visible());
                assert!(
                    (end_fill.bounds().size.width - end_bounds.size.width * 0.30).abs() < px(1.0)
                );
                assert!(
                    (end_buf.bounds().size.width - end_bounds.size.width * 0.60).abs() < px(1.0)
                );
                if locale == Locale::Ar {
                    assert!((end_fill.bounds().left() - end_bounds.left()).abs() < px(1.0));
                    assert!((end_buf.bounds().left() - end_bounds.left()).abs() < px(1.0));
                } else {
                    assert!((end_fill.bounds().right() - end_bounds.right()).abs() < px(1.0));
                    assert!((end_buf.bounds().right() - end_bounds.right()).abs() < px(1.0));
                }

                // Center origin (+75% and 25%): 25% wide anchored to center.
                let pos_bounds = window.find("bal-center-pos").bounds();
                let pos_fill = window.within("bal-center-pos").find("progress-indicator");
                assert!(pos_fill.visible());
                assert!(
                    (pos_fill.bounds().size.width - pos_bounds.size.width * 0.25).abs() < px(1.0)
                );
                if locale == Locale::Ar {
                    assert!((pos_fill.bounds().right() - pos_bounds.center().x).abs() < px(1.0));
                } else {
                    assert!((pos_fill.bounds().left() - pos_bounds.center().x).abs() < px(1.0));
                }

                let neg_bounds = window.find("bal-center-neg").bounds();
                let neg_fill = window.within("bal-center-neg").find("progress-indicator");
                assert!(neg_fill.visible());
                assert!(
                    (neg_fill.bounds().size.width - neg_bounds.size.width * 0.25).abs() < px(1.0)
                );
                if locale == Locale::Ar {
                    assert!((neg_fill.bounds().left() - neg_bounds.center().x).abs() < px(1.0));
                } else {
                    assert!((neg_fill.bounds().right() - neg_bounds.center().x).abs() < px(1.0));
                }
            })
            .unwrap();

            // Smooth interpolation transitions over 120ms (`transition_snap`).
            cx.update(|cx| {
                entity.update(cx, |h, cx| {
                    h.smooth_val = 80.0;
                    cx.notify();
                });
            });
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.executor().advance_clock(Duration::from_millis(60));
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let sb = window.find("smooth-bar").bounds();
                let fill = window.within("smooth-bar").find("progress-indicator");
                assert!(
                    fill.bounds().size.width > px(0.)
                        && fill.bounds().size.width < sb.size.width * 0.80,
                    "expected mid-flight smooth fill width, got {:?}",
                    fill.bounds().size.width
                );
            })
            .unwrap();
        }
    }
}
