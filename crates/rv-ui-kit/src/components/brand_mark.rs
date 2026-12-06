//! Two-tone NAB reel identity, optionally framed and animated.

use crate::assets::{BRAND_HUB_PATH, BRAND_REEL_PATH};
use crate::motion;
use crate::theme::MonoTheme;
use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt, App, ElementId, IntoElement, Pixels, RenderOnce, Transformation,
    Window, div, radians, svg,
};
use std::f32::consts::TAU;
use std::time::Duration;

/// A two-tone reel, with no scheduled animation frames while idle or reducing motion.
#[derive(Debug, IntoElement)]
pub struct BrandMark {
    id: ElementId,
    size: Pixels,
    theme: MonoTheme,
    tile: bool,
    spinning: bool,
}

impl BrandMark {
    pub fn new(size: Pixels, theme: MonoTheme) -> Self {
        Self {
            id: "brand-mark".into(),
            size,
            theme,
            tile: false,
            spinning: false,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn tile(mut self, tile: bool) -> Self {
        self.tile = tile;
        self
    }

    pub fn spinning(mut self, spinning: bool) -> Self {
        self.spinning = spinning;
        self
    }
}

impl RenderOnce for BrandMark {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let reel = svg()
            .path(BRAND_REEL_PATH)
            .size_full()
            .text_color(if self.tile { theme.viewer_fg } else { theme.fg });
        let reel = if self.spinning && motion::should_animate(cx) {
            reel.with_animation(
                (self.id.clone(), "rotation"),
                Animation::new(Duration::from_secs(9)).repeat(),
                |reel, phase| {
                    reel.with_transformation(Transformation::rotate(radians(phase * TAU)))
                },
            )
            .into_any_element()
        } else {
            reel.into_any_element()
        };
        div()
            .id(self.id)
            .test_support()
            .relative()
            .size(self.size)
            .flex_shrink_0()
            .when(self.tile, |mark| {
                mark.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(self.size * (15.25 / 64.))
                        .border(self.size * (1.5 / 64.))
                        .border_color(theme.brand_tile_border)
                        .bg(theme.brand_tile_bg),
                )
            })
            .child(reel)
            .child(
                svg()
                    .path(BRAND_HUB_PATH)
                    .absolute()
                    .inset_0()
                    .size_full()
                    .text_color(if self.tile {
                        theme.brand_tile_hub
                    } else {
                        theme.accent
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::ThemePreference;

    struct BrandHarness {
        spinning: bool,
    }

    impl Render for BrandHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(
                BrandMark::new(px(44.), MonoTheme::resolve(ThemePreference::Dark, true))
                    .id("test-brand")
                    .tile(true)
                    .spinning(self.spinning),
            )
        }
    }

    #[gpui_kit::test]
    fn brand_mark_renders_static_and_honors_reduce_motion(cx: &mut TestAppContext) {
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| BrandHarness {
            spinning: false,
        });
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                let mark = window.find("test-brand");
                assert_eq!(mark.bounds().size, size(px(44.), px(44.)));
                assert_eq!(window.simulate_next_frame(cx), 0, "idle must not wake");
            })
            .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.spinning = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                assert!(window.simulate_next_frame(cx) > 0, "playing animates");
                cx.set_reduce_motion(true);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                assert!(!motion::should_animate(cx));
                assert_eq!(
                    window.simulate_next_frame(cx),
                    0,
                    "reduced motion must not wake"
                );
                assert_eq!(
                    window.find("test-brand").bounds().size,
                    size(px(44.), px(44.))
                );
            })
            .unwrap();
    }
}
