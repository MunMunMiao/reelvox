//! Status pills, removable tag chips, and alert banners.

use super::control_size::ControlSize;
use super::{MonoButton, MonoButtonVariant};
use gpui_kit::base::{
    A11yDisabledExt as _, LogicalStyledExt, StyledExt as _, TestSupportExt, TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, ElementId, FocusHandle, Hsla,
    IntoElement, MouseButton, ParentElement, Rems, RenderOnce, SharedString, StyleRefinement,
    Styled, Window, div, px, rems,
};
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::{self, MonoTheme};
use std::rc::Rc;

const BADGE_XS_H: Rems = rems(18.0 / rv_core::REM_BASE_PX);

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

/// Height preset for [`StatusBadge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeSize {
    /// `18px` (`1.125rem`) dense inline badge (path pickers, table rows).
    Xs,
    /// `20px` (`CONTROL_H_XS`) default status pill.
    #[default]
    Sm,
    /// `24px` (`CONTROL_H_SM`) prominent status pill.
    Md,
}

impl BadgeSize {
    const fn metrics(self) -> (Rems, Rems, Rems) {
        match self {
            Self::Xs => (BADGE_XS_H, metrics::SPACE_6, metrics::FONT_SIZE_2XS),
            Self::Sm => (
                metrics::CONTROL_H_XS,
                metrics::SPACE_8,
                metrics::FONT_SIZE_XS,
            ),
            Self::Md => (
                metrics::CONTROL_H_SM,
                metrics::SPACE_10,
                metrics::FONT_SIZE_XS,
            ),
        }
    }
}

/// Rounded status pill with optional status dot, leading/trailing vector icon, overflow count,
/// pulse animation, or mono text.
#[derive(Debug, IntoElement)]
pub struct StatusBadge {
    label: SharedString,
    variant: BadgeVariant,
    size: BadgeSize,
    dot: bool,
    dot_pulse: bool,
    icon: Option<IconName>,
    trailing_icon: Option<IconName>,
    mono: bool,
    tabular: bool,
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
            size: BadgeSize::Sm,
            dot: false,
            dot_pulse: false,
            icon: None,
            trailing_icon: None,
            mono: false,
            tabular: false,
            theme,
        }
    }

    builder_setters! {
        size: BadgeSize;
        dot: bool;
        dot_pulse: bool;
        opt icon: IconName;
        opt trailing_icon: IconName;
        mono: bool;
    }

    /// Formats an integer counter, clamping above `overflow` as `"{overflow}+"` (`"99+"`).
    pub fn count(mut self, count: usize, overflow: usize) -> Self {
        self.tabular = true;
        self.label = if count > overflow {
            SharedString::from(format!("{overflow}+"))
        } else {
            SharedString::from(format!("{count}"))
        };
        self
    }
}

impl RenderOnce for StatusBadge {
    fn render(self, _window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) -> impl IntoElement {
        let (fg, bg, border) = badge_palette(self.variant, &self.theme);
        let (height, pad_x, font_size) = self.size.metrics();
        let dot_id: ElementId = SharedString::from(format!("{}-dot", self.id)).into();
        let animate_pulse = self.dot && self.dot_pulse && motion::should_animate(cx);

        div()
            .id(self.id)
            .h(height)
            .rounded_full()
            .flex_row_dir(cx)
            .test_support()
            .aria_label(self.label.clone())
            .flex_shrink_0()
            .min_w(px(0.))
            .max_w_full()
            .overflow_hidden()
            .child(
                div()
                    .bg(bg)
                    .text_color(fg)
                    .border_1()
                    .border_color(border)
                    .rounded_full()
                    .h(height)
                    .px(pad_x)
                    .text_size(font_size)
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .when(self.mono, |tag| {
                        tag.font_family(theme::mono_font_family(cx))
                    })
                    .when(self.tabular, |tag| {
                        tag.font_features(theme::tabular_font_features())
                    })
                    .when(self.dot, |tag| {
                        let dot_el = div()
                            .flex_shrink_0()
                            .size(metrics::ICON_SIZE_3XS)
                            .rounded_full()
                            .bg(fg);
                        if animate_pulse {
                            tag.child(dot_el.with_animation(
                                dot_id,
                                Animation::new(motion::dur_pulse()).repeat(),
                                |el, delta| {
                                    let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                                    el.opacity(0.35 + 0.65 * wave)
                                },
                            ))
                        } else {
                            tag.child(dot_el)
                        }
                    })
                    .when_some(self.icon, |tag, icon| {
                        tag.child(Icon::new(icon).xsmall().text_color(fg))
                    })
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.label.clone().test_text(self.label)),
                    )
                    .when_some(self.trailing_icon, |tag, icon| {
                        tag.child(Icon::new(icon).xsmall().text_color(fg))
                    }),
            )
    }
}

/// Size preset for [`StatusDot`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusDotSize {
    /// `6×6px` compact inline indicator (footer signal chain, provider/MCP rows, thinking trace).
    #[default]
    Sm,
    /// `8×8px` emphasized indicator (lyrics interlude breathing dot, palette swatches).
    Md,
}

/// Reusable circular status indicator dot with optional breathing pulse animation.
#[derive(Debug, IntoElement)]
pub struct StatusDot {
    id: ElementId,
    color: Hsla,
    size: StatusDotSize,
    pulse: bool,
    aria_label: Option<SharedString>,
}

impl StatusDot {
    pub fn new(id: impl Into<ElementId>, color: Hsla) -> Self {
        Self {
            id: id.into(),
            color,
            size: StatusDotSize::Sm,
            pulse: false,
            aria_label: None,
        }
    }

    builder_setters! {
        size: StatusDotSize;
        pulse: bool;
        opt_into aria_label: SharedString;
    }
}

impl RenderOnce for StatusDot {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let side = match self.size {
            StatusDotSize::Sm => metrics::ICON_SIZE_3XS,
            StatusDotSize::Md => metrics::SPACE_8,
        };
        let dot = div()
            .id(self.id.clone())
            .test_support()
            .flex_shrink_0()
            .size(side)
            .rounded_full()
            .bg(self.color)
            .when_some(self.aria_label, |el, label| el.aria_label(label));
        if self.pulse && motion::should_animate(cx) {
            dot.with_animation(
                (self.id, "pulse"),
                Animation::new(motion::dur_pulse()).repeat(),
                |el, delta| {
                    let wave = (delta * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                    el.opacity(0.35 + 0.65 * wave)
                },
            )
            .into_any_element()
        } else {
            dot.into_any_element()
        }
    }
}

/// Compact inline monospaced key/parameter chip (`bg_subtle`, `R5` keycap radius).
///
/// Replaces hand-rolled monospace code pills in MCP tool parameter tables and tool approval cards.
#[derive(Debug, IntoElement)]
pub struct InlineCodeChip {
    id: Option<ElementId>,
    text: SharedString,
    theme: MonoTheme,
}

impl InlineCodeChip {
    pub fn new(text: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: None,
            text: text.into(),
            theme,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }
}

impl RenderOnce for InlineCodeChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = div()
            .flex_shrink_0()
            .px(metrics::SPACE_6)
            .py(metrics::SPACE_2)
            .rounded(metrics::RADIUS_KEYCAP)
            .bg(self.theme.bg_subtle)
            .border_1()
            .border_color(self.theme.border)
            .font_family(theme::mono_font_family(cx))
            .text_size(metrics::FONT_SIZE_XS)
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(self.theme.fg)
            .child(self.text.clone().test_text(self.text));
        if let Some(id) = self.id {
            base.id(id).test_support().into_any_element()
        } else {
            base.into_any_element()
        }
    }
}

type TagCloseHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type TagClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Compact tag chip with optional focus ring, `Backspace`/`Delete` close shortcut, `.disabled()`,
/// `.on_click()`, and focus-ringed close button.
#[derive(IntoElement)]
pub struct MonoTagChip {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    variant: BadgeVariant,
    mono: bool,
    rounded_full: bool,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    on_click: Option<TagClickHandler>,
    close: Option<(ElementId, SharedString, TagCloseHandler)>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoTagChip, id, disabled);

impl MonoTagChip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            variant: BadgeVariant::Neutral,
            mono: false,
            rounded_full: false,
            disabled: false,
            focus_handle: None,
            on_click: None,
            close: None,
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        variant: BadgeVariant;
        mono: bool;
        rounded_full: bool;
        disabled: bool;
        opt_into aria_label: SharedString;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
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

impl_styled!(MonoTagChip);

impl RenderOnce for MonoTagChip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (fg, bg, border) = badge_palette(self.variant, &self.theme);
        let aria_label = self.aria_label.unwrap_or_else(|| self.label.clone());
        let has_close = self.close.is_some();
        let has_click = self.on_click.is_some();
        let wants_focus = has_close || has_click || self.focus_handle.is_some();
        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "tag-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });
        let focused = !self.disabled && wants_focus && focus_handle.is_focused(window);
        let radius = if self.rounded_full {
            metrics::RADIUS_FULL
        } else {
            metrics::RADIUS_SM
        };
        let disabled = self.disabled;
        let close_for_keys = self.close.as_ref().map(|(_, _, h)| Rc::clone(h));
        let theme = self.theme;
        let keyboard_focused = focused && window.last_input_was_keyboard();

        let tag = div()
            .bg(bg)
            .text_color(if disabled { theme.fg_3 } else { fg })
            .border_1()
            .border_color(if keyboard_focused {
                theme.focus
            } else {
                border
            })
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
            .font_weight(gpui_kit::FontWeight::MEDIUM)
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
                let btn = MonoButton::icon_only(close_id, IconName::X, close_label)
                    .variant(MonoButtonVariant::Subtle)
                    .size(ControlSize::Compact)
                    .build_base(&theme)
                    .size(metrics::CONTROL_H_XS)
                    .disabled(disabled)
                    .when(self.rounded_full, |btn| btn.rounded_full());
                if disabled {
                    tag.child(btn)
                } else {
                    tag.child(
                        btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |event, window, cx| on_close(event, window, cx)),
                    )
                }
            });

        div()
            .id(self.id)
            .test_support()
            .when(wants_focus, |el| {
                el.track_focus(&focus_handle.tab_stop(!disabled))
            })
            .flex_shrink_0()
            .min_w_0()
            .max_w_full()
            .overflow_hidden()
            .rounded(radius)
            .aria_label(aria_label)
            .when(disabled, |el| el.opacity(0.5).cursor_default())
            .when(!disabled && has_click, |el| el.cursor_pointer())
            .when(!disabled, |el| {
                let on_click = self.on_click;
                let close_kb = close_for_keys;
                el.when_some(on_click, |el, cb| {
                    el.on_click(move |ev, window, cx| cb(ev, window, cx))
                })
                .when_some(close_kb, |el, cb| {
                    el.on_key_down(move |ev, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        if !ev.keystroke.modifiers.modified()
                            && (key == "backspace" || key == "delete")
                        {
                            cb(&ClickEvent::default(), window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    })
                })
            })
            .refine_style(&self.style)
            .child(tag)
            .a11y_disabled(disabled)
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
        badge_palette(
            match self {
                Self::Ok => BadgeVariant::Ok,
                Self::Err => BadgeVariant::Err,
                Self::Warn => BadgeVariant::Warn,
                Self::Info => BadgeVariant::Neutral,
                Self::Cue => BadgeVariant::Cue,
            },
            theme,
        )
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
    /// Full-width edge-to-edge top/bottom strip with top/bottom hairlines and zero corner radius.
    Banner,
    /// Single-line strip for a fixed-height toolbar or footer: ellipsized message,
    /// optional dismiss button, `Role::Status` so it never interrupts.
    Inline,
}

type DismissHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// An inline strip fits a 20 px dismiss button inside its 1 px border.
const INLINE_MIN_H: gpui_kit::Rems = metrics::CONTROL_H_SM;

/// Pure-GPUI inline alert with an optional trailing action, dismiss button, and footer row.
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

impl_debug_non_exhaustive!(AlertBanner, id);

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

    builder_setters! {
        opt_el action;
        opt_el footer;
        borderless: bool;
    }

    /// Tighter padding for dialogs, popovers, settings rows and dock panes.
    pub fn compact(mut self) -> Self {
        self.density = AlertDensity::Compact;
        self
    }

    /// Full-width edge-to-edge banner with sharp corners and top/bottom hairline borders.
    pub fn banner(mut self) -> Self {
        self.density = AlertDensity::Banner;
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
}

impl_styled!(AlertBanner);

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
                .size(ControlSize::Compact)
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
        let tone_icon = match self.tone {
            AlertTone::Ok => IconName::Check,
            AlertTone::Err => IconName::CircleAlert,
            AlertTone::Warn => IconName::TriangleAlert,
            AlertTone::Info | AlertTone::Cue => IconName::Info,
        };
        div()
            .id(self.id)
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_6)
            .ps(metrics::SPACE_8, cx)
            .pe(
                if dismiss.is_some() {
                    metrics::SPACE_2
                } else {
                    metrics::SPACE_8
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
                    .flex_1()
                    .min_w(px(0.))
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(Icon::new(tone_icon).xsmall().text_color(fg).flex_shrink_0())
                    .child(
                        div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(message.clone().test_text(message)),
                    ),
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
                        Icon::new(match self.tone {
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
        let is_banner = self.density == AlertDensity::Banner;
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
            .when(!compact && !is_banner, |this| {
                this.px_3().py(metrics::SPACE_10)
            })
            .when(is_banner, |this| {
                this.px(metrics::SPACE_16)
                    .py(metrics::SPACE_8)
                    .rounded(px(0.))
                    .when(!self.borderless, |b| {
                        b.border_y(px(1.)).border_color(border)
                    })
            })
            .when(!is_banner, |this| {
                this.rounded(metrics::RADIUS_MD)
                    .when(!self.borderless, |b| b.border_1().border_color(border))
            })
            .bg(bg)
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
    use crate::MonoButton;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, Role, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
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
                            .size(ControlSize::Compact)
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let dismissed = Rc::new(Cell::new(0));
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
            Some(size(px(420.), px(200.))),
            |_, cx| {
                cx.new(|_| InlineHarness {
                    dismissed: Rc::clone(&dismissed),
                    theme,
                })
            },
        );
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let closed = Rc::new(Cell::new(0));
        let retried = Rc::new(Cell::new(0));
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
            Some(size(px(420.), px(340.))),
            |_, cx| {
                cx.new(|_| BadgesHarness {
                    closed: Rc::clone(&closed),
                    retried: Rc::clone(&retried),
                    theme,
                })
            },
        );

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
            let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, pref, false);
            assert_eq!(
                AlertTone::Ok.palette(&theme),
                (theme.ok, theme.ok_bg, theme.ok.opacity(0.24))
            );
        }
    }

    #[gpui_kit::test]
    fn tag_chip_backspace_badge_count_and_banner_edge_mode(cx: &mut TestAppContext) {
        struct ExtrasHarness {
            theme: MonoTheme,
            closed: Rc<Cell<usize>>,
            clicked: Rc<Cell<usize>>,
        }
        impl Render for ExtrasHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let closed = Rc::clone(&self.closed);
                let clicked = Rc::clone(&self.clicked);
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        MonoTagChip::new("tag-kb", "FLAC", self.theme)
                            .on_click(move |_, _, _| clicked.set(clicked.get() + 1))
                            .on_close("tag-kb-x", "Remove FLAC", move |_, _, _| {
                                closed.set(closed.get() + 1);
                            }),
                    )
                    .child(MonoTagChip::new("tag-off", "Locked", self.theme).disabled(true))
                    .child(
                        StatusBadge::new("cnt-badge", "", BadgeVariant::Neutral, self.theme)
                            .size(BadgeSize::Xs)
                            .dot(true)
                            .count(142, 99),
                    )
                    .child(
                        AlertBanner::new(
                            "edge-banner",
                            AlertTone::Warn,
                            "Heads up",
                            "Sync pending.",
                            self.theme,
                        )
                        .banner(),
                    )
            }
        }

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
        let closed = Rc::new(Cell::new(0));
        let clicked = Rc::new(Cell::new(0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(240.))),
            |_, cx| {
                cx.new(|_| ExtrasHarness {
                    theme,
                    closed: Rc::clone(&closed),
                    clicked: Rc::clone(&clicked),
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(texts(window).iter().any(|t| t.text() == "99+"));
            assert_eq!(window.find("tag-off").disabled(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("tag-kb").focused(), Some(true));
            window.press("backspace", cx);
            assert_eq!(closed.get(), 1);
            window.click("tag-kb", cx);
            assert_eq!(clicked.get(), 1);
            assert_eq!(window.find("edge-banner").role(), Some(Role::Status));
        })
        .unwrap();
    }
}
