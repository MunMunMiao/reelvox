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
use gpui_kit::base::{
    Button as BaseButton, Disableable, LogicalStyledExt as _, Placement, RoleOverride, Selectable,
    TestTextExt,
};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonRounded, ButtonVariants};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{FocusableExt, Icon, Sizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, ClickEvent, ElementId, FocusHandle, Hsla, InteractiveElement as _,
    Interactivity, IntoElement, ParentElement, Pixels, Rems, RenderOnce, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled, Window, accesskit, px,
};
use std::rc::Rc;
use std::time::Duration;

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
    /// Field-shaped trigger that reads like an input: `surface_field` fill, `input_border`
    /// resting border, `surface_menu_hover`/`border_strong` hover and the 3-layer focus halo.
    Field,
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
    fn height(self) -> Rems {
        match self {
            Self::Xs => metrics::CONTROL_H_SM,
            Self::Sm => metrics::CONTROL_H_MD,
            Self::Md => metrics::CONTROL_H_LG,
        }
    }

    /// Horizontal label padding and label type size for a text button of this height.
    pub(crate) fn label_metrics(self) -> (Rems, Rems) {
        match self {
            Self::Xs => (metrics::SPACE_8, metrics::FONT_SIZE_XS),
            Self::Sm => (metrics::SPACE_12, metrics::FONT_SIZE_SM),
            Self::Md => (metrics::SPACE_12, metrics::FONT_SIZE_MD),
        }
    }

    /// Height and label type size of a segmented-tabs bar of this size.
    pub(crate) fn segmented_metrics(self) -> (Rems, Rems) {
        let font = match self {
            Self::Xs => metrics::FONT_SIZE_XS,
            Self::Sm | Self::Md => metrics::FONT_SIZE_SM,
        };
        (self.height(), font)
    }

    fn radius(self) -> Pixels {
        match self {
            Self::Xs => metrics::RADIUS_SM,
            Self::Sm | Self::Md => metrics::RADIUS_MD,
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

    /// Styled `gpui-component` [`Button`] wrapped in [`BuiltButton`] so enabled buttons show a
    /// pointer cursor while disabled and loading buttons keep the default arrow cursor.
    pub fn build(self, theme: &MonoTheme, cx: &App) -> BuiltButton {
        debug_assert!(
            self.on_press.is_none(),
            "MonoButton::on_press is headless-only; use Button::on_click"
        );
        let height = self.size.height();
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
        BuiltButton::new(
            paint_variant(button, self.variant, theme, cx)
                .rounded(ButtonRounded::Size(self.size.radius())),
        )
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
        let height = size.height();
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
                    .rounded(size.radius())
                    .role(gpui_kit::Role::Button)
                    .accessibility_label(name.clone())
                    .w(height)
                    .h(height)
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .child(glyph(*icon))
            }
            (content, variant) => {
                let (padding, font_size) = size.label_metrics();
                let button = with_focus_ring(plain_base(id), theme)
                    .accessibility_label(name.clone())
                    .role(gpui_kit::Role::Button)
                    .h(height)
                    .px(padding)
                    .text_size(font_size)
                    .font_weight(gpui_kit::FontWeight::MEDIUM);
                let button = paint_base_variant(button, variant, theme).rounded(size.radius());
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
        let button = if matches!(content, Content::Bare) && !name.is_empty() {
            button.accessibility_label(name)
        } else {
            button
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

/// Styled `gpui-component` [`Button`] returned by [`MonoButton::build`].
///
/// Upstream `gpui-component` defaults non-link buttons to `cursor_default()` and replays
/// instance styles onto disabled buttons. Deferring the pointer/default cursor until render
/// lets every enabled button show a pointing hand while disabled and loading buttons stay arrow.
#[derive(IntoElement)]
pub struct BuiltButton {
    inner: Button,
    disabled: bool,
    loading: bool,
}

impl std::fmt::Debug for BuiltButton {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BuiltButton")
            .field("disabled", &self.disabled)
            .field("loading", &self.loading)
            .finish_non_exhaustive()
    }
}

impl BuiltButton {
    fn new(inner: Button) -> Self {
        Self {
            inner,
            disabled: false,
            loading: false,
        }
    }

    pub fn role(mut self, role: impl Into<RoleOverride>) -> Self {
        self.inner = self.inner.role(role);
        self
    }

    pub fn outline(mut self) -> Self {
        self.inner = self.inner.outline();
        self
    }

    pub fn rounded(mut self, rounded: impl Into<ButtonRounded>) -> Self {
        self.inner = self.inner.rounded(rounded);
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.label(label);
        self
    }

    pub fn accessibility_id(mut self, id: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_id(id);
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.inner = self.inner.icon(icon.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.inner = self.inner.tooltip(tooltip);
        self
    }

    pub fn tooltip_placement(mut self, placement: Placement) -> Self {
        self.inner = self.inner.tooltip_placement(placement);
        self
    }

    pub fn tooltip_show_delay(mut self, delay: Duration) -> Self {
        self.inner = self.inner.tooltip_show_delay(delay);
        self
    }

    pub fn tooltip_with_action(
        mut self,
        tooltip: impl Into<SharedString>,
        action: &dyn Action,
        context: Option<&str>,
    ) -> Self {
        self.inner = self.inner.tooltip_with_action(tooltip, action, context);
        self
    }

    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self.inner = self.inner.loading(loading);
        self
    }

    pub fn compact(mut self) -> Self {
        self.inner = self.inner.compact();
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self.inner.on_click(handler);
        self
    }

    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.inner = self.inner.on_hover(handler);
        self
    }

    pub fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.inner = self.inner.track_focus(focus_handle);
        self
    }

    pub fn aria_expanded(mut self, expanded: bool) -> Self {
        self.inner = self.inner.aria_expanded(expanded);
        self
    }

    pub fn tab_index(mut self, tab_index: isize) -> Self {
        self.inner = self.inner.tab_index(tab_index);
        self
    }

    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.inner = self.inner.tab_stop(tab_stop);
        self
    }

    pub fn dropdown_caret(mut self, dropdown_caret: bool) -> Self {
        self.inner = self.inner.dropdown_caret(dropdown_caret);
        self
    }

    pub fn toggled(mut self, toggled: bool) -> Self {
        self.inner = self.inner.toggled(toggled);
        self
    }
}

impl Disableable for BuiltButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }
}

impl FocusableExt for BuiltButton {
    fn focus_ring(mut self, enabled: bool) -> Self {
        self.inner = self.inner.focus_ring(enabled);
        self
    }

    fn is_focus_ring_enabled(&self) -> bool {
        self.inner.is_focus_ring_enabled()
    }
}

impl Selectable for BuiltButton {
    fn selected(mut self, selected: bool) -> Self {
        self.inner = self.inner.selected(selected);
        self
    }

    fn is_selected(&self) -> bool {
        self.inner.is_selected()
    }

    fn open(mut self, open: bool) -> Self {
        self.inner = self.inner.open(open);
        self
    }

    fn is_open(&self) -> bool {
        self.inner.is_open()
    }
}

impl Styled for BuiltButton {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}

impl ParentElement for BuiltButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl gpui_kit::InteractiveElement for BuiltButton {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}

impl DropdownMenu for BuiltButton {}

impl RenderOnce for BuiltButton {
    fn render(mut self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        if self.disabled || self.loading {
            self.inner.cursor_default()
        } else if self.inner.style().mouse_cursor.is_none() {
            self.inner.cursor_pointer()
        } else {
            self.inner
        }
    }
}

/// Headless button with a pointer cursor on hover and the default cursor when disabled.
fn plain_base(id: ElementId) -> BaseButton {
    BaseButton::new(id)
        .cursor_pointer()
        .styles(|styles| styles.disabled(|style| style.cursor_default()))
}

/// Permanent 1 px transparent border that turns `theme.focus` on keyboard focus, plus the
/// full 3-layer focus halo.
fn with_focus_ring(button: BaseButton, theme: &MonoTheme) -> BaseButton {
    let focus = theme.focus;
    let ring = crate::elevation::focus_ring_on_surface(theme);
    button
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .focus_visible(move |style| style.border_color(focus).shadow(ring))
}

/// Transparent focus-ringed foundation for disclosures, chips, and menu rows.
fn subtle_base(id: ElementId, theme: &MonoTheme) -> BaseButton {
    let hover = theme.surface_menu_hover;
    let hover_fg = theme.fg;
    let active = theme.surface_button_active;
    let selected = theme.bg_sel;
    let disabled_fg = theme.fg_3;
    let focus = theme.focus;
    let ring = crate::elevation::focus_ring_on_surface(theme);
    BaseButton::new(id)
        .rounded(metrics::RADIUS_SM)
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .text_color(theme.fg_2)
        .cursor_pointer()
        .hover(move |style| style.bg(hover).text_color(hover_fg))
        .active(move |style| style.bg(active))
        .focus_visible(move |style| style.border_color(focus).shadow(ring))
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
    let button = button.rounded(metrics::RADIUS_SM);
    let transparent = gpui_kit::transparent_black();
    let disabled_fg = theme.fg_3.opacity(0.65);
    match variant {
        MonoButtonVariant::Field => {
            let bg = theme.surface_field;
            let fg = theme.fg;
            let border = theme.input_border;
            let hover = theme.surface_menu_hover;
            let hover_border = theme.border_strong;
            let active = theme.surface_button_active;
            let focus = theme.focus;
            let ring = crate::elevation::focus_ring_shadows(theme, bg);
            button
                .bg(bg)
                .text_color(fg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover).border_color(hover_border))
                .active(move |s| s.bg(active))
                .focus_visible(move |s| s.border_color(focus).shadow(ring))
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
    let button = button.rounded(ButtonRounded::Size(metrics::RADIUS_SM));
    match variant {
        MonoButtonVariant::Field => button
            .custom(
                ButtonCustomVariant::new(cx)
                    .foreground(theme.fg)
                    .hover(theme.surface_menu_hover)
                    .active(theme.surface_button_active),
            )
            .bg(theme.surface_field)
            .border_1()
            .border_color(theme.input_border),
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
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    const STYLED_VARIANTS: [MonoButtonVariant; 10] = [
        MonoButtonVariant::Primary,
        MonoButtonVariant::Secondary,
        MonoButtonVariant::Ghost,
        MonoButtonVariant::Danger,
        MonoButtonVariant::DangerSoft,
        MonoButtonVariant::DangerGhost,
        MonoButtonVariant::Accent,
        MonoButtonVariant::Subtle,
        MonoButtonVariant::Field,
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
    fn buttons_show_pointer_cursor_when_enabled_and_default_when_disabled_or_loading(
        cx: &mut TestAppContext,
    ) {
        struct CursorHarness(MonoTheme);
        impl Render for CursorHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(
                        STYLED_VARIANTS
                            .into_iter()
                            .enumerate()
                            .map(|(ix, variant)| {
                                MonoButton::new(("cursor-styled", ix), "Action")
                                    .variant(variant)
                                    .build(&self.0, cx)
                            }),
                    )
                    .child(
                        MonoButton::icon_only("cursor-styled-icon", IconName::Plus, "Add")
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&self.0, cx),
                    )
                    .child(
                        MonoButton::new("cursor-styled-disabled", "Disabled")
                            .variant(MonoButtonVariant::Primary)
                            .build(&self.0, cx)
                            .disabled(true),
                    )
                    .child(
                        MonoButton::new("cursor-styled-loading", "Loading")
                            .variant(MonoButtonVariant::Primary)
                            .build(&self.0, cx)
                            .loading(true),
                    )
                    .child(
                        MonoButton::new("cursor-base-enabled", "Base")
                            .variant(MonoButtonVariant::Secondary)
                            .build_base(&self.0),
                    )
                    .child(
                        MonoButton::new("cursor-base-disabled", "BaseDisabled")
                            .variant(MonoButtonVariant::Secondary)
                            .build_base(&self.0)
                            .disabled(true),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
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
            crate::test_support::open_test_window(cx, Some(size(px(640.), px(240.))), |_, cx| {
                cx.new(|_| CursorHarness(theme))
            });

        let cursor_after_hover = |cx: &mut TestAppContext, id: ElementId| -> Option<String> {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.hover(id, cx);
                window.render_frame(cx);
            })
            .expect("hover element");
            cx.update(|cx| {
                cx.debug_state()["windows"][0]["cursor_style"]
                    .as_str()
                    .map(str::to_owned)
            })
        };

        for (ix, variant) in STYLED_VARIANTS.into_iter().enumerate() {
            assert_eq!(
                cursor_after_hover(cx, ("cursor-styled", ix).into()).as_deref(),
                Some("PointingHand"),
                "enabled styled {variant:?} must show PointingHand cursor"
            );
        }
        assert_eq!(
            cursor_after_hover(cx, "cursor-styled-icon".into()).as_deref(),
            Some("PointingHand"),
            "enabled styled icon button must show PointingHand cursor"
        );
        assert_eq!(
            cursor_after_hover(cx, "cursor-base-enabled".into()).as_deref(),
            Some("PointingHand"),
            "enabled base button must show PointingHand cursor"
        );
        for id in [
            "cursor-styled-disabled",
            "cursor-styled-loading",
            "cursor-base-disabled",
        ] {
            let cursor = cursor_after_hover(cx, id.into());
            assert_ne!(
                cursor.as_deref(),
                Some("PointingHand"),
                "{id} must not show PointingHand cursor, got {cursor:?}"
            );
        }
    }

    #[gpui_kit::test]
    fn styled_variants_keep_instance_style_free_of_cursor_and_fill_overrides(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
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
                    if variant == MonoButtonVariant::Field {
                        assert!(
                            style.background.is_some(),
                            "Field paints its surface_field fill"
                        );
                    } else {
                        assert!(style.background.is_none(), "{variant:?} background");
                    }
                    assert!(style.text.color.is_none(), "{variant:?} text colour");
                    let expected_border = match variant {
                        MonoButtonVariant::Secondary => Some(theme.border_strong),
                        MonoButtonVariant::Field => Some(theme.input_border),
                        _ => None,
                    };
                    assert_eq!(style.border_color, expected_border);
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
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, preference, false);
            let (window, _) = crate::test_support::open_test_window(cx, None, |_, cx| {
                cx.new(|_| SurfaceHarness(theme))
            });
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    preference,
                    Locale::EnUs,
                    false,
                    UiFontSize::Default,
                    cx,
                );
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
                        ("styled", 28., rv_core::RADIUS_MD),
                        ("base", 24., rv_core::RADIUS_SM),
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

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let clicks = Rc::new(Cell::new(0));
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
            crate::test_support::open_test_window(cx, Some(size(px(480.), px(160.))), |_, cx| {
                cx.new(|_| ButtonStatesHarness {
                    theme,
                    clicks: Rc::clone(&clicks),
                })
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, view) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| AccentHarness {
                theme,
                enabled: true,
            })
        });
        for (enabled, fill) in [(true, theme.accent_fill), (false, theme.send_disabled_bg)] {
            cx.update(|cx| view.update(cx, |view, _| view.enabled = enabled));
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let send = window.find("send");
                assert_eq!(send.role(), Some(Role::Button));
                assert_eq!(send.label(), Some("Send message"));
                assert_eq!(send.disabled().unwrap_or(false), !enabled);
                let control_h = metrics::CONTROL_H_MD.to_pixels(window.rem_size());
                assert_eq!(send.bounds().size.width, control_h);
                assert_eq!(send.bounds().size.height, control_h);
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
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, pref, false);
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
