//! Pure-GPUI platform shortcut pill ([`MonoKbd`]: `⌘⌥⇧` on macOS, `Ctrl+Alt+Shift` on Win/Linux).

use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::{
    App, ElementId, InteractiveElement as _, IntoElement, Keystroke, ParentElement as _, Rems,
    RenderOnce, SharedString, StyleRefinement, Styled, Window, div, px, rems,
};
use rv_core::{SupportedPlatform, current_platform};

use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

const KBD_H: Rems = rems(18.0 / rv_core::REM_BASE_PX);

#[derive(Debug, Clone)]
enum KbdSource {
    Stroke(Keystroke),
    Label(SharedString),
}

/// Compact `18px` (`1.125rem`) monospace keyboard shortcut pill.
#[derive(IntoElement)]
pub struct MonoKbd {
    id: Option<ElementId>,
    source: KbdSource,
    platform: Option<SupportedPlatform>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoKbd, source, platform);

impl MonoKbd {
    pub fn new(stroke: Keystroke, theme: MonoTheme) -> Self {
        Self {
            id: None,
            source: KbdSource::Stroke(stroke),
            platform: None,
            theme,
            style: StyleRefinement::default(),
        }
    }

    /// Creates a shortcut pill from an already-formatted shortcut string.
    pub fn from_label(label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: None,
            source: KbdSource::Label(label.into()),
            platform: None,
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        /// Overrides the target platform convention (defaults to [`current_platform`]).
        opt platform: SupportedPlatform;
    }

    /// Formats `stroke` for the active host platform.
    pub fn format(stroke: &Keystroke) -> String {
        Self::format_for_platform(stroke, current_platform())
    }

    /// Formats `stroke` according to `platform` conventions (`⌘⌥⇧` on macOS, `Ctrl+Alt+Shift` on Win/Linux).
    pub fn format_for_platform(stroke: &Keystroke, platform: SupportedPlatform) -> String {
        let m = &stroke.modifiers;
        match platform {
            SupportedPlatform::Darwin => {
                let mut out = String::new();
                if m.control {
                    out.push('⌃');
                }
                if m.alt {
                    out.push('⌥');
                }
                if m.shift {
                    out.push('⇧');
                }
                if m.platform {
                    out.push('⌘');
                }
                out.push_str(&format_key_token(&stroke.key, true));
                out
            }
            SupportedPlatform::Win32 | SupportedPlatform::Linux => {
                let mut parts: Vec<String> = Vec::new();
                if m.control || m.platform {
                    parts.push("Ctrl".to_owned());
                }
                if m.control && m.platform {
                    parts.push("Super".to_owned());
                }
                if m.alt {
                    parts.push("Alt".to_owned());
                }
                if m.shift {
                    parts.push("Shift".to_owned());
                }
                let key = format_key_token(&stroke.key, false);
                if !key.is_empty() {
                    parts.push(key);
                }
                parts.join("+")
            }
        }
    }
}

impl_styled!(MonoKbd);

fn format_key_token(raw: &str, mac: bool) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "enter" | "return" => if mac { "↵" } else { "Enter" }.to_owned(),
        "escape" | "esc" => if mac { "⎋" } else { "Esc" }.to_owned(),
        "tab" => if mac { "⇥" } else { "Tab" }.to_owned(),
        "backspace" => if mac { "⌫" } else { "Backspace" }.to_owned(),
        "delete" => if mac { "⌦" } else { "Del" }.to_owned(),
        "space" | " " => if mac { "␣" } else { "Space" }.to_owned(),
        "up" | "arrowup" => if mac { "↑" } else { "Up" }.to_owned(),
        "down" | "arrowdown" => if mac { "↓" } else { "Down" }.to_owned(),
        "left" | "arrowleft" => if mac { "←" } else { "Left" }.to_owned(),
        "right" | "arrowright" => if mac { "→" } else { "Right" }.to_owned(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

impl RenderOnce for MonoKbd {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let text: SharedString = match self.source {
            KbdSource::Stroke(stroke) => {
                let platform = self.platform.unwrap_or_else(current_platform);
                SharedString::from(Self::format_for_platform(&stroke, platform))
            }
            KbdSource::Label(label) => label,
        };
        let pill = div()
            .h(KBD_H)
            .flex_shrink_0()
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
            .refine_style(&self.style)
            .child(text.clone().test_text(text));

        if let Some(id) = self.id {
            pill.id(id).test_support().into_any_element()
        } else {
            pill.into_any_element()
        }
    }
}

/// Horizontal group of [`MonoKbd`] pills separated by optional `"+"` or `"then"` tokens for
/// key chords and multi-key sequences.
#[derive(IntoElement)]
pub struct MonoKbdGroup {
    id: Option<ElementId>,
    items: Vec<MonoKbd>,
    separator: Option<SharedString>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoKbdGroup, id, separator);

impl MonoKbdGroup {
    pub fn new(theme: MonoTheme) -> Self {
        Self {
            id: None,
            items: Vec::new(),
            separator: None,
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        opt_into separator: SharedString;
    }

    pub fn item(mut self, pill: MonoKbd) -> Self {
        self.items.push(pill);
        self
    }

    pub fn stroke(mut self, stroke: Keystroke) -> Self {
        self.items.push(MonoKbd::new(stroke, self.theme));
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.items.push(MonoKbd::from_label(label, self.theme));
        self
    }

    pub fn strokes(mut self, strokes: impl IntoIterator<Item = Keystroke>) -> Self {
        let theme = self.theme;
        self.items
            .extend(strokes.into_iter().map(|s| MonoKbd::new(s, theme)));
        self
    }
}

impl_styled!(MonoKbdGroup);

impl RenderOnce for MonoKbdGroup {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut row = div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .refine_style(&self.style);
        let count = self.items.len();
        for (ix, item) in self.items.into_iter().enumerate() {
            row = row.child(item);
            if ix + 1 < count
                && let Some(ref sep) = self.separator
            {
                row = row.child(
                    div()
                        .text_size(metrics::FONT_SIZE_2XS)
                        .text_color(self.theme.fg_3)
                        .child(sep.clone().test_text(sep.clone())),
                );
            }
        }
        match self.id {
            Some(id) => row.id(id).test_support().into_any_element(),
            None => row.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    #[test]
    fn formats_macos_glyphs_and_windows_linux_plus_joined_modifiers() {
        let stroke = Keystroke::parse("cmd-alt-shift-i").expect("parse keystroke");
        assert_eq!(
            MonoKbd::format_for_platform(&stroke, SupportedPlatform::Darwin),
            "⌥⇧⌘I"
        );
        assert_eq!(
            MonoKbd::format_for_platform(&stroke, SupportedPlatform::Win32),
            "Ctrl+Alt+Shift+I"
        );
        assert_eq!(
            MonoKbd::format_for_platform(&stroke, SupportedPlatform::Linux),
            "Ctrl+Alt+Shift+I"
        );
    }

    struct KbdHarness;

    impl Render for KbdHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .items_start()
                .child(div().id("keycap-bounds").test_support().child(MonoKbd::new(
                    Keystroke::parse("cmd-k").expect("parse cmd-k"),
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true),
                )))
                .child(
                    MonoKbdGroup::new(MonoTheme::resolve(
                        ColorThemeId::ArchivalStone,
                        ThemePreference::Dark,
                        true,
                    ))
                    .id("chord-group")
                    .separator("+")
                    .label("G")
                    .label("K"),
                )
        }
    }

    #[gpui_kit::test]
    fn mono_kbd_renders_compact_18px_keycap_and_scales_with_ui_font_size(cx: &mut TestAppContext) {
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
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(160.), px(80.))),
            |_, cx| cx.new(|_| KbdHarness),
        );
        let stroke = Keystroke::parse("cmd-k").expect("parse cmd-k");
        let expected_label = MonoKbd::format(&stroke);

        let mut heights = Vec::new();
        for step in [
            UiFontSize::Compact,
            UiFontSize::Default,
            UiFontSize::ExtraLarge,
        ] {
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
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
                    assert!(
                        texts(window)
                            .iter()
                            .any(|text| text.visible() && text.text() == expected_label)
                    );
                    let height = window.find("keycap-bounds").bounds().size.height;
                    let expected = KBD_H.to_pixels(rem);
                    assert!(
                        (height - expected).abs() < px(1.),
                        "{step:?} MonoKbd {height:?} != {expected:?}"
                    );
                    height
                })
                .expect("measure kbd height");
            heights.push(height);
        }
        assert!(heights[0] < heights[1] && heights[1] < heights[2]);
    }

    #[gpui_kit::test]
    fn kbd_group_renders_pills_and_separator(cx: &mut TestAppContext) {
        cx.update(rv_ui_kit::theme::init);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(220.), px(80.))),
            |_, cx| cx.new(|_| KbdHarness),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("chord-group").visible());
            assert!(texts(window).iter().any(|t| t.text() == "G"));
            assert!(texts(window).iter().any(|t| t.text() == "+"));
            assert!(texts(window).iter().any(|t| t.text() == "K"));
        })
        .unwrap();
    }
}
