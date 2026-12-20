//! Pure-GPUI loading skeleton primitives ([`MonoSkeleton`], [`MonoSkeletonShape`],
//! [`MonoSkeletonParagraph`], [`MonoSkeletonRow`]).
//!
//! Paints an archival bone surface with a clipped two-half `linear_gradient` shimmer sweep
//! over [`motion::dur_shimmer`] + [`motion::ease_shimmer`], or a static zero-frame bone when
//! `reduce_motion()` is active or `active == false`.

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, DefiniteLength, ElementId, IntoElement,
    ParentElement, Pixels, RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, div,
    linear_color_stop, linear_gradient, px, relative, rems,
};

use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, ShellTheme, metrics};

const DEFAULT_LINE_W: DefiniteLength = relative(1.0);
const DEFAULT_LINE_H: Pixels = px(14.0);
const DEFAULT_CIRCLE_SIDE: Pixels = px(32.0);
const DEFAULT_RECT_H: Pixels = px(72.0);
const DEFAULT_CARD_H: Pixels = px(112.0);
const SHIMMER_BAND_FRAC: f32 = 0.6;
const PARAGRAPH_LAST_LINE_FRAC: f32 = 0.6;

/// Shape preset for [`MonoSkeleton`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoSkeletonShape {
    #[default]
    Line,
    Circle,
    Rect,
    Card,
}

/// Pure-GPUI skeleton bone placeholder with clipped gradient shimmer sweep and `.wrap(...)`.
#[derive(IntoElement)]
pub struct MonoSkeleton {
    id: ElementId,
    shape: MonoSkeletonShape,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    radius: Option<Pixels>,
    active: bool,
    theme: Option<MonoTheme>,
    accessibility_label: Option<SharedString>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoSkeleton, id, shape, active);

impl MonoSkeleton {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            shape: MonoSkeletonShape::Line,
            width: None,
            height: None,
            radius: None,
            active: true,
            theme: None,
            accessibility_label: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn line(id: impl Into<ElementId>) -> Self {
        Self::new(id).shape(MonoSkeletonShape::Line)
    }

    pub fn circle(id: impl Into<ElementId>, side: Pixels) -> Self {
        Self::new(id)
            .shape(MonoSkeletonShape::Circle)
            .width(side)
            .height(side)
    }

    pub fn rect(id: impl Into<ElementId>) -> Self {
        Self::new(id).shape(MonoSkeletonShape::Rect)
    }

    pub fn card(id: impl Into<ElementId>) -> Self {
        Self::new(id).shape(MonoSkeletonShape::Card)
    }

    builder_setters! {
        shape: MonoSkeletonShape;
        opt_into width: DefiniteLength;
        opt_into height: DefiniteLength;
        opt radius: Pixels;
        active: bool;
        opt theme: MonoTheme;
        opt_into accessibility_label: SharedString;
    }

    /// Renders `self` while `loading == true`, otherwise renders `child`.
    pub fn wrap(self, loading: bool, child: impl IntoElement) -> AnyElement {
        if loading {
            self.into_any_element()
        } else {
            child.into_any_element()
        }
    }
}

impl_styled!(MonoSkeleton);

impl RenderOnce for MonoSkeleton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme.unwrap_or_else(|| ShellTheme::global(cx).theme);
        let bone = if theme.is_dark {
            theme.surface_button
        } else {
            theme.bg_subtle
        };
        let highlight = if theme.is_dark {
            theme.surface_button_hover.lerp(&theme.fg_3, 0.28)
        } else {
            theme.bg_subtle.lerp(&theme.bg_elev, 0.78)
        };

        let (def_w, def_h, def_radius) = match self.shape {
            MonoSkeletonShape::Line => (
                DEFAULT_LINE_W,
                DefiniteLength::from(DEFAULT_LINE_H),
                metrics::RADIUS_SM,
            ),
            MonoSkeletonShape::Circle => (
                DefiniteLength::from(DEFAULT_CIRCLE_SIDE),
                DefiniteLength::from(DEFAULT_CIRCLE_SIDE),
                metrics::RADIUS_FULL,
            ),
            MonoSkeletonShape::Rect => (
                DEFAULT_LINE_W,
                DefiniteLength::from(DEFAULT_RECT_H),
                metrics::RADIUS_MD,
            ),
            MonoSkeletonShape::Card => (
                DEFAULT_LINE_W,
                DefiniteLength::from(DEFAULT_CARD_H),
                metrics::RADIUS_CARD,
            ),
        };
        let radius = self.radius.unwrap_or(def_radius);
        let w = self.width.unwrap_or(def_w);
        let h = self.height.unwrap_or(def_h);

        let a11y_label = self
            .accessibility_label
            .unwrap_or_else(|| SharedString::from("Loading"));

        let anim_id = ElementId::Name(SharedString::from(format!("{:?}:shimmer", self.id)));
        let mut base = div()
            .id(self.id)
            .role(Role::Status)
            .aria_label(a11y_label)
            .a11y_synthetic_children(|b| b.parent_node().set_busy())
            .relative()
            .overflow_hidden()
            .w(w)
            .h(h)
            .rounded(radius)
            .bg(bone)
            .when(self.shape == MonoSkeletonShape::Card, |el| {
                el.border_1().border_color(theme.card_border)
            })
            .refine_style(&self.style)
            .test_support();

        if self.active && motion::should_animate(cx) {
            let rtl = LayoutDirection::global(cx).is_rtl();
            let ease = motion::ease_shimmer();
            let anim = Animation::new(motion::dur_shimmer()).repeat();
            let shimmer = div()
                .size_full()
                .with_animation(anim_id, anim, move |el, raw_phase| {
                    let eased = ease.sample(raw_phase).clamp(0.0, 1.0);
                    let span = 1.0 + SHIMMER_BAND_FRAC;
                    let left_frac = if rtl {
                        1.0 - span * eased
                    } else {
                        -SHIMMER_BAND_FRAC + span * eased
                    };
                    let band = div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(left_frac))
                        .w(relative(SHIMMER_BAND_FRAC))
                        .flex()
                        .flex_row()
                        .child(div().flex_1().h_full().bg(linear_gradient(
                            90.0,
                            linear_color_stop(highlight.opacity(0.0), 0.0),
                            linear_color_stop(highlight, 1.0),
                        )))
                        .child(div().flex_1().h_full().bg(linear_gradient(
                            90.0,
                            linear_color_stop(highlight, 0.0),
                            linear_color_stop(highlight.opacity(0.0), 1.0),
                        )));
                    el.child(band)
                });
            base = base.child(shimmer);
        }
        base
    }
}

/// Stacked skeleton paragraph lines with a shorter trailing line.
#[derive(IntoElement)]
pub struct MonoSkeletonParagraph {
    id: ElementId,
    lines: usize,
    line_height: Pixels,
    active: bool,
    theme: Option<MonoTheme>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoSkeletonParagraph, id, lines, active);

impl MonoSkeletonParagraph {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            lines: 3,
            line_height: DEFAULT_LINE_H,
            active: true,
            theme: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        lines: usize;
        line_height: Pixels;
        active: bool;
        opt theme: MonoTheme;
    }
}

impl_styled!(MonoSkeletonParagraph);

impl RenderOnce for MonoSkeletonParagraph {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let count = self.lines.max(1);
        let id = self.id;
        let line_h = self.line_height;
        let active = self.active;
        let theme = self.theme;
        div()
            .id(id.clone())
            .w_full()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_8)
            .children((0..count).map(move |ix| {
                let width: DefiniteLength = if count > 1 && ix + 1 == count {
                    relative(PARAGRAPH_LAST_LINE_FRAC)
                } else {
                    relative(1.0)
                };
                let mut sk = MonoSkeleton::line((id.clone(), SharedString::from(format!("{ix}"))))
                    .width(width)
                    .height(line_h)
                    .active(active);
                if let Some(t) = theme {
                    sk = sk.theme(t);
                }
                sk
            }))
            .refine_style(&self.style)
            .test_support()
    }
}

/// Entity list placeholder row: leading circular/square avatar + two text lines + optional badge.
#[derive(IntoElement)]
pub struct MonoSkeletonRow {
    id: ElementId,
    avatar: bool,
    avatar_round: bool,
    trailing_badge: bool,
    active: bool,
    theme: Option<MonoTheme>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoSkeletonRow, id, avatar, trailing_badge, active);

impl MonoSkeletonRow {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            avatar: true,
            avatar_round: false,
            trailing_badge: true,
            active: true,
            theme: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        avatar: bool;
        avatar_round: bool;
        trailing_badge: bool;
        active: bool;
        opt theme: MonoTheme;
    }
}

impl_styled!(MonoSkeletonRow);

impl RenderOnce for MonoSkeletonRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let rem = window.rem_size();
        let avatar_px = rems(32.0 / rv_core::REM_BASE_PX).to_pixels(rem);
        let badge_w = rems(48.0 / rv_core::REM_BASE_PX).to_pixels(rem);
        let badge_h = metrics::CONTROL_H_XS.to_pixels(rem);
        let line_h_sm = rems(12.0 / rv_core::REM_BASE_PX).to_pixels(rem);
        let line_h_xs = rems(10.0 / rv_core::REM_BASE_PX).to_pixels(rem);

        let with_opt_theme = |sk: MonoSkeleton| match self.theme {
            Some(t) => sk.theme(t),
            None => sk,
        };

        div()
            .id(id.clone())
            .w_full()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_10)
            .when(self.avatar, |row| {
                let mut av = if self.avatar_round {
                    MonoSkeleton::circle((id.clone(), "avatar"), avatar_px)
                } else {
                    MonoSkeleton::rect((id.clone(), "avatar"))
                        .width(avatar_px)
                        .height(avatar_px)
                        .radius(metrics::RADIUS_MD)
                };
                av = with_opt_theme(av.active(self.active));
                row.child(av)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_6)
                    .child(with_opt_theme(
                        MonoSkeleton::line((id.clone(), "title"))
                            .width(relative(0.55))
                            .height(line_h_sm)
                            .active(self.active),
                    ))
                    .child(with_opt_theme(
                        MonoSkeleton::line((id.clone(), "sub"))
                            .width(relative(0.35))
                            .height(line_h_xs)
                            .active(self.active),
                    )),
            )
            .when(self.trailing_badge, |row| {
                row.child(with_opt_theme(
                    MonoSkeleton::rect((id.clone(), "badge"))
                        .width(badge_w)
                        .height(badge_h)
                        .radius(metrics::RADIUS_SM)
                        .active(self.active),
                ))
            })
            .refine_style(&self.style)
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::TestTextExt as _;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct SkelHarness {
        loading: bool,
        theme: MonoTheme,
    }

    impl Render for SkelHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    MonoSkeleton::line("sk-wrap").theme(self.theme).wrap(
                        self.loading,
                        div()
                            .id("loaded-text")
                            .test_support()
                            .child("Loaded!".test_text("Loaded!")),
                    ),
                )
                .child(
                    MonoSkeletonParagraph::new("sk-para")
                        .lines(3)
                        .theme(self.theme),
                )
                .child(MonoSkeletonRow::new("sk-row").theme(self.theme))
        }
    }

    #[gpui_kit::test]
    fn skeleton_shimmers_stops_under_reduce_motion_and_unwraps_when_loaded(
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
            Some(size(px(360.), px(280.))),
            |_, cx| {
                cx.new(|_| SkelHarness {
                    loading: true,
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("sk-wrap").visible());
            assert!(window.try_find("sk-para").is_some());
            assert!(window.try_find("sk-row").is_some());
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "reduce_motion must schedule zero shimmer frames"
            );
        })
        .unwrap();

        cx.update(|cx| cx.set_reduce_motion(false));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.simulate_next_frame(cx) > 0,
                "active shimmer schedules animation frames"
            );
        })
        .unwrap();

        entity.update(cx, |v, cx| {
            v.loading = false;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sk-wrap").is_none());
            assert!(texts(window).iter().any(|t| t.text() == "Loaded!"));
        })
        .unwrap();
    }
}
