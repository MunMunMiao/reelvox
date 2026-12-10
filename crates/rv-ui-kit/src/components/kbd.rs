//! Compact shortcut hints with GPUI Component's native shortcut formatting.

use crate::theme::{MonoTheme, metrics, mono_font_family};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::{App, IntoElement, Keystroke, Rems, RenderOnce, Styled, Window, px, rems};

const KBD_H: Rems = rems(18. / rv_core::REM_BASE_PX);

#[derive(IntoElement, Debug)]
pub struct MonoKbd {
    stroke: Keystroke,
    theme: MonoTheme,
}

impl MonoKbd {
    pub fn new(stroke: Keystroke, theme: MonoTheme) -> Self {
        Self { stroke, theme }
    }
}

impl RenderOnce for MonoKbd {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        Kbd::new(self.stroke)
            .h(KBD_H)
            .flex()
            .items_center()
            .justify_center()
            .py(px(0.))
            .px(metrics::SPACE_4)
            .rounded(metrics::RADIUS_XS)
            .bg(self.theme.surface_button)
            .border_1()
            .border_color(self.theme.border_strong)
            .font_family(mono_font_family(cx))
            .text_size(metrics::FONT_SIZE_2XS)
            .text_color(self.theme.fg_3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, ParentElement, Render, TestAppContext, div, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};

    struct KbdHarness;

    impl Render for KbdHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .items_start()
                .child(div().id("keycap-bounds").test_support().child(MonoKbd::new(
                    Keystroke::parse("cmd-k").unwrap(),
                    MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true),
                )))
        }
    }

    #[gpui_kit::test]
    fn mono_kbd_renders_compact_18px_keycap(cx: &mut TestAppContext) {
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
        let window = cx.open_window(size(px(160.), px(60.)), |_, _| KbdHarness);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let stroke = Keystroke::parse("cmd-k").unwrap();
            assert_eq!(window.find("keycap-bounds").bounds().size.height, px(18.));
            assert!(
                texts(window)
                    .iter()
                    .any(|text| text.visible() && text.text() == Kbd::format(&stroke))
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn mono_kbd_height_scales_with_ui_font_size(cx: &mut TestAppContext) {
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
            crate::test_support::open_test_window(cx, Some(size(px(160.), px(80.))), |_, cx| {
                cx.new(|_| KbdHarness)
            });
        let mut heights = Vec::new();
        for step in [
            UiFontSize::Compact,
            UiFontSize::Default,
            UiFontSize::ExtraLarge,
        ] {
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Dark,
                    Locale::EnUs,
                    true,
                    step,
                    cx,
                );
            });
            let height = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let rem = px(step.rem_size_px());
                    assert_eq!(window.rem_size(), rem, "{step:?} root rem");
                    let height = window.find("keycap-bounds").bounds().size.height;
                    let expected = KBD_H.to_pixels(rem);
                    // Layout snaps rem lengths onto the device-pixel grid.
                    assert!(
                        (height - expected).abs() < px(1.),
                        "{step:?} MonoKbd {height:?} != {expected:?}"
                    );
                    if step == UiFontSize::Default {
                        assert_eq!(height, px(18.), "default rem stays the 18px keycap");
                    }
                    height
                })
                .expect("measure kbd height");
            heights.push(height);
        }
        assert!(
            heights[0] < heights[1] && heights[1] < heights[2],
            "keycap must grow Compact < Default < ExtraLarge, got {heights:?}"
        );
    }
}
