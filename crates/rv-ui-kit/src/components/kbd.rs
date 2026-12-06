//! Compact shortcut hints with GPUI Component's native shortcut formatting.

use crate::theme::{MonoTheme, metrics, mono_font_family};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::{App, IntoElement, Keystroke, Pixels, RenderOnce, Styled, Window, px};

const KBD_H: Pixels = px(18.);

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
    use rv_core::{Locale, ThemePreference};

    struct KbdHarness;

    impl Render for KbdHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .items_start()
                .child(div().id("keycap-bounds").test_support().child(MonoKbd::new(
                    Keystroke::parse("cmd-k").unwrap(),
                    MonoTheme::resolve(ThemePreference::Dark, true),
                )))
        }
    }

    #[gpui_kit::test]
    fn mono_kbd_renders_compact_18px_keycap(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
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
}
