//! [`MonoButton`]: the one shell button builder.
//!
//! Every shell button, from a labelled dialog action to a bare focus-ringed foundation for
//! a custom row, starts here:
//!
//! ```text
//! MonoButton::new("save", t("shell.save")).variant(MonoButtonVariant::Primary).build(&theme, cx)
//! MonoButton::icon_only("close", IconName::X, t("shell.close")).size(MonoButtonSize::Xs).build(&theme, cx)
//! MonoButton::new("retry", t("library.error.retry")).size(MonoButtonSize::Xs).build_base(&theme)
//! MonoButton::bare("row-select").focus_ring().build_base(&theme)
//! ```
//!
//! Two terminal flavours share the same variants, sizes and metrics:
//!
//! - [`MonoButton::build`] renders the styled `gpui-component` [`Button`] (dropdown menus,
//!   toggled state, built-in focus ring). Sizes are 24 / 28 / 32 px.
//! - [`MonoButton::build_base`] renders a headless `gpui-base` [`BaseButton`] painted with the
//!   shell palette: a focus-ringed `Role::Button` that callers may extend with children and
//!   state styles. [`MonoButton::on_press`] wires a direct `AXPress` (`Action::Click`) handler
//!   so assistive technology activates the button without a synthesized pointer click.

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{Button as BaseButton, LogicalStyledExt as _, TestTextExt};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ElementId, Hsla, InteractiveElement as _, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled, Window, accesskit, px,
};
use std::rc::Rc;

/// Visual weight of a shell button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonoButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
    DangerSoft,
    /// Transparent rest, danger foreground, soft danger hover, no border.
    DangerGhost,
    /// Solid primary accent fill; the base flavour uses the composer's disabled tokens.
    Accent,
    /// Transparent, focus-ringed foundation for disclosures, chips, menu rows and icon
    /// toolbars: `fg_2` text, `bg_hover` hover, `bg_sel` when selected.
    Subtle,
    /// No paint at all: a bare foundation the caller styles completely
    /// (the default for [`MonoButton::bare`]).
    Plain,
}

/// Control height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonoButtonSize {
    Xs,
    Sm,
    Md,
}

impl MonoButtonSize {
    /// Control height on the `CONTROL_H_*` scale.
    fn pixels(self) -> Pixels {
        match self {
            Self::Xs => metrics::CONTROL_H_SM,
            Self::Sm => metrics::CONTROL_H_MD,
            Self::Md => metrics::CONTROL_H_LG,
        }
    }

    /// Horizontal label padding and label type size for a text button of this height.
    pub(crate) fn label_metrics(self) -> (Pixels, Pixels) {
        match self {
            Self::Xs => (metrics::SPACE_8, metrics::FONT_SIZE_XS),
            Self::Sm => (metrics::SPACE_12, metrics::FONT_SIZE_SM),
            Self::Md => (metrics::SPACE_12, metrics::FONT_SIZE_MD),
        }
    }

    /// Height and label type size of a segmented-tabs bar of this size.
    pub(crate) fn segmented_metrics(self) -> (Pixels, Pixels) {
        let font = match self {
            Self::Xs => metrics::FONT_SIZE_XS,
            Self::Sm | Self::Md => metrics::FONT_SIZE_SM,
        };
        (self.pixels(), font)
    }

    fn radius(self, theme: &MonoTheme) -> f32 {
        match self {
            Self::Xs => theme.radius_sm,
            Self::Sm | Self::Md => theme.radius_md,
        }
    }

    fn apply(self, button: Button) -> Button {
        match self {
            Self::Xs => button.xsmall(),
            Self::Sm => button.small(),
            Self::Md => button,
        }
    }

    fn icon(self, icon: IconName) -> Icon {
        match self {
            Self::Xs => Icon::new(icon).xsmall(),
            Self::Sm => Icon::new(icon).small(),
            Self::Md => Icon::new(icon),
        }
    }
}

/// What the button paints inside its frame.
#[derive(Clone)]
enum Content {
    /// Visible label (also the accessible name), optionally led by an icon.
    Label(Option<IconName>),
    /// Square icon-only button; the label is the accessible name and tooltip.
    IconOnly(IconName),
    /// Nothing: the caller appends children (the label still names the button).
    Custom,
    /// Bare foundation without an accessible name of its own.
    Bare,
}

type PressHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// Builder for every shell button. See the [module docs](self).
#[must_use = "finish a MonoButton with `build` or `build_base`"]
pub struct MonoButton {
    id: ElementId,
    label: SharedString,
    a11y_label: Option<SharedString>,
    content: Content,
    variant: MonoButtonVariant,
    size: MonoButtonSize,
    tooltip: bool,
    focus_ring: bool,
    icon_size: Option<Pixels>,
    on_press: Option<PressHandler>,
}

impl std::fmt::Debug for MonoButton {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MonoButton")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl MonoButton {
    /// Labelled button. Defaults: [`MonoButtonVariant::Secondary`], [`MonoButtonSize::Sm`].
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            a11y_label: None,
            content: Content::Label(None),
            variant: MonoButtonVariant::Secondary,
            size: MonoButtonSize::Sm,
            tooltip: true,
            focus_ring: true,
            icon_size: None,
            on_press: None,
        }
    }

    /// Square icon-only button. `label` is its accessible name and (by default) its tooltip.
    pub fn icon_only(
        id: impl Into<ElementId>,
        icon: IconName,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            content: Content::IconOnly(icon),
            ..Self::new(id, label)
        }
    }

    /// Bare headless foundation (no label, no paint, no focus ring) for a custom control
    /// such as a list row, a tab or a cover thumbnail. Finish with [`Self::build_base`].
    pub fn bare(id: impl Into<ElementId>) -> Self {
        Self {
            content: Content::Bare,
            variant: MonoButtonVariant::Plain,
            focus_ring: false,
            ..Self::new(id, SharedString::default())
        }
    }

    pub fn variant(mut self, variant: MonoButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// A controlled toggle chip with a stable border in both states.
    pub fn active_toggle(self, active: bool) -> super::MonoToggleChip {
        super::MonoToggleChip::from_button(self, active)
    }

    pub fn size(mut self, size: MonoButtonSize) -> Self {
        self.size = size;
        self
    }

    /// Leading icon before the label, or the glyph of an icon-only button.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.content = match self.content {
            Content::IconOnly(_) => Content::IconOnly(icon),
            _ => Content::Label(Some(icon)),
        };
        self
    }

    /// Glyph size when the size's default (`Icon::xsmall`/`small`/medium) does not fit,
    /// such as the composer's 14 px send arrow.
    pub fn icon_size(mut self, size: Pixels) -> Self {
        self.icon_size = Some(size);
        self
    }

    fn glyph(size: MonoButtonSize, icon_size: Option<Pixels>, icon: IconName) -> Icon {
        match icon_size {
            Some(pixels) => Icon::new(icon).size(pixels),
            None => size.icon(icon),
        }
    }

    /// Accessible name when it should say more than the visible label
    /// (for example "Remove /Music" for a "Remove" button).
    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    /// Whether an icon-only button shows its label as a tooltip (default `true`).
    pub fn tooltip(mut self, tooltip: bool) -> Self {
        self.tooltip = tooltip;
        self
    }

    /// Paint nothing inside the frame; the caller appends the content. The label still
    /// names the button for assistive technology.
    pub fn custom_content(mut self) -> Self {
        self.content = Content::Custom;
        self
    }

    /// Add the keyboard focus ring to a [`Self::bare`] foundation.
    pub fn focus_ring(mut self) -> Self {
        self.focus_ring = true;
        self
    }

    /// Activation handler wired to both pointer clicks and a direct `AXPress`
    /// (`Action::Click`), so an occluding overlay never swallows the accessibility press.
    /// Headless flavour only; the styled flavour takes `Button::on_click`.
    pub fn on_press(mut self, on_press: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(on_press));
        self
    }

    fn accessible_name(&self) -> SharedString {
        self.a11y_label
            .clone()
            .unwrap_or_else(|| self.label.clone())
    }

    /// Styled `gpui-component` [`Button`].
    pub fn build(self, theme: &MonoTheme, cx: &App) -> Button {
        debug_assert!(
            self.on_press.is_none(),
            "MonoButton::on_press is headless-only; use Button::on_click"
        );
        let height = self.size.pixels();
        let name = self.accessible_name();
        let ghost = matches!(
            self.variant,
            MonoButtonVariant::Ghost | MonoButtonVariant::Subtle
        );
        let button = Button::new(self.id).accessibility_label(name);
        let button = match self.content {
            Content::IconOnly(icon) => {
                let button = if ghost {
                    let fg = theme.fg;
                    button.child(
                        gpui_kit::div()
                            .group_hover("mono-ghost-button", move |style| style.text_color(fg))
                            .child(Self::glyph(self.size, self.icon_size, icon)),
                    )
                } else {
                    button.icon(match self.icon_size {
                        Some(pixels) => Icon::new(icon).size(pixels),
                        None => Icon::new(icon),
                    })
                };
                self.size
                    .apply(if self.tooltip {
                        button.tooltip(self.label)
                    } else {
                        button
                    })
                    .w(height)
                    .h(height)
                    .px(px(0.))
            }
            content => {
                let (padding, font_size) = self.size.label_metrics();
                let label = self.label;
                let button = match content {
                    Content::Label(icon) => button.child(
                        gpui_kit::div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_4)
                            .text_size(font_size)
                            .when(ghost, |label| {
                                let fg = theme.fg;
                                label.group_hover("mono-ghost-button", move |style| {
                                    style.text_color(fg)
                                })
                            })
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when_some(icon, |this, icon| {
                                this.child(Self::glyph(self.size, self.icon_size, icon))
                            })
                            .child(
                                gpui_kit::div()
                                    .min_w_0()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .test_text(label.clone())
                                    .child(label),
                            ),
                    ),
                    _ => button,
                };
                self.size
                    .apply(button)
                    .h(height)
                    .px(padding)
                    .text_size(font_size)
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
            }
        };
        paint_variant(button, self.variant, theme, cx)
            .rounded(ButtonRounded::Size(px(self.size.radius(theme))))
    }

    /// Headless `gpui-base` [`BaseButton`] painted with the shell palette.
    pub fn build_base(self, theme: &MonoTheme) -> BaseButton {
        let name = self.accessible_name();
        let Self {
            id,
            label,
            content,
            variant,
            size,
            tooltip,
            focus_ring,
            icon_size,
            on_press,
            ..
        } = self;
        let glyph = |icon: IconName| Self::glyph(size, icon_size, icon);
        let height = size.pixels();
        let button = match (&content, variant) {
            (Content::Bare, MonoButtonVariant::Subtle) => subtle_base(id, theme),
            (Content::Bare, MonoButtonVariant::Plain) => {
                let button = plain_base(id);
                if focus_ring {
                    with_focus_ring(button, theme)
                } else {
                    button
                }
            }
            (Content::Bare, variant) => paint_base_variant(
                with_focus_ring(plain_base(id), theme).role(gpui_kit::Role::Button),
                variant,
                theme,
            ),
            (Content::IconOnly(icon), MonoButtonVariant::Subtle) => {
                let hover_fg = theme.fg;
                let hover = theme.surface_menu_hover;
                subtle_base(id, theme)
                    .rounded(px(size.radius(theme)))
                    .role(gpui_kit::Role::Button)
                    .accessibility_label(name)
                    .w(height)
                    .h(height)
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .child(glyph(*icon))
            }
            (content, variant) => {
                let (padding, font_size) = size.label_metrics();
                let button = with_focus_ring(plain_base(id), theme)
                    .accessibility_label(name)
                    .role(gpui_kit::Role::Button)
                    .h(height)
                    .px(padding)
                    .text_size(font_size)
                    .font_weight(gpui_kit::FontWeight::MEDIUM);
                let button =
                    paint_base_variant(button, variant, theme).rounded(px(size.radius(theme)));
                match content {
                    Content::IconOnly(icon) => button.w(height).px(px(0.)).child(glyph(*icon)),
                    Content::Label(icon) => button
                        .when_some(*icon, |button, icon| button.gap_1().child(glyph(icon)))
                        .child(
                            gpui_kit::div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .test_text(label.clone())
                                .child(label.clone()),
                        ),
                    Content::Custom | Content::Bare => button,
                }
            }
        };
        let button = match &content {
            Content::IconOnly(_) if tooltip => {
                let tip = label;
                button.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            }
            _ => button,
        };
        match on_press {
            Some(on_press) => button
                .on_click({
                    let on_press = Rc::clone(&on_press);
                    move |_, window, cx| on_press(window, cx)
                })
                .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                    on_press(window, cx)
                }),
            None => button,
        }
    }
}

/// Headless button with a pointer cursor on hover and the default cursor when disabled.
fn plain_base(id: ElementId) -> BaseButton {
    BaseButton::new(id)
        .cursor_pointer()
        .styles(|styles| styles.disabled(|style| style.cursor_default()))
}

/// Permanent 1 px transparent border that turns `theme.focus` on keyboard focus.
fn with_focus_ring(button: BaseButton, theme: &MonoTheme) -> BaseButton {
    let focus = theme.focus;
    button
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .focus_visible(move |style| style.border_color(focus))
}

/// Transparent focus-ringed foundation for disclosures, chips, and menu rows.
fn subtle_base(id: ElementId, theme: &MonoTheme) -> BaseButton {
    let hover = theme.surface_menu_hover;
    let hover_fg = theme.fg;
    let active = theme.surface_button_active;
    let selected = theme.bg_sel;
    let disabled_fg = theme.fg_3;
    let focus = theme.focus;
    BaseButton::new(id)
        .rounded(px(theme.radius_sm))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .text_color(theme.fg_2)
        .cursor_pointer()
        .hover(move |style| style.bg(hover).text_color(hover_fg))
        .active(move |style| style.bg(active))
        .focus_visible(move |style| style.border_color(focus))
        .styles(move |styles| {
            styles
                .selected(move |s| s.bg(selected))
                .disabled(move |s| s.text_color(disabled_fg).cursor_default())
        })
}

fn paint_base_variant(
    button: BaseButton,
    variant: MonoButtonVariant,
    theme: &MonoTheme,
) -> BaseButton {
    let button = button.rounded(px(theme.radius_sm));
    let transparent = gpui_kit::transparent_black();
    let disabled_fg = theme.fg_3.opacity(0.65);
    match variant {
        MonoButtonVariant::Danger => solid_fill(
            button,
            theme.err_fill,
            theme.err_fill_hover,
            theme.err_fill_active,
            theme.err_fill_fg,
            theme.err_fill.opacity(0.2),
            disabled_fg,
        ),
        MonoButtonVariant::Primary | MonoButtonVariant::Accent => {
            let hover = theme.accent_fill_hover;
            let active = theme.accent_fill_active;
            let disabled_bg = theme.send_disabled_bg;
            let disabled_fg = theme.send_disabled_fg;
            button
                .bg(theme.accent_fill)
                .text_color(theme.accent_fill_fg)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.bg(disabled_bg).text_color(disabled_fg).cursor_default()
                    })
                })
        }
        MonoButtonVariant::Secondary => {
            let bg = theme.surface_button;
            let hover = theme.surface_button_hover;
            let active = theme.surface_button_active;
            let border = theme.border_strong;
            let fg = theme.fg;
            button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(bg.opacity(0.5))
                            .border_color(border.opacity(0.5))
                            .text_color(disabled_fg)
                            .opacity(0.75)
                    })
                })
        }
        MonoButtonVariant::Ghost | MonoButtonVariant::Subtle => {
            let hover = theme.surface_menu_hover;
            let active = theme.surface_button_active;
            let fg = theme.fg_2;
            let hover_fg = theme.fg;
            button
                .bg(transparent)
                .text_color(fg)
                .hover(move |s| s.bg(hover).text_color(hover_fg))
                .active(move |s| s.bg(active))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(transparent)
                            .text_color(disabled_fg)
                            .opacity(0.65)
                    })
                })
        }
        MonoButtonVariant::DangerSoft => {
            let bg = theme.err_bg;
            let fg = theme.err;
            let border = theme.err.opacity(0.28);
            let hover = theme.err.opacity(if theme.is_dark { 0.18 } else { 0.14 });
            let active = theme.err.opacity(if theme.is_dark { 0.22 } else { 0.16 });
            button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(bg.opacity(0.5))
                            .border_color(border.opacity(0.3))
                            .text_color(disabled_fg)
                            .opacity(0.75)
                    })
                })
        }
        MonoButtonVariant::DangerGhost => {
            let hover = theme.err_bg;
            let active = theme.err.opacity(0.22);
            let fg = theme.err;
            button
                .bg(transparent)
                .text_color(fg)
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .styles(move |styles| {
                    styles.disabled(move |d| {
                        d.cursor_default()
                            .bg(transparent)
                            .text_color(disabled_fg)
                            .opacity(0.65)
                    })
                })
        }
        MonoButtonVariant::Plain => button,
    }
}

fn solid_fill(
    button: BaseButton,
    fill: gpui_kit::Hsla,
    hover: gpui_kit::Hsla,
    active: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    disabled_bg: gpui_kit::Hsla,
    disabled_fg: gpui_kit::Hsla,
) -> BaseButton {
    button
        .bg(fill)
        .text_color(fg)
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(active))
        .styles(move |styles| {
            styles.disabled(move |d| {
                d.cursor_default()
                    .bg(disabled_bg)
                    .text_color(disabled_fg)
                    .opacity(0.75)
            })
        })
}

/// `gpui-component`'s `ButtonVariant::Custom` paints resting fill via
/// `color.mix_oklab(transparent, 0.2)`, scaling alpha by `0.2`. Only translucent
/// tints (`target.a <= 0.2`) can invert that scale without alpha clamping.
const CUSTOM_VARIANT_REST_ALPHA_SCALE: f32 = 0.2;

fn custom_rest_fill(target: Hsla) -> Hsla {
    debug_assert!(
        target.a <= CUSTOM_VARIANT_REST_ALPHA_SCALE,
        "custom_rest_fill target alpha {} exceeds {} and would clamp",
        target.a,
        CUSTOM_VARIANT_REST_ALPHA_SCALE
    );
    target.alpha(target.a / CUSTOM_VARIANT_REST_ALPHA_SCALE)
}

fn paint_variant(
    button: Button,
    variant: MonoButtonVariant,
    theme: &MonoTheme,
    cx: &App,
) -> Button {
    // Button replays instance paint when disabled; keep cursor, fills and text in variants.
    let button = button.rounded(ButtonRounded::Size(px(theme.radius_sm)));
    match variant {
        MonoButtonVariant::Primary | MonoButtonVariant::Accent => button.primary(),
        MonoButtonVariant::Secondary => button
            .secondary()
            .border_1()
            .border_color(theme.border_strong),
        MonoButtonVariant::Ghost | MonoButtonVariant::Subtle => {
            button.group("mono-ghost-button").custom(
                ButtonCustomVariant::new(cx)
                    .foreground(theme.fg_2)
                    .hover(theme.surface_menu_hover)
                    .active(theme.surface_button_active),
            )
        }
        MonoButtonVariant::Danger => button.danger(),
        MonoButtonVariant::DangerSoft => button.custom(
            ButtonCustomVariant::new(cx)
                .color(custom_rest_fill(theme.err_bg))
                .foreground(theme.err)
                .hover(theme.err.opacity(if theme.is_dark { 0.18 } else { 0.14 }))
                .active(theme.err.opacity(if theme.is_dark { 0.22 } else { 0.16 })),
        ),
        MonoButtonVariant::DangerGhost => button.custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.err)
                .hover(theme.err_bg)
                .active(theme.err.opacity(0.22)),
        ),
        MonoButtonVariant::Plain => button.custom(ButtonCustomVariant::new(cx)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::component::Disableable;
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, CursorStyle, IntoElement, Render, Role, TestAppContext, div, size};
    use rv_core::{Locale, ThemePreference};
    use std::cell::Cell;

    const STYLED_VARIANTS: [MonoButtonVariant; 9] = [
        MonoButtonVariant::Primary,
        MonoButtonVariant::Secondary,
        MonoButtonVariant::Ghost,
        MonoButtonVariant::Danger,
        MonoButtonVariant::DangerSoft,
        MonoButtonVariant::DangerGhost,
        MonoButtonVariant::Accent,
        MonoButtonVariant::Subtle,
        MonoButtonVariant::Plain,
    ];

    fn solid(color: gpui_kit::Hsla) -> impl Fn(&gpui_kit::Quad) -> bool {
        let expected = gpui_kit::Rgba::from(color);
        move |quad| {
            quad.background.as_solid().is_some_and(|actual| {
                let actual = gpui_kit::Rgba::from(actual);
                (actual.r - expected.r).abs() < 0.0001
                    && (actual.g - expected.g).abs() < 0.0001
                    && (actual.b - expected.b).abs() < 0.0001
                    && (actual.a - expected.a).abs() < 0.0001
            })
        }
    }

    #[gpui_kit::test]
    fn styled_variants_keep_instance_style_free_of_cursor_and_fill_overrides(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
            for variant in STYLED_VARIANTS {
                for builder in [
                    MonoButton::new("probe", "Probe"),
                    MonoButton::icon_only("probe-icon", IconName::X, "Probe"),
                ] {
                    let mut button = builder.variant(variant).build(&theme, cx);
                    let style = button.style();
                    assert_ne!(
                        style.mouse_cursor,
                        Some(CursorStyle::PointingHand),
                        "{variant:?} must not set pointer cursor in Button instance_style"
                    );
                    assert!(style.background.is_none(), "{variant:?} background");
                    assert!(style.text.color.is_none(), "{variant:?} text colour");
                    assert_eq!(
                        style.border_color,
                        (variant == MonoButtonVariant::Secondary).then_some(theme.border_strong)
                    );
                    assert!(style.box_shadow.is_none(), "{variant:?} shadow");
                }
            }
        });
    }

    #[gpui_kit::test]
    fn button_variants_share_fills_and_size_radii_across_flavours(cx: &mut TestAppContext) {
        struct SurfaceHarness(MonoTheme);
        impl Render for SurfaceHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().p_4().flex().gap_2().children(
                    [
                        MonoButtonVariant::Secondary,
                        MonoButtonVariant::DangerSoft,
                        MonoButtonVariant::Primary,
                        MonoButtonVariant::Accent,
                        MonoButtonVariant::Danger,
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, variant)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                MonoButton::new(("styled", ix), "Action")
                                    .variant(variant)
                                    .build(&self.0, cx),
                            )
                            .child(
                                MonoButton::new(("base", ix), "Action")
                                    .variant(variant)
                                    .size(MonoButtonSize::Xs)
                                    .build_base(&self.0),
                            )
                    }),
                )
            }
        }
        cx.update(gpui_kit::init);
        for preference in [ThemePreference::Dark, ThemePreference::Light] {
            let theme = MonoTheme::resolve(preference, false);
            let (window, _) = cx.update(|cx| {
                let opened =
                    gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                        cx.new(|_| SurfaceHarness(theme))
                    })
                    .unwrap();
                apply_theme_to_gpui(preference, Locale::EnUs, false, cx);
                opened
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                for (ix, fill) in [
                    theme.surface_button,
                    theme.err_bg,
                    theme.accent_fill,
                    theme.accent_fill,
                    theme.err_fill,
                ]
                .into_iter()
                .enumerate()
                {
                    for (kind, height, radius) in [
                        ("styled", 28., theme.radius_md),
                        ("base", 24., theme.radius_sm),
                    ] {
                        let node = window.find((kind, ix));
                        assert_eq!(node.bounds().size.height, px(height));
                        let bounds = node.bounds().scale(window.scale_factor());
                        let paints = solid(fill);
                        assert!(
                            window.painted_quads().iter().any(|quad| {
                                quad.bounds == bounds
                                    && paints(quad)
                                    && quad.corner_radii
                                        == gpui_kit::Corners::all(
                                            px(radius).scale(window.scale_factor()),
                                        )
                            }),
                            "{kind} {ix} must paint {fill:?} with radius {radius}"
                        );
                    }
                }
                for (ix, hover_fill) in [
                    (0_usize, theme.surface_button_hover),
                    (2, theme.accent_fill_hover),
                    (3, theme.accent_fill_hover),
                    (4, theme.err_fill_hover),
                ] {
                    for kind in ["styled", "base"] {
                        window.hover((kind, ix), cx);
                        window.render_frame(cx);
                        let bounds = window
                            .find((kind, ix))
                            .bounds()
                            .scale(window.scale_factor());
                        let paints = solid(hover_fill);
                        assert!(
                            window
                                .painted_quads()
                                .iter()
                                .any(|quad| quad.bounds == bounds && paints(quad)),
                            "{kind} {ix} must paint the semantic hover fill"
                        );
                    }
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn disabled_buttons_are_inert_and_headless_buttons_take_keyboard_focus(
        cx: &mut TestAppContext,
    ) {
        struct ButtonStatesHarness {
            theme: MonoTheme,
            clicks: Rc<Cell<usize>>,
        }

        impl Render for ButtonStatesHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let bump = |clicks: &Rc<Cell<usize>>| {
                    let clicks = Rc::clone(clicks);
                    move || clicks.set(clicks.get() + 1)
                };
                let (c1, c2, c3, c4) = (
                    bump(&self.clicks),
                    bump(&self.clicks),
                    bump(&self.clicks),
                    bump(&self.clicks),
                );
                div()
                    .id("btn-states-root")
                    .size_full()
                    .p_4()
                    .flex()
                    .gap_2()
                    .child(
                        MonoButton::new("btn-sec-disabled", "Save")
                            .build(&theme, cx)
                            .disabled(true)
                            .on_click(move |_, _, _| c1()),
                    )
                    .child(
                        MonoButton::new("btn-compact-disabled", "Compact")
                            .variant(MonoButtonVariant::DangerSoft)
                            .size(MonoButtonSize::Xs)
                            .build_base(&theme)
                            .disabled(true)
                            .on_click(move |_, _, _| c2()),
                    )
                    .child(
                        MonoButton::bare("btn-focus-base")
                            .focus_ring()
                            .build_base(&theme)
                            .role(Role::Button)
                            .accessibility_label("Focus base")
                            .h(metrics::CONTROL_H_MD)
                            .px_2()
                            .on_click(move |_, _, _| c3())
                            .child("Focus base"),
                    )
                    .child(
                        MonoButton::new("btn-a11y", "A11y")
                            .variant(MonoButtonVariant::Ghost)
                            .on_press(move |_, _| c4())
                            .build_base(&theme),
                    )
            }
        }

        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let clicks = Rc::new(Cell::new(0));
        let (window, _) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Dark, Locale::EnUs, true, cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(480.), px(160.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| {
                    cx.new(|_| ButtonStatesHarness {
                        theme,
                        clicks: Rc::clone(&clicks),
                    })
                },
            )
            .expect("open button states window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("btn-sec-disabled").disabled(), Some(true));
            assert_eq!(window.find("btn-compact-disabled").disabled(), Some(true));
            window.click("btn-sec-disabled", cx);
            window.click("btn-compact-disabled", cx);
            assert_eq!(clicks.get(), 0);

            window.press("tab", cx);
            assert_eq!(window.find("btn-focus-base").focused(), Some(true));
            window.press("enter", cx);
            assert_eq!(clicks.get(), 1);

            window.press("tab", cx);
            assert_eq!(window.find("btn-a11y").focused(), Some(true));
            assert_eq!(window.find("btn-a11y").role(), Some(Role::Button));
            assert_eq!(window.find("btn-a11y").label(), Some("A11y"));
            window.press("space", cx);
            assert_eq!(clicks.get(), 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn accent_icon_button_paints_the_send_fill_and_names_itself(cx: &mut TestAppContext) {
        struct AccentHarness {
            theme: MonoTheme,
            enabled: bool,
        }
        impl Render for AccentHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().p_4().child(
                    MonoButton::icon_only("send", IconName::ArrowUp, "Send")
                        .variant(MonoButtonVariant::Accent)
                        .a11y_label("Send message")
                        .build_base(&self.theme)
                        .disabled(!self.enabled),
                )
            }
        }
        let theme = MonoTheme::resolve(ThemePreference::Light, false);
        let (window, view) = cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(ThemePreference::Light, Locale::EnUs, false, cx);
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| AccentHarness {
                    theme,
                    enabled: true,
                })
            })
            .unwrap()
        });
        for (enabled, fill) in [(true, theme.accent_fill), (false, theme.send_disabled_bg)] {
            cx.update(|cx| view.update(cx, |view, _| view.enabled = enabled));
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let send = window.find("send");
                assert_eq!(send.role(), Some(Role::Button));
                assert_eq!(send.label(), Some("Send message"));
                assert_eq!(send.disabled().unwrap_or(false), !enabled);
                assert_eq!(send.bounds().size.width, metrics::CONTROL_H_MD);
                assert_eq!(send.bounds().size.height, metrics::CONTROL_H_MD);
                let bounds = send.bounds().scale(window.scale_factor());
                let paints = solid(fill);
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.bounds == bounds && paints(quad)),
                    "enabled={enabled} paints {fill:?}"
                );
            })
            .unwrap();
        }
    }

    #[test]
    fn danger_soft_rest_fill_inverts_custom_variant_alpha_without_clamping() {
        for pref in [ThemePreference::Light, ThemePreference::Dark] {
            let theme = MonoTheme::resolve(pref, false);
            assert!(
                theme.err_bg.a <= CUSTOM_VARIANT_REST_ALPHA_SCALE,
                "{pref:?} err_bg alpha {} must stay <= {}",
                theme.err_bg.a,
                CUSTOM_VARIANT_REST_ALPHA_SCALE
            );
            let encoded = custom_rest_fill(theme.err_bg);
            assert!(encoded.a <= 1.0);
            assert!((encoded.a * CUSTOM_VARIANT_REST_ALPHA_SCALE - theme.err_bg.a).abs() < 1e-6);
        }
    }
}
