//! [`CodeCard`]: fenced code surface with a language header and copy feedback.
//!
//! Built on [`SurfaceCard::code`] so the code fill, border, radius and clipped overflow come
//! from the material ladder, and the header/scrollbar layout is shared instead of re-styled
//! per transcript.

use super::clipboard::MonoClipboard;
use super::surface_card::SurfaceCard;
use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, ParentElement, RenderOnce, ScrollHandle, SharedString,
    StyleRefinement, Styled, Window, div, px,
};
use std::rc::Rc;

type CopiedHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A code block: `bg_chrome` header with a truncated language label and copy button over a
/// relative horizontal-scroll body.
#[derive(IntoElement)]
pub struct CodeCard {
    id: ElementId,
    language: SharedString,
    copy_value: SharedString,
    theme: MonoTheme,
    lang_id: Option<ElementId>,
    copy_id: Option<ElementId>,
    copy_label: Option<SharedString>,
    copied: bool,
    on_copied: Option<CopiedHandler>,
    scroll_id: Option<ElementId>,
    scroll_handle: Option<ScrollHandle>,
    body: Option<AnyElement>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(CodeCard, id, language, copied);

impl CodeCard {
    pub fn new(
        id: impl Into<ElementId>,
        language: impl Into<SharedString>,
        copy_value: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            language: language.into(),
            copy_value: copy_value.into(),
            theme,
            lang_id: None,
            copy_id: None,
            copy_label: None,
            copied: false,
            on_copied: None,
            scroll_id: None,
            scroll_handle: None,
            body: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        /// Element id for the language label (defaults to `<id>-lang`).
        opt_into lang_id: ElementId;
        /// Element id for the copy button (defaults to `<id>-copy`).
        opt_into copy_id: ElementId;
        /// Accessible name and tooltip for the copy button.
        opt_into copy_label: SharedString;
        /// Shows the copy label text while the caller's copied state is active.
        copied: bool;
        /// Fires immediately after the body is written to the clipboard.
        opt_rc on_copied: (&mut Window, &mut App);
        /// Element id for the horizontal scroll viewport (defaults to `<id>-scroll`).
        opt_into scroll_id: ElementId;
        /// Reuses a caller-owned scroll handle instead of an internally keyed one.
        opt scroll_handle: ScrollHandle;
        /// The code body (a `TextView::markdown` or any element).
        opt_el body;
    }
}

impl_styled!(CodeCard);

impl RenderOnce for CodeCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            language,
            copy_value,
            theme,
            lang_id,
            copy_id,
            copy_label,
            copied,
            on_copied,
            scroll_id,
            scroll_handle,
            body,
            style,
        } = self;

        let lang_id = lang_id.unwrap_or_else(|| (id.clone(), "lang").into());
        let copy_id = copy_id.unwrap_or_else(|| (id.clone(), "copy").into());
        let scroll_id = scroll_id.unwrap_or_else(|| (id.clone(), "scroll").into());
        let scroll = scroll_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((id.clone(), "code-scroll"), cx, |_, _| {
                    ScrollHandle::default()
                })
                .read(cx)
                .clone()
        });
        let label = copy_label.unwrap_or_else(|| SharedString::from("Copy"));

        let mut clipboard = MonoClipboard::new(copy_id, theme)
            .value(copy_value)
            .accessibility_label(label.clone())
            .tooltip(label.clone());
        if copied {
            clipboard = clipboard.label(label.clone());
        }
        if let Some(handler) = on_copied {
            clipboard = clipboard.on_copied(move |_, window, cx| handler(window, cx));
        }

        let header = div()
            .px(metrics::SPACE_14)
            .pt(metrics::SPACE_8)
            .pb(metrics::SPACE_4)
            .bg(theme.bg_chrome)
            .border_b(px(1.))
            .border_color(theme.divider_subtle)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .child(
                div()
                    .id(lang_id)
                    .test_support()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(theme.fg_3)
                    .aria_label(language.clone())
                    .test_text(language.clone())
                    .child(language.clone()),
            )
            .child(clipboard);

        let body = body.unwrap_or_else(|| div().into_any_element());
        let scrollbar_id: ElementId = (id.clone(), "scrollbar").into();
        let body_scroll = div()
            .relative()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id(scroll_id)
                    .test_support()
                    .track_scroll(&scroll)
                    .flex()
                    .w_full()
                    .min_w_0()
                    .text_left()
                    .overflow_x_scroll()
                    .pb(metrics::SPACE_6)
                    .child(body),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::horizontal(&scroll)
                        .id(scrollbar_id)
                        .mode(ScrollbarMode::Always)
                        .viewport_from_layout(),
                ),
            );

        SurfaceCard::code(theme)
            .id(id)
            .refine_style(&style)
            .child(header)
            .child(body_scroll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct CodeHarness {
        theme: MonoTheme,
        copied: Rc<Cell<usize>>,
    }

    impl Render for CodeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let copied = self.copied.clone();
            div().size_full().p_4().child(
                CodeCard::new("code", "rust", "fn main() {}", theme)
                    .lang_id("code-lang")
                    .copy_id("code-copy")
                    .scroll_id("code-scroll")
                    .copy_label("Copy")
                    .on_copied(move |_, _| copied.set(copied.get() + 1))
                    .body(div().id("code-body").test_support().child("fn main() {}")),
            )
        }
    }

    fn open(
        cx: &mut TestAppContext,
        locale: Locale,
    ) -> (gpui_kit::WindowHandle<CodeHarness>, Rc<Cell<usize>>) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
            cx.set_reduce_motion(true);
        });
        let copied = Rc::new(Cell::new(0));
        let window = cx.open_window(size(px(560.), px(360.)), |_, _| CodeHarness {
            theme,
            copied: copied.clone(),
        });
        cx.run_until_parked();
        (window, copied)
    }

    #[gpui_kit::test]
    fn header_language_and_copy_work(cx: &mut TestAppContext) {
        let (window, copied) = open(cx, Locale::EnUs);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("code-lang").label(), Some("rust"));
            assert!(texts(window).iter().any(|painted| painted.text() == "rust"));
            let language = window.find("code-lang").bounds();
            let copy = window.find("code-copy").bounds();
            assert!(language.origin.x < copy.origin.x, "LTR: copy at the end");
            assert!(window.find("code-body").visible());

            window.click("code-copy", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("fn main() {}")
        );
        assert_eq!(copied.get(), 1);
    }

    #[gpui_kit::test]
    fn header_mirrors_in_rtl(cx: &mut TestAppContext) {
        let (window, _copied) = open(cx, Locale::Ar);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let language = window.find("code-lang").bounds();
            let copy = window.find("code-copy").bounds();
            assert!(
                language.origin.x > copy.origin.x,
                "RTL: language label starts at the right, copy at the left"
            );
        })
        .unwrap();
    }
}
