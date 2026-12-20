//! Minimal archival matte brand mark: obsidian rounded tile with a centered vermilion hub.

use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt, App, DefiniteLength, ElementId, IntoElement, RenderOnce, Window, div,
    px,
};
use rv_ui_kit::motion;
use rv_ui_kit::theme::MonoTheme;
use std::f32::consts::TAU;

const BRAND_RADIUS_RATIO: f32 = 0.25;
const BRAND_BORDER_RATIO: f32 = 1.5 / 64.0;
const BRAND_HUB_RATIO: f32 = 0.36;
const BRAND_GROOVE_RATIO: f32 = 0.72;

/// Minimal matte obsidian brand mark with a vermilion center hub (Sketch Page 01·01 & 05·12).
///
/// Schedules zero animation frames while idle or when `reduce_motion` is enabled.
#[derive(Debug, IntoElement)]
pub struct BrandMark {
    id: ElementId,
    size: DefiniteLength,
    theme: MonoTheme,
    tile: bool,
    spinning: bool,
}

impl BrandMark {
    pub fn new(size: impl Into<DefiniteLength>, theme: MonoTheme) -> Self {
        Self {
            id: "brand-mark".into(),
            size: size.into(),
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let size = self.size.to_pixels(px(0.).into(), window.rem_size());
        let tile_bg = theme.brand_tile_bg;
        // Always paint the archival vermilion hub on the obsidian tile so neutral-accent
        // palettes (e.g. Silver Gelatin Light where `theme.accent` is near-black) never
        // collapse the hub into the dark tile background.
        let hub_color = theme.brand_tile_hub;
        let hub_size = size * BRAND_HUB_RATIO;
        let groove_size = size * BRAND_GROOVE_RATIO;

        let hub = div().size(hub_size).rounded_full().bg(hub_color);
        let hub = if self.spinning && motion::should_animate(cx) {
            hub.with_animation(
                (self.id.clone(), "pulse"),
                Animation::new(motion::dur_reel_spin()).repeat(),
                |el, phase| {
                    let wave = (phase * TAU).sin() * 0.5 + 0.5;
                    el.opacity(0.72 + 0.28 * wave)
                },
            )
            .into_any_element()
        } else {
            hub.into_any_element()
        };

        let border_w = if theme.is_dark {
            (size * BRAND_BORDER_RATIO).max(px(1.))
        } else {
            size * BRAND_BORDER_RATIO
        };
        let border_col = if theme.is_dark {
            theme.border_strong
        } else {
            theme.brand_tile_border
        };

        div()
            .id(self.id)
            .test_support()
            .relative()
            .size(size)
            .flex_shrink_0()
            .rounded(size * BRAND_RADIUS_RATIO)
            .bg(tile_bg)
            .border(border_w)
            .border_color(border_col)
            .flex()
            .items_center()
            .justify_center()
            .when(self.spinning, |mark| {
                mark.child(
                    div()
                        .absolute()
                        .size(groove_size)
                        .rounded_full()
                        .border_1()
                        .border_color(theme.brand_tile_border),
                )
            })
            .child(hub)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, ThemePreference};

    struct BrandHarness {
        spinning: bool,
    }

    impl Render for BrandHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().child(
                BrandMark::new(
                    px(44.),
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true),
                )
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

    #[gpui_kit::test]
    fn brand_mark_paints_vermilion_hub_in_silver_gelatin_light(cx: &mut TestAppContext) {
        struct SilverHarness;
        impl Render for SilverHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(
                    BrandMark::new(
                        px(48.),
                        MonoTheme::resolve(
                            ColorThemeId::SilverGelatin,
                            ThemePreference::Light,
                            false,
                        ),
                    )
                    .id("silver-brand"),
                )
            }
        }
        let window = cx.open_window(size(px(100.), px(100.)), |_, _| SilverHarness);
        cx.run_until_parked();
        let theme = MonoTheme::resolve(ColorThemeId::SilverGelatin, ThemePreference::Light, false);
        window
            .update(cx, |_, window, _| {
                let has_hub = window.painted_quads().iter().any(|quad| {
                    quad.background
                        .as_solid()
                        .is_some_and(|bg| rv_ui_kit::theme::hsla_near(bg, theme.brand_tile_hub))
                });
                assert!(
                    has_hub,
                    "BrandMark must always paint its vermilion hub even when SilverGelatin Light accent is near-black"
                );
            })
            .unwrap();
    }
}
