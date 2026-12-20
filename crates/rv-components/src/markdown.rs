//! Pure-GPUI rich Markdown text primitive ([`MarkdownText`]) wrapping
//! [`gpui_kit::base::text::TextView`] with archival matte [`MonoTheme`] typography.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, FocusHandle, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, KeyboardButton, ParentElement as _, Rems, RenderOnce,
    Role, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window,
    accesskit, div,
};

use rv_ui_kit::elevation::focus_ring_shadows;
use rv_ui_kit::theme::{MonoTheme, markdown_text_style, metrics};

pub use gpui_kit::base::text::{
    CodeBlock, MarkdownExtensions, TableData, TextView, TextViewMotion, TextViewState,
    TextViewStyle,
};

type CodeBlockHighlighter =
    Arc<dyn Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync>;
type CodeBlockActions = Arc<dyn Fn(&CodeBlock, &mut Window, &mut App) -> AnyElement + Send + Sync>;
type LinkClickHandler =
    Arc<dyn Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone)]
enum MarkdownSource {
    Raw {
        id: ElementId,
        markdown: SharedString,
    },
    State(Entity<TextViewState>),
}

/// Pure-GPUI Markdown viewer for AI chat transcripts, release notes, and documentation cards.
#[derive(Clone, IntoElement)]
pub struct MarkdownText {
    source: MarkdownSource,
    theme: MonoTheme,
    selectable: bool,
    font_size: Rems,
    line_height: Rems,
    custom_text_style: Option<TextViewStyle>,
    motion: Option<TextViewMotion>,
    max_lines: Option<usize>,
    markdown_extensions: Option<MarkdownExtensions>,
    code_block_highlighter: Option<CodeBlockHighlighter>,
    code_block_actions: Option<CodeBlockActions>,
    on_link_click: Option<LinkClickHandler>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MarkdownText, selectable, max_lines);

impl MarkdownText {
    /// Creates a Markdown view from raw Markdown text and a stable `ElementId`.
    pub fn new(
        id: impl Into<ElementId>,
        markdown: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            source: MarkdownSource::Raw {
                id: id.into(),
                markdown: markdown.into(),
            },
            theme,
            selectable: true,
            font_size: metrics::FONT_SIZE_READING,
            line_height: metrics::LINE_HEIGHT_READING,
            custom_text_style: None,
            motion: None,
            max_lines: None,
            markdown_extensions: None,
            code_block_highlighter: None,
            code_block_actions: None,
            on_link_click: None,
            style: StyleRefinement::default(),
        }
    }

    /// Creates a Markdown view backed by a retained [`Entity<TextViewState>`] (for streaming chat).
    pub fn from_state(state: &Entity<TextViewState>, theme: MonoTheme) -> Self {
        Self {
            source: MarkdownSource::State(state.clone()),
            theme,
            selectable: true,
            font_size: metrics::FONT_SIZE_READING,
            line_height: metrics::LINE_HEIGHT_READING,
            custom_text_style: None,
            motion: None,
            max_lines: None,
            markdown_extensions: None,
            code_block_highlighter: None,
            code_block_actions: None,
            on_link_click: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        selectable: bool;
        font_size: Rems;
        line_height: Rems;
        opt custom_text_style: TextViewStyle;
        /// Sets the streaming text reveal motion policy ([`TextViewMotion`]).
        opt motion: TextViewMotion;
        /// Caps rendered layout lines before truncating.
        opt max_lines: usize;
        /// Replaces the Markdown extension registry.
        opt markdown_extensions: MarkdownExtensions;
    }

    /// Adds syntax highlighting ranges for fenced code blocks.
    pub fn code_block_highlighter<F>(mut self, highlighter: F) -> Self
    where
        F: Fn(&CodeBlock) -> Vec<(Range<usize>, HighlightStyle)> + Send + Sync + 'static,
    {
        self.code_block_highlighter = Some(Arc::new(highlighter));
        self
    }

    /// Reuses an application-owned shared syntax highlighter `Arc` across frames.
    pub fn shared_code_block_highlighter(mut self, highlighter: CodeBlockHighlighter) -> Self {
        self.code_block_highlighter = Some(highlighter);
        self
    }

    /// Renders custom trailing/header actions inside fenced code blocks.
    pub fn code_block_actions<F, E>(mut self, f: F) -> Self
    where
        F: Fn(&CodeBlock, &mut Window, &mut App) -> E + Send + Sync + 'static,
        E: IntoElement,
    {
        self.code_block_actions = Some(Arc::new(move |block, window, cx| {
            f(block, window, cx).into_any_element()
        }));
        self
    }

    /// Handles pointer activations on rendered Markdown links.
    pub fn on_link_click<F>(mut self, handler: F) -> Self
    where
        F: Fn(&SharedString, &ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
    {
        self.on_link_click = Some(Arc::new(handler));
        self
    }
}

impl_styled!(MarkdownText);

impl RenderOnce for MarkdownText {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tv_style = self
            .custom_text_style
            .unwrap_or_else(|| markdown_text_style(&self.theme));
        let (wrapper_id, mut view) = match self.source {
            MarkdownSource::Raw { id, markdown } => {
                let tv_id = ElementId::Name(SharedString::from(format!("{id:?}:tv")));
                (
                    Some(id),
                    TextView::markdown(tv_id, markdown)
                        .style(tv_style)
                        .selectable(self.selectable),
                )
            }
            MarkdownSource::State(state) => (
                None,
                TextView::new(&state)
                    .style(tv_style)
                    .selectable(self.selectable),
            ),
        };

        if let Some(motion) = self.motion {
            view = view.motion(motion);
        }
        if let Some(max_lines) = self.max_lines {
            view = view.max_lines(max_lines);
        }
        if let Some(extensions) = self.markdown_extensions {
            view = view.markdown_extensions(extensions);
        }
        if let Some(highlighter) = self.code_block_highlighter {
            view = view.shared_code_block_highlighter(highlighter);
        }
        if let Some(actions) = self.code_block_actions {
            view = view.code_block_actions(move |block, window, cx| actions(block, window, cx));
        }
        if let Some(handler) = self.on_link_click {
            view = view.on_link_click(move |url, ev, window, cx| handler(url, ev, window, cx));
        }

        let host = div()
            .w_full()
            .text_size(self.font_size)
            .line_height(self.line_height)
            .text_color(self.theme.fg)
            .refine_style(&self.style)
            .child(view);

        match wrapper_id {
            Some(id) => host.id(id).test_support().into_any_element(),
            None => host.into_any_element(),
        }
    }
}

type ActivateHandler = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// Keyboard-discoverable `focus-visible` Markdown hyperlink stop hidden until focused.
#[must_use = "render FocusRevealLink in a focus order"]
#[derive(Clone, IntoElement)]
pub struct FocusRevealLink {
    id: ElementId,
    label: SharedString,
    theme: MonoTheme,
    surface_bg: Option<Hsla>,
    focus_handle: Option<FocusHandle>,
    on_activate: Option<ActivateHandler>,
}

impl_debug_non_exhaustive!(FocusRevealLink, id);

impl FocusRevealLink {
    /// Creates a `Role::Link` keyboard stop revealed only on `:focus-visible`.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            theme,
            surface_bg: None,
            focus_handle: None,
            on_activate: None,
        }
    }

    /// Background surface color used to compute focus halo contrast (defaults to `theme.bg`).
    pub fn surface(mut self, bg: Hsla) -> Self {
        self.surface_bg = Some(bg);
        self
    }

    /// Attaches an explicit focus handle (registered after `.test_support()`).
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Activation callback invoked on `Enter` / pointer click / `AXPress` (ignores `Space`).
    pub fn on_activate(
        mut self,
        handler: impl Fn(&mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_activate = Some(Arc::new(handler));
        self
    }
}

impl RenderOnce for FocusRevealLink {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let surface_bg = self.surface_bg.unwrap_or(theme.bg);
        let focus_shadows = focus_ring_shadows(&theme, surface_bg);
        let mut btn = BaseButton::new(self.id)
            .role(Role::Link)
            .accessibility_label(self.label.clone())
            .when_some(self.focus_handle, |btn, handle| btn.track_focus(&handle))
            .cursor_pointer()
            .w_0()
            .h_0()
            .opacity(0.)
            .overflow_hidden()
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(theme.accent)
            .focus_visible(move |style| {
                style
                    .w_auto()
                    .h_auto()
                    .px(metrics::SPACE_4)
                    .opacity(1.)
                    .bg(theme.bg_elev)
                    .shadow(focus_shadows.clone())
            })
            .child(self.label);
        if let Some(handler) = self.on_activate {
            let on_click = Arc::clone(&handler);
            let on_a11y = handler;
            btn = btn
                .on_click(move |event, window, cx| {
                    if !matches!(
                        event,
                        ClickEvent::Keyboard(kb) if kb.button == KeyboardButton::Space
                    ) {
                        on_click(window, cx);
                    }
                })
                .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                    on_a11y(window, cx);
                });
        }
        btn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct MarkdownHarness(MonoTheme);
    impl Render for MarkdownHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p_4().child(MarkdownText::new(
                "md-doc",
                "## Lossless Archive\n\nBit-perfect **FLAC** stream.",
                self.0,
            ))
        }
    }

    #[gpui_kit::test]
    fn markdown_text_renders_headings_and_paragraphs_on_pure_base(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
            Some(size(px(360.), px(200.))),
            |_, cx| cx.new(|_| MarkdownHarness(theme)),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("md-doc").visible());
            let painted: Vec<_> = texts(window)
                .into_iter()
                .map(|t| t.text().to_owned())
                .collect();
            assert!(
                painted.iter().any(|t| t.contains("Lossless Archive")),
                "painted texts: {painted:?}"
            );
            assert!(
                painted.iter().any(|t| t.contains("FLAC")),
                "painted texts: {painted:?}"
            );
        })
        .expect("verify MarkdownText");
    }

    #[gpui_kit::test]
    fn markdown_text_forwards_motion_max_lines_highlighter_actions_and_links(
        cx: &mut TestAppContext,
    ) {
        use std::sync::atomic::{AtomicBool, Ordering};
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
        let highlighted = Arc::new(AtomicBool::new(false));
        let highlighted_cb = Arc::clone(&highlighted);
        struct RichMdHarness {
            theme: MonoTheme,
            highlighted: Arc<AtomicBool>,
        }
        impl Render for RichMdHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let flag = Arc::clone(&self.highlighted);
                div().size_full().p_4().child(
                    MarkdownText::new(
                        "rich-md",
                        "Line 1 [doc](https://example.test)\n\n```rust\nlet x = 1;\n```\n\nLine 3",
                        self.theme,
                    )
                    .motion(TextViewMotion::default())
                    .max_lines(4)
                    .markdown_extensions(MarkdownExtensions::default())
                    .code_block_highlighter(move |block| {
                        flag.store(true, Ordering::Relaxed);
                        if block.code().len() >= 3 {
                            vec![(0..3, HighlightStyle::default())]
                        } else {
                            Vec::new()
                        }
                    })
                    .code_block_actions(|_, _, _| div().id("md-custom-action").child("Act"))
                    .on_link_click(|_, _, _, _| {}),
                )
            }
        }
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(260.))),
            |_, cx| {
                cx.new(|_| RichMdHarness {
                    theme,
                    highlighted: highlighted_cb,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("rich-md").visible());
            assert!(highlighted.load(Ordering::Relaxed));
        })
        .expect("verify forwarded TextView capabilities");
    }

    #[gpui_kit::test]
    fn focus_reveal_link_exposes_link_role_and_activates_on_enter_and_click(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        struct LinkHarness {
            theme: MonoTheme,
            focus: FocusHandle,
            hits: Arc<AtomicUsize>,
        }
        impl Render for LinkHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let hits = Arc::clone(&self.hits);
                div().p_4().child(
                    FocusRevealLink::new("reveal-link", "Open reference", self.theme)
                        .track_focus(&self.focus)
                        .on_activate(move |_, _| {
                            hits.fetch_add(1, Ordering::Relaxed);
                        }),
                )
            }
        }
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(120.))),
            |_, cx| {
                let focus = cx.focus_handle();
                cx.new(|_| LinkHarness {
                    theme,
                    focus,
                    hits: hits_cb,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            window.render_frame(cx);
            let snap = window.find("reveal-link");
            assert_eq!(snap.focused(), Some(true));
            assert_eq!(snap.role(), Some(Role::Link));
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(hits.load(Ordering::Relaxed), 1);
            window.press("space", cx);
            window.render_frame(cx);
            assert_eq!(hits.load(Ordering::Relaxed), 1);
        })
        .expect("verify FocusRevealLink");
    }
}
