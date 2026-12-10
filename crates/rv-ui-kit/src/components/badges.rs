//! Status pills, removable tag chips, and alert banners.

use super::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::theme::metrics;
use crate::theme::{self, MonoTheme};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, StyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::component::{Sizable, tag::Tag};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Hsla, IntoElement, MouseButton, ParentElement,
    RenderOnce, SharedString, StyleRefinement, Styled, Window, div, px,
};
use std::rc::Rc;

/// Semantic badge color. Pick by meaning, never by hue, so the same state reads the same
/// everywhere (the "Default" marker is `Ok` in both the provider list and its model list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadgeVariant {
    /// Healthy or active: connected, configured, ready, the current default.
    Ok,
    /// Needs attention but still works: missing optional key, overrides, warnings.
    Warn,
    /// Failed or blocked: errors, collisions, unreadable files.
    Err,
    /// CUE-sheet tracks and protocol qualifiers (API dialect).
    Cue,
    /// Plain metadata: kind, source, counts, formats.
    Neutral,
}

fn badge_palette(variant: BadgeVariant, theme: &MonoTheme) -> (Hsla, Hsla, Hsla) {
    match variant {
        BadgeVariant::Ok => (theme.ok, theme.ok_bg, theme.ok.opacity(0.24)),
        BadgeVariant::Warn => (theme.warn, theme.warn_bg, theme.warn.opacity(0.24)),
        BadgeVariant::Err => (theme.err, theme.err_bg, theme.err.opacity(0.24)),
        BadgeVariant::Cue => (theme.cue, theme.cue_bg, theme.cue.opacity(0.24)),
        BadgeVariant::Neutral => (theme.fg_2, theme.bg_subtle, theme.border),
    }
}

/// Rounded status pill.
#[derive(Debug, IntoElement)]
pub struct StatusBadge {
    label: SharedString,
    variant: BadgeVariant,
    dot: bool,
    mono: bool,
    id: SharedString,
    theme: MonoTheme,
}

impl StatusBadge {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        variant: BadgeVariant,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            variant,
            dot: false,
            mono: false,
            theme,
        }
    }

    pub fn dot(mut self, dot: bool) -> Self {
        self.dot = dot;
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }
}

impl RenderOnce for StatusBadge {
    fn render(self, _window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let (fg, bg, border) = badge_palette(self.variant, &self.theme);
        div()
            .id(self.id)
            .h(metrics::CONTROL_H_XS)
            .rounded(metrics::RADIUS_SM)
            .flex_row_dir(cx)
            .test_support()
            .aria_label(self.label.clone())
            .flex_shrink_0()
            .min_w(px(0.))
            .max_w_full()
            .overflow_hidden()
            .child(
                Tag::custom(bg, fg, border)
                    .rounded(metrics::RADIUS_SM)
                    .xsmall()
                    .h(metrics::CONTROL_H_XS)
                    .px(metrics::SPACE_6)
                    .text_size(metrics::FONT_SIZE_XS)
                    .flex_row_dir(cx)
                    .gap_1()
                    .when(self.mono, |tag| {
                        tag.font_family(theme::mono_font_family(cx))
                    })
                    .when(self.dot, |tag| {
                        tag.child(
                            div()
                                .flex_shrink_0()
                                .size(metrics::ICON_SIZE_3XS)
                                .rounded_full()
                                .bg(fg),
                        )
                    })
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.label),
                    ),
            )
    }
}

type TagCloseHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Compact `12px` tag chip wrapping `gpui_kit::component::tag::Tag`
/// with an optional focus-ringed close button (subtle icon-only [`super::MonoButton`]).
#[derive(IntoElement)]
pub struct MonoTagChip {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    variant: BadgeVariant,
    mono: bool,
    rounded_full: bool,
    close: Option<(ElementId, SharedString, TagCloseHandler)>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl std::fmt::Debug for MonoTagChip {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoTagChip")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoTagChip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            variant: BadgeVariant::Neutral,
            mono: false,
            rounded_full: false,
            close: None,
            theme,
            style: StyleRefinement::default(),
        }
    }

    pub fn variant(mut self, variant: BadgeVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    pub fn rounded_full(mut self, rounded_full: bool) -> Self {
        self.rounded_full = rounded_full;
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn on_close(
        mut self,
        close_id: impl Into<ElementId>,
        close_label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((close_id.into(), close_label.into(), Rc::new(handler)));
        self
    }
}

impl Styled for MonoTagChip {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for MonoTagChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (fg, bg, border) = badge_palette(self.variant, &self.theme);
        let aria_label = self.aria_label.unwrap_or_else(|| self.label.clone());
        let has_close = self.close.is_some();
        let radius = if self.rounded_full {
            metrics::RADIUS_FULL
        } else {
            metrics::RADIUS_SM
        };
        let tag = Tag::custom(bg, fg, border)
            .small()
            .h(metrics::CONTROL_H_SM)
            .py_0()
            .ps(metrics::SPACE_8, cx)
            .pe(
                if has_close {
                    metrics::SPACE_2
                } else {
                    metrics::SPACE_8
                },
                cx,
            )
            .rounded(radius)
            .text_size(metrics::FONT_SIZE_SM)
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .when(self.mono, |tag| {
                tag.font_family(theme::mono_font_family(cx))
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(self.label.clone().test_text(self.label)),
            )
            .when_some(self.close, |tag, (close_id, close_label, on_close)| {
                tag.child(
                    MonoButton::icon_only(close_id, IconName::X, close_label)
                        .variant(MonoButtonVariant::Subtle)
                        .size(MonoButtonSize::Xs)
                        .build_base(&self.theme)
                        // 20 px button in a 24 px chip: the `SPACE_2` trailing padding
                        // matches the 2 px above and below it.
                        .size(metrics::CONTROL_H_XS)
                        .when(self.rounded_full, |btn| btn.rounded_full())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |event, window, cx| on_close(event, window, cx)),
                )
            });

        div()
            .id(self.id)
            .test_support()
            .flex_shrink_0()
            .min_w_0()
            .max_w_full()
            .overflow_hidden()
            .aria_label(aria_label)
            .refine_style(&self.style)
            .child(tag)
    }
}

/// Alert tone for banners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertTone {
    Ok,
    Err,
    Warn,
    Info,
    Cue,
}

impl AlertTone {
    /// Foreground, fill and border for this tone.
    fn palette(self, theme: &MonoTheme) -> (Hsla, Hsla, Hsla) {
        match self {
            Self::Ok => (theme.ok, theme.ok_bg, theme.ok.opacity(0.24)),
            Self::Err => (theme.err, theme.err_bg, theme.err.opacity(0.24)),
            Self::Warn => (theme.warn, theme.warn_bg, theme.warn.opacity(0.24)),
            Self::Info => (theme.fg_2, theme.bg_subtle, theme.border),
            Self::Cue => (theme.cue, theme.cue_bg, theme.cue.opacity(0.24)),
        }
    }
}

/// How much room an [`AlertBanner`] takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AlertDensity {
    /// Card with title, body, action and footer rows.
    #[default]
    Regular,
    /// The same card with tighter padding for dialogs, popovers and dock panes.
    Compact,
    /// Single-line strip for a fixed-height toolbar or footer: ellipsized message,
    /// optional dismiss button, `Role::Status` so it never interrupts.
    Inline,
}

type DismissHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// An inline strip fits a 20 px dismiss button inside its 1 px border.
const INLINE_MIN_H: gpui_kit::Rems = metrics::CONTROL_H_SM;

/// Inline alert with an optional trailing action and optional footer row.
///
/// `gpui-kit 0.13.0`'s `gpui_kit::component::alert::Alert` still omits `.test_support()`,
/// paints its dismiss trigger as a non-focusable `div().id("close")` without `Role::Button`
/// or an accessible label, and has no action/footer slots, `Cue` tone, or single-line
/// `Role::Status` strip. This wrapper composes the semantic tones from `MonoTheme` so a
/// notice reads identically as a card, a dense dialog banner, or a toolbar strip.
#[derive(IntoElement)]
pub struct AlertBanner {
    id: SharedString,
    tone: AlertTone,
    title: SharedString,
    body: SharedString,
    action: Option<AnyElement>,
    footer: Option<AnyElement>,
    dismiss: Option<(ElementId, SharedString, DismissHandler)>,
    density: AlertDensity,
    borderless: bool,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl std::fmt::Debug for AlertBanner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AlertBanner")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl AlertBanner {
    pub fn new(
        id: impl Into<SharedString>,
        tone: AlertTone,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            tone,
            title: title.into(),
            body: body.into(),
            action: None,
            footer: None,
            dismiss: None,
            density: AlertDensity::Regular,
            borderless: false,
            theme,
            style: StyleRefinement::default(),
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    /// Tighter padding for dialogs, popovers, settings rows and dock panes.
    pub fn compact(mut self) -> Self {
        self.density = AlertDensity::Compact;
        self
    }

    /// Single-line `Role::Status` strip (title, else body, ellipsized) for a fixed-height
    /// toolbar or footer. Size it from the caller with [`Styled`] (for example `.h(..)`).
    pub fn inline(mut self) -> Self {
        self.density = AlertDensity::Inline;
        self
    }

    /// Trailing icon-only dismiss button with a localized accessible name.
    pub fn dismissible(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.dismiss = Some((id.into(), label.into(), Rc::new(on_dismiss)));
        self
    }

    pub fn borderless(mut self, borderless: bool) -> Self {
        self.borderless = borderless;
        self
    }
}

impl Styled for AlertBanner {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl AlertBanner {
    fn dismiss_button(
        dismiss: Option<(ElementId, SharedString, DismissHandler)>,
        tone: AlertTone,
        theme: &MonoTheme,
    ) -> Option<AnyElement> {
        dismiss.map(|(id, label, on_dismiss)| {
            MonoButton::icon_only(id, IconName::X, label)
                .variant(if tone == AlertTone::Err {
                    MonoButtonVariant::DangerGhost
                } else {
                    MonoButtonVariant::Ghost
                })
                .size(MonoButtonSize::Xs)
                .build_base(theme)
                .size(metrics::CONTROL_H_XS)
                .flex_shrink_0()
                .on_click(move |event, window, cx| on_dismiss(event, window, cx))
                .into_any_element()
        })
    }

    fn render_inline(
        self,
        fg: Hsla,
        bg: Hsla,
        border: Hsla,
        cx: &App,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let message = if self.title.is_empty() {
            self.body
        } else {
            self.title
        };
        let dismiss = Self::dismiss_button(self.dismiss, self.tone, &self.theme);
        div()
            .id(self.id)
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap_1()
            .ps(metrics::SPACE_6, cx)
            .pe(
                if dismiss.is_some() {
                    metrics::SPACE_1
                } else {
                    metrics::SPACE_6
                },
                cx,
            )
            .min_h(INLINE_MIN_H)
            .rounded(metrics::RADIUS_SM)
            .bg(bg)
            .when(!self.borderless, |this| this.border_1())
            .border_color(border)
            .text_color(fg)
            .text_size(metrics::FONT_SIZE_XS)
            .role(gpui_kit::Role::Status)
            .aria_label(message.clone())
            .child(
                div()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(message.clone().test_text(message)),
            )
            .children(dismiss)
            .when_some(self.action, |this, action| {
                this.child(div().flex_shrink_0().child(action))
            })
    }
}

impl RenderOnce for AlertBanner {
    fn render(self, _window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let (fg, bg, border) = self.tone.palette(&self.theme);
        let border = if self.borderless {
            gpui_kit::transparent_black()
        } else {
            border
        };
        let style = self.style.clone();
        if self.density == AlertDensity::Inline {
            return self
                .render_inline(fg, bg, border, cx)
                .refine_style(&style)
                .test_support();
        }
        let aria_label = if self.title.is_empty() {
            self.body.clone()
        } else {
            self.title.clone()
        };
        let dismiss = Self::dismiss_button(self.dismiss, self.tone, &self.theme);
        let top_row = div()
            .w_full()
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_start()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex_row_dir(cx)
                    .items_start()
                    .gap(metrics::SPACE_8)
                    .child(
                        gpui_kit::component::Icon::new(match self.tone {
                            AlertTone::Ok => IconName::Check,
                            AlertTone::Err => IconName::CircleX,
                            AlertTone::Warn => IconName::TriangleAlert,
                            AlertTone::Info | AlertTone::Cue => IconName::Info,
                        })
                        .size(metrics::ICON_SIZE_SM)
                        .mt(metrics::SPACE_2),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_4)
                            .when(!self.title.is_empty(), |this| {
                                this.child(
                                    div()
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .child(self.title.clone().test_text(self.title)),
                                )
                            })
                            .when(!self.body.is_empty(), |this| {
                                this.child(div().child(self.body.clone().test_text(self.body)))
                            }),
                    ),
            )
            .when_some(self.action, |this, action| {
                this.child(div().flex_shrink_0().child(action))
            })
            .children(dismiss);

        let compact = self.density == AlertDensity::Compact;
        div()
            .id(self.id.clone())
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .when(compact, |this| {
                this.px(metrics::SPACE_10).py(metrics::SPACE_8)
            })
            .when(!compact, |this| this.px_3().py(metrics::SPACE_10))
            .rounded(metrics::RADIUS_MD)
            .bg(bg)
            .when(!self.borderless, |this| this.border_1())
            .border_color(border)
            .text_color(fg)
            .text_size(metrics::FONT_SIZE_SM)
            .role(if self.tone == AlertTone::Err {
                gpui_kit::Role::Alert
            } else {
                gpui_kit::Role::Status
            })
            .aria_label(aria_label)
            .child(top_row)
            .when_some(self.footer, |this, footer| {
                this.child(div().w_full().min_w(px(0.)).child(footer))
            })
            .refine_style(&style)
            .test_support()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::MonoButton;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct BadgesHarness {
        closed: Rc<Cell<usize>>,
        retried: Rc<Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for BadgesHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let closed = Rc::clone(&self.closed);
            let retried = Rc::clone(&self.retried);
            div()
                .id("badges-root")
                .size_full()
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    MonoTagChip::new("chip-model", "gpt-5.4", theme)
                        .variant(BadgeVariant::Cue)
                        .mono(true)
                        .rounded_full(true)
                        .on_close("chip-model-close", "Remove", move |_, _, _| {
                            closed.set(closed.get() + 1);
                        }),
                )
                .child(
                    AlertBanner::new(
                        "banner-footer",
                        AlertTone::Err,
                        "Request failed",
                        "Provider returned HTTP 500.",
                        theme,
                    )
                    .compact()
                    .footer(
                        MonoButton::new("banner-retry-btn", "Retry")
                            .size(MonoButtonSize::Xs)
                            .build_base(&theme)
                            .on_click(move |_, _, _| retried.set(retried.get() + 1)),
                    ),
                )
                .child(
                    AlertBanner::new(
                        "banner-ok",
                        AlertTone::Ok,
                        "Connection verified",
                        "Provider responded successfully.",
                        theme,
                    )
                    .compact(),
                )
        }
    }

    struct InlineHarness {
        dismissed: Rc<Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for InlineHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dismissed = Rc::clone(&self.dismissed);
            div()
                .size_full()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div().flex().child(
                        AlertBanner::new(
                            "strip-error",
                            AlertTone::Err,
                            "",
                            "Playback failed: the file is missing",
                            self.theme,
                        )
                        .inline()
                        .dismissible("strip-dismiss", "Close", move |_, _, _| {
                            dismissed.set(dismissed.get() + 1)
                        })
                        .max_w(px(200.)),
                    ),
                )
                .child(
                    AlertBanner::new("card-error", AlertTone::Err, "Failed", "Body", self.theme)
                        .compact(),
                )
        }
    }

    #[gpui_kit::test]
    fn inline_alert_is_a_single_line_status_strip_with_a_dismiss_button(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let dismissed = Rc::new(Cell::new(0));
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
            crate::test_support::open_test_window(cx, Some(size(px(420.), px(200.))), |_, cx| {
                cx.new(|_| InlineHarness {
                    dismissed: Rc::clone(&dismissed),
                    theme,
                })
            });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let strip = window.find("strip-error");
            assert_eq!(
                strip.role(),
                Some(Role::Status),
                "inline strips never interrupt"
            );
            assert_eq!(strip.label(), Some("Playback failed: the file is missing"));
            assert_eq!(
                strip.bounds().size.height,
                INLINE_MIN_H.to_pixels(window.rem_size())
            );
            assert!(strip.bounds().size.width <= px(200.));
            let close = window.find("strip-dismiss");
            assert_eq!(close.role(), Some(Role::Button));
            assert_eq!(close.label(), Some("Close"));
            let bounds = strip.bounds();
            assert!(bounds.contains(&close.bounds().origin));
            assert!(bounds.contains(&close.bounds().bottom_right()));
            let text = texts(window)
                .into_iter()
                .find(|t| t.text() == "Playback failed: the file is missing")
                .expect("painted message");
            assert!(text.bounds().size.height <= bounds.size.height, "one line");
            window.click("strip-dismiss", cx);
            assert_eq!(dismissed.get(), 1);
            assert_eq!(window.find("card-error").role(), Some(Role::Alert));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tag_chip_and_alert_banner_footer_render_and_dispatch(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let closed = Rc::new(Cell::new(0));
        let retried = Rc::new(Cell::new(0));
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
            crate::test_support::open_test_window(cx, Some(size(px(420.), px(340.))), |_, cx| {
                cx.new(|_| BadgesHarness {
                    closed: Rc::clone(&closed),
                    retried: Rc::clone(&retried),
                    theme,
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("chip-model").visible());
            assert!(texts(window).iter().any(|t| t.text() == "gpt-5.4"));
            window.click("chip-model-close", cx);
            assert_eq!(closed.get(), 1);

            let banner = window.find("banner-footer");
            assert_eq!(banner.role(), Some(Role::Alert));
            assert!(window.find("banner-retry-btn").visible());
            window.click("banner-retry-btn", cx);
            assert_eq!(retried.get(), 1);

            let ok_banner = window.find("banner-ok");
            assert_eq!(ok_banner.role(), Some(Role::Status));
            assert_eq!(ok_banner.label(), Some("Connection verified"));
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text() == "Connection verified")
            );
        })
        .unwrap();
    }

    #[test]
    fn alert_tone_ok_uses_semantic_ok_palette() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, pref, false);
            assert_eq!(
                AlertTone::Ok.palette(&theme),
                (theme.ok, theme.ok_bg, theme.ok.opacity(0.24))
            );
        }
    }
}
