//! Pure-GPUI loading indicators ([`MonoSpinner`] and [`ShimmerText`]) without `gpui-component`.
//!
//! Both respect [`rv_ui_kit::motion::should_animate`]: under reduced motion (`cx.reduce_motion()`),
//! zero animation frames are scheduled.

use std::f32::consts::{PI, TAU};
use std::ops::Range;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{LayoutDirection, StyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, App, ElementId, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Radians, Rems, RenderOnce, Role,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, StyledText, Window,
    div, radians, rems,
};

use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{ShellTheme, metrics};

/// Canonical `1:1` rem-scaled spinner sizes (`14 / 18 / 24px` at `16px` rem).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoSpinnerSize {
    /// `14×14px` (`ICON_SIZE_SM`).
    Sm,
    /// `18×18px` (`1.125rem`).
    #[default]
    Md,
    /// `24×24px` (`ICON_SIZE_XL`).
    Lg,
}

impl MonoSpinnerSize {
    const fn to_rems(self) -> Rems {
        match self {
            Self::Sm => metrics::ICON_SIZE_SM,
            Self::Md => rems(18.0 / rv_core::REM_BASE_PX),
            Self::Lg => metrics::ICON_SIZE_XL,
        }
    }
}

/// Pure-GPUI rotating vector spinner (`IconName::LoaderCircle`).
#[derive(Clone, IntoElement)]
pub struct MonoSpinner {
    id: ElementId,
    size: MonoSpinnerSize,
    custom_size: Option<Rems>,
    color: Option<Hsla>,
    label: Option<SharedString>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoSpinner, id, size);

impl Default for MonoSpinner {
    fn default() -> Self {
        Self::new("mono-spinner")
    }
}

impl MonoSpinner {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            size: MonoSpinnerSize::Md,
            custom_size: None,
            color: None,
            label: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        size: MonoSpinnerSize;
        opt custom_size: Rems;
        opt color: Hsla;
        opt_into label: SharedString;
    }

    pub fn small(self) -> Self {
        self.size(MonoSpinnerSize::Sm)
    }

    pub fn medium(self) -> Self {
        self.size(MonoSpinnerSize::Md)
    }

    pub fn large(self) -> Self {
        self.size(MonoSpinnerSize::Lg)
    }
}

impl_styled!(MonoSpinner);

impl RenderOnce for MonoSpinner {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let side = self.custom_size.unwrap_or_else(|| self.size.to_rems());
        let color = self.color.unwrap_or_else(|| {
            let text_col = window.text_style().color;
            if text_col.a > 0.0 {
                text_col
            } else {
                ShellTheme::global(cx).fg_2
            }
        });
        let anim_id = ElementId::Name(SharedString::from(format!("{:?}:spin", self.id)));
        let host = div()
            .id(self.id)
            .test_support()
            .role(Role::ProgressIndicator)
            .when_some(self.label, |el, label| el.aria_label(label))
            .size(side)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .refine_style(&self.style);

        if motion::should_animate(cx) {
            host.child(
                Icon::new(IconName::LoaderCircle)
                    .with_size(side)
                    .text_color(color)
                    .with_animation(
                        anim_id,
                        Animation::new(motion::dur_spinner()).repeat(),
                        move |icon, delta| {
                            let angle: Radians = radians(delta * TAU);
                            icon.rotate(angle)
                        },
                    ),
            )
            .into_any_element()
        } else {
            host.child(
                Icon::new(IconName::LoaderCircle)
                    .with_size(side)
                    .text_color(color),
            )
            .into_any_element()
        }
    }
}

/// Spread width preset for [`ShimmerText`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShimmerSpread {
    Narrow,
    #[default]
    Normal,
    Wide,
}

impl ShimmerSpread {
    const fn band_params(self) -> (f32, f32) {
        match self {
            Self::Narrow => (0.14, 1.5),
            Self::Normal => (0.24, 2.5),
            Self::Wide => (0.38, 4.0),
        }
    }
}

/// Color preset for [`ShimmerText`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShimmerStyle {
    pub base_color: Option<Hsla>,
    pub highlight_color: Option<Hsla>,
    pub spread: ShimmerSpread,
}

impl Default for ShimmerStyle {
    fn default() -> Self {
        Self {
            base_color: None,
            highlight_color: None,
            spread: ShimmerSpread::Normal,
        }
    }
}

impl ShimmerStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn base_color(mut self, color: Hsla) -> Self {
        self.base_color = Some(color);
        self
    }

    pub fn highlight_color(mut self, color: Hsla) -> Self {
        self.highlight_color = Some(color);
        self
    }

    pub fn spread(mut self, spread: ShimmerSpread) -> Self {
        self.spread = spread;
        self
    }
}

/// Computes sorted, non-overlapping UTF-8 char-boundary highlight runs for a directional
/// traveling shimmer band at normalized `phase` in `0.0..=1.0`.
pub(crate) fn shimmer_highlight_ranges(
    text: &str,
    phase: f32,
    spread: ShimmerSpread,
    base: Hsla,
    peak: Hsla,
    rtl: bool,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let char_spans: Vec<Range<usize>> = text
        .char_indices()
        .map(|(start, ch)| start..(start + ch.len_utf8()))
        .collect();
    let count = char_spans.len();
    if count == 0 {
        return Vec::new();
    }

    let (frac, min_chars) = spread.band_params();
    let half_band = (count as f32 * frac).max(min_chars);
    let total_sweep = count as f32 + 2.0 * half_band;
    let t = phase.clamp(0.0, 1.0);
    let center = if rtl {
        (count as f32 + half_band) - t * total_sweep
    } else {
        -half_band + t * total_sweep
    };

    let mut runs = Vec::new();
    for (ix, span) in char_spans.into_iter().enumerate() {
        let dist = ((ix as f32 + 0.5) - center).abs();
        if dist < half_band {
            let weight = 0.5 * (1.0 + (PI * (dist / half_band)).cos());
            if weight > 0.01 {
                runs.push((
                    span,
                    HighlightStyle {
                        color: Some(base.lerp(&peak, weight)),
                        ..HighlightStyle::default()
                    },
                ));
            }
        }
    }
    runs
}

/// Pure-GPUI animated shimmer status label for streaming AI/tool states.
#[derive(Clone, IntoElement)]
pub struct ShimmerText {
    id: ElementId,
    text: SharedString,
    shimmer: ShimmerStyle,
    font_size: Option<Rems>,
    font_weight: Option<FontWeight>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(ShimmerText, id, text);

impl ShimmerText {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            shimmer: ShimmerStyle::default(),
            font_size: None,
            font_weight: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        shimmer: ShimmerStyle;
        opt font_size: Rems;
        opt font_weight: FontWeight;
    }
}

impl_styled!(ShimmerText);

impl RenderOnce for ShimmerText {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        let base = self.shimmer.base_color.unwrap_or(theme.fg_3);
        let peak = self.shimmer.highlight_color.unwrap_or(theme.fg);
        let anim_id = ElementId::Name(SharedString::from(format!("{:?}:shimmer", self.id)));
        let label = self.text.clone();
        let spread = self.shimmer.spread;
        let container = div()
            .id(self.id)
            .test_support()
            .role(Role::Status)
            .aria_label(label.clone())
            .when_some(self.font_size, |el, size| el.text_size(size))
            .when_some(self.font_weight, |el, weight| el.font_weight(weight))
            .refine_style(&self.style);

        if motion::should_animate(cx) {
            let rtl = LayoutDirection::global(cx).is_rtl();
            let anim = Animation::new(motion::dur_shimmer()).repeat();
            container
                .text_color(base)
                .with_animation(anim_id, anim, move |el, phase| {
                    let highlights =
                        shimmer_highlight_ranges(&label, phase, spread, base, peak, rtl);
                    el.child(
                        StyledText::new(label.clone())
                            .with_highlights(highlights)
                            .test_text(label.clone()),
                    )
                })
                .into_any_element()
        } else {
            container
                .text_color(base)
                .child(label.clone().test_text(label))
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, ThemePreference};

    struct SpinnerHarness;
    impl Render for SpinnerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .items_center()
                .gap_2()
                .child(MonoSpinner::new("sp-sm").small().label("Loading tracks"))
                .child(ShimmerText::new("sh-status", "Thinking…"))
        }
    }

    #[test]
    fn shimmer_highlight_ranges_respect_utf8_boundaries_spread_and_rtl() {
        let theme = rv_ui_kit::theme::MonoTheme::resolve(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            true,
        );
        let text = "正在思考 Café…";
        let early = shimmer_highlight_ranges(
            text,
            0.25,
            ShimmerSpread::Narrow,
            theme.fg_3,
            theme.fg,
            false,
        );
        let late =
            shimmer_highlight_ranges(text, 0.75, ShimmerSpread::Wide, theme.fg_3, theme.fg, false);
        assert!(!early.is_empty());
        assert!(!late.is_empty());
        assert!(late.len() >= early.len(), "Wide spread covers >= Narrow");
        for runs in [&early, &late] {
            let mut prev_end = 0;
            for (range, _) in runs {
                assert!(text.is_char_boundary(range.start));
                assert!(text.is_char_boundary(range.end));
                assert!(range.start < range.end);
                assert!(range.start >= prev_end);
                prev_end = range.end;
            }
        }
        assert!(
            late.first().unwrap().0.start > early.first().unwrap().0.start,
            "LTR highlight band travels forward across string"
        );

        let rtl_early = shimmer_highlight_ranges(
            text,
            0.25,
            ShimmerSpread::Normal,
            theme.fg_3,
            theme.fg,
            true,
        );
        let rtl_late = shimmer_highlight_ranges(
            text,
            0.75,
            ShimmerSpread::Normal,
            theme.fg_3,
            theme.fg,
            true,
        );
        assert!(
            rtl_late.first().unwrap().0.start < rtl_early.first().unwrap().0.start,
            "RTL highlight band travels right-to-left"
        );
    }

    #[gpui_kit::test]
    fn spinner_and_shimmer_render_cleanly_and_stop_under_reduce_motion(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(280.), px(80.))),
            |_, cx| cx.new(|_| SpinnerHarness),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let sp = window.find("sp-sm");
            assert_eq!(sp.role(), Some(Role::ProgressIndicator));
            assert_eq!(sp.label(), Some("Loading tracks"));
            assert_eq!(sp.bounds().size.width, px(14.));
            assert_eq!(sp.bounds().size.height, px(14.));
            assert!(texts(window).iter().any(|t| t.text() == "Thinking…"));
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "reduce_motion must schedule zero frames for MonoSpinner and ShimmerText"
            );
        })
        .expect("verify spinner and shimmer");
    }

    #[gpui_kit::test]
    fn shimmer_text_animates_traveling_band_when_motion_enabled(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(280.), px(80.))),
            |_, cx| cx.new(|_| SpinnerHarness),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("sh-status").visible());
            assert!(window.simulate_next_frame(cx) > 0);
        })
        .expect("verify active shimmer animation");
    }
}
