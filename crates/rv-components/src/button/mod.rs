//! [`MonoButton`]: the pure `GPUI + gpui_kit::base::Button` shell button builder.
//!
//! Zero `gpui-component` dependency. Both terminal flavours share one archival matte
//! palette, exact optical baseline + icon vertical centering across `Compact (24px)`,
//! `Default (28px)`, and `Large (32px)` (`Rems`), and the `1.5px` solid zero-blur `Focus-Visible` ring:
//! - [`MonoButton::build`] returns [`BuiltButton`] (rich state flags: `loading` spinner with
//!   zero-width-jump `Overlay`/`Start`/`End` placement and opt-in `loading_delay`, `toggled`/`selected`,
//!   `trailing_icon`, `focusable_when_disabled`, `pill`, `on_press`, `MonoPressState`, and `.dropdown_menu(...)`).
//! - Crate-internal `build_base` / `bare` power sibling Layer-2 `rv-ui-kit` primitives only.

mod built;
mod dropdown;
mod interaction;
mod variants;

pub use built::BuiltButton;
pub use dropdown::MonoDropdownButton;

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{Button as BaseButton, TestTextExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, DefiniteLength, ElementId, InteractiveElement as _, ParentElement, Role,
    SharedString, StatefulInteractiveElement as _, Styled, Window, accesskit, div, px, relative,
};

use super::control_size::ControlSize;
use crate::tooltip::build_shell_tooltip;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::{MonoTheme, metrics};
use variants::{paint_base_variant, plain_base, subtle_base, with_focus_ring};

pub(super) const PRESS_SCALE_DELTA: f32 = 0.07;

/// Where [`BuiltButton`] places its loading spinner while [`BuiltButton::loading`] is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonoButtonLoadingPlacement {
    /// Uses `Start` (in-place icon swap) when a leading icon exists, and `Overlay` (hidden
    /// content + centered spinner) for text-only and icon-only buttons so width never jumps.
    #[default]
    Auto,
    /// Preserves rendered label/icon bounds with `opacity(0.0)` and centers the spinner
    /// overhead for zero width jump.
    Overlay,
    /// Places the spinner in the leading icon slot (swapping any leading icon in-place).
    Start,
    /// Places the spinner in the trailing icon slot (swapping any trailing icon in-place).
    End,
}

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
    /// Solid primary accent fill; uses composer disabled tokens when disabled.
    Accent,
    /// Matte `bg_subtle` fill at rest (distinct from transparent `Ghost`); bare foundations remain transparent.
    Subtle,
    /// Field-shaped trigger that reads like an input (`surface_field` fill, `input_border` border).
    Field,
    /// Translucent dark-chrome surface button used inside the media/cover viewer overlay.
    Viewer,
    /// Ghost control on the always-dark viewer chrome.
    ViewerGhost,
    /// No paint at all: a bare foundation the caller styles completely.
    Plain,
}

/// What the button paints inside its frame.
#[derive(Clone)]
enum Content {
    Label(Option<IconName>),
    IconOnly(IconName),
    Custom,
    Bare,
}

pub(super) type PressHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(super) type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Builder for every shell button.
#[must_use = "finish a MonoButton with `build` or `build_base`"]
pub struct MonoButton {
    id: ElementId,
    label: SharedString,
    a11y_label: Option<SharedString>,
    content: Content,
    trailing_icon: Option<IconName>,
    variant: MonoButtonVariant,
    size: ControlSize,
    tooltip: bool,
    pill: bool,
    focus_ring: bool,
    focusable_when_disabled: bool,
    icon_size: Option<DefiniteLength>,
    on_press: Option<PressHandler>,
}

impl_debug_non_exhaustive!(MonoButton, id);

impl MonoButton {
    /// Labelled button. Defaults: [`MonoButtonVariant::Secondary`], [`ControlSize::Default`] (`28px`).
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            a11y_label: None,
            content: Content::Label(None),
            trailing_icon: None,
            variant: MonoButtonVariant::Secondary,
            size: ControlSize::Default,
            tooltip: true,
            pill: false,
            focus_ring: true,
            focusable_when_disabled: false,
            icon_size: None,
            on_press: None,
        }
    }

    /// Square icon-only button (`1:1`). `label` is its accessible name and default tooltip.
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

    /// Bare headless foundation for sibling `rv-ui-kit` components only.
    pub(crate) fn bare(id: impl Into<ElementId>) -> Self {
        Self {
            content: Content::Bare,
            variant: MonoButtonVariant::Plain,
            focus_ring: false,
            ..Self::new(id, SharedString::default())
        }
    }

    builder_setters! {
        variant: MonoButtonVariant;
        size: ControlSize;
        /// Custom `1:1` glyph size (`Pixels` or `Rems`) overriding the button size default.
        opt_into icon_size: DefiniteLength;
        /// Optional trailing vector icon placed after the label.
        opt trailing_icon: IconName;
        /// Accessible name when it should say more than the visible label.
        opt_into a11y_label: SharedString;
        /// Whether an icon-only button shows its label as a tooltip (default `true`).
        tooltip: bool;
        /// Full-pill corner radius (`metrics::RADIUS_FULL`) for circular play/viewer triggers.
        flag pill;
        /// Add the keyboard focus ring to a crate-internal [`Self::bare`] foundation.
        flag focus_ring;
        /// Keep this button focusable via Tab and preserve its tooltip when disabled.
        focusable_when_disabled: bool;
        /// Activation handler wired to both pointer clicks and a direct `AXPress` (`Action::Click`).
        opt_rc on_press: (&mut Window, &mut App);
    }

    /// A controlled toggle chip with a stable border in both states.
    pub fn active_toggle(self, active: bool) -> super::MonoToggleChip {
        super::MonoToggleChip::from_button(self, active)
    }

    /// Leading icon before the label, or the glyph of an icon-only button.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.content = match self.content {
            Content::IconOnly(_) => Content::IconOnly(icon),
            _ => Content::Label(Some(icon)),
        };
        self
    }

    fn glyph(size: ControlSize, icon_size: Option<DefiniteLength>, icon: IconName) -> Icon {
        match icon_size {
            Some(length) => Icon::new(icon).with_size(length),
            None => size.icon(icon),
        }
    }

    /// Paint nothing inside the frame; the caller appends children.
    pub fn custom_content(mut self) -> Self {
        self.content = Content::Custom;
        self
    }

    /// Accessible name when it should say more than the visible label.
    fn accessible_name(&self) -> SharedString {
        self.a11y_label
            .clone()
            .unwrap_or_else(|| self.label.clone())
    }

    pub(super) fn element_id(&self) -> ElementId {
        self.id.clone()
    }

    pub(super) fn default_tooltip(&self) -> Option<SharedString> {
        match &self.content {
            Content::IconOnly(_) if self.tooltip && !self.label.is_empty() => {
                Some(self.label.clone())
            }
            _ => None,
        }
    }

    /// Pure `GPUI + gpui_kit::base::Button` styled button wrapped in [`BuiltButton`].
    pub fn build(self, theme: &MonoTheme, _cx: &App) -> BuiltButton {
        let a11y_name = self.accessible_name();
        let default_tooltip = self.default_tooltip();
        let mut on_click_handlers: Vec<ClickHandler> = Vec::new();
        if let Some(on_press) = self.on_press {
            on_click_handlers.push(Rc::new(move |_, window, cx| on_press(window, cx)));
        }
        BuiltButton {
            id: self.id.clone(),
            inner: BaseButton::new(self.id),
            theme: *theme,
            variant: self.variant,
            size: self.size,
            content: self.content,
            label: self.label,
            a11y_name,
            icon_override: None,
            leading_element: None,
            trailing_icon: self.trailing_icon,
            icon_size: self.icon_size,
            tooltip_text: default_tooltip,
            pill: self.pill,
            focus_ring_enabled: self.focus_ring,
            focusable: true,
            focusable_when_disabled: self.focusable_when_disabled,
            focus_handle: None,
            disabled: false,
            loading: false,
            loading_placement: MonoButtonLoadingPlacement::Auto,
            loading_delay: Duration::ZERO,
            selected: false,
            open: false,
            toggled: None,
            dropdown_caret: false,
            compact: false,
            extra_children: Vec::new(),
            on_click_handlers,
        }
    }

    /// Headless `gpui-base` [`BaseButton`] painted with the shell palette (crate-internal only).
    pub(crate) fn build_base(self, theme: &MonoTheme) -> BaseButton {
        let name = self.accessible_name();
        let Self {
            id,
            label,
            content,
            trailing_icon,
            variant,
            size,
            tooltip,
            pill,
            focus_ring,
            icon_size,
            on_press,
            ..
        } = self;
        let glyph = |icon: IconName| Self::glyph(size, icon_size, icon);
        let height = size.height();
        let radius = if pill {
            metrics::RADIUS_FULL
        } else {
            size.radius()
        };
        let button = match (&content, variant) {
            (Content::Bare, MonoButtonVariant::Subtle) => subtle_base(id, theme),
            (Content::Bare, MonoButtonVariant::Plain) => {
                let button = plain_base(id);
                if focus_ring {
                    with_focus_ring(button, variant, theme)
                } else {
                    button
                }
            }
            (Content::Bare, variant) => paint_base_variant(
                with_focus_ring(plain_base(id), variant, theme).role(Role::Button),
                variant,
                theme,
                true,
            ),
            (Content::IconOnly(icon), MonoButtonVariant::Subtle) => {
                let hover_fg = theme.fg;
                let hover = theme.surface_menu_hover;
                subtle_base(id, theme)
                    .rounded(radius)
                    .role(Role::Button)
                    .accessibility_label(name.clone())
                    .w(height)
                    .h(height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(move |style| style.bg(hover).text_color(hover_fg))
                    .child(glyph(*icon))
            }
            (content, variant) => {
                let (padding, font_size) = size.label_metrics();
                let button = with_focus_ring(plain_base(id), variant, theme)
                    .accessibility_label(name.clone())
                    .role(Role::Button)
                    .h(height)
                    .px(padding)
                    .flex()
                    .items_center()
                    .justify_center()
                    .line_height(relative(1.0))
                    .text_size(font_size)
                    .font_weight(gpui_kit::FontWeight::MEDIUM);
                let button = paint_base_variant(button, variant, theme, true).rounded(radius);
                match content {
                    Content::IconOnly(icon) => button.w(height).px(px(0.)).child(glyph(*icon)),
                    Content::Label(icon) => button
                        .when_some(*icon, |button, icon| {
                            button.gap(metrics::SPACE_4).child(glyph(icon))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .line_height(relative(1.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .test_text(label.clone())
                                .child(label.clone()),
                        )
                        .when_some(trailing_icon, |button, icon| {
                            button.gap(metrics::SPACE_4).child(glyph(icon))
                        }),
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
            Content::IconOnly(_) if tooltip && !label.is_empty() => {
                let tip = label;
                button.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx))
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

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::prelude::*;
    use gpui_kit::test::{TestEventExt, TestWindowExt};
    use gpui_kit::{Context, IntoElement, Render, Role, TestAppContext, div, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::motion;
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    const STYLED_VARIANTS: [MonoButtonVariant; 12] = [
        MonoButtonVariant::Primary,
        MonoButtonVariant::Secondary,
        MonoButtonVariant::Ghost,
        MonoButtonVariant::Danger,
        MonoButtonVariant::DangerSoft,
        MonoButtonVariant::DangerGhost,
        MonoButtonVariant::Accent,
        MonoButtonVariant::Subtle,
        MonoButtonVariant::Field,
        MonoButtonVariant::Viewer,
        MonoButtonVariant::ViewerGhost,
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
                            .size(ControlSize::Compact)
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

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(640.), px(240.))),
            |_, cx| cx.new(|_| CursorHarness(theme)),
        );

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
        );
        assert_eq!(
            cursor_after_hover(cx, "cursor-base-enabled".into()).as_deref(),
            Some("PointingHand"),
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
    fn button_sizes_22_26_30_and_variants_paint_archival_fills(cx: &mut TestAppContext) {
        struct SurfaceHarness(MonoTheme);
        impl Render for SurfaceHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                MonoButton::new("sz-xs", "Compact")
                                    .size(ControlSize::Compact)
                                    .icon(IconName::Plus)
                                    .build(&self.0, cx),
                            )
                            .child(
                                MonoButton::new("sz-sm", "Default")
                                    .size(ControlSize::Default)
                                    .icon(IconName::Plus)
                                    .build(&self.0, cx),
                            )
                            .child(
                                MonoButton::new("sz-md", "Large")
                                    .size(ControlSize::Large)
                                    .icon(IconName::Plus)
                                    .build(&self.0, cx),
                            ),
                    )
                    .child(
                        div().flex().gap_2().children(
                            [
                                MonoButtonVariant::Secondary,
                                MonoButtonVariant::Subtle,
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
                                            .size(ControlSize::Compact)
                                            .build_base(&self.0),
                                    )
                            }),
                        ),
                    )
            }
        }
        cx.update(rv_ui_kit::theme::init);
        for preference in [ThemePreference::Dark, ThemePreference::Light] {
            let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
            let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
                cx.new(|_| SurfaceHarness(theme))
            });
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    preference,
                    Locale::EnUs,
                    false,
                    UiFontSize::Default,
                    cx,
                );
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("sz-xs").bounds().size.height, px(24.));
                assert_eq!(window.find("sz-sm").bounds().size.height, px(28.));
                assert_eq!(window.find("sz-md").bounds().size.height, px(32.));

                for (ix, fill) in [
                    theme.surface_button,
                    theme.bg_subtle,
                    theme.err_bg,
                    theme.accent_fill,
                    theme.accent_fill,
                    theme.err_fill,
                ]
                .into_iter()
                .enumerate()
                {
                    for (kind, height, radius) in [
                        ("styled", 28., rv_core::RADIUS_CONTROL),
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
            })
            .expect("verify button sizes and fills");
        }
    }

    #[gpui_kit::test]
    fn disabled_buttons_are_inert_and_buttons_take_keyboard_focus(cx: &mut TestAppContext) {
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
                            .size(ControlSize::Compact)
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
                            .h(metrics::BUTTON_H_SM)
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

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let clicks = Rc::new(Cell::new(0));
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
            Some(size(px(480.), px(160.))),
            |_, cx| {
                cx.new(|_| ButtonStatesHarness {
                    theme,
                    clicks: Rc::clone(&clicks),
                })
            },
        );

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
        .expect("verify button keyboard and disabled states");
    }

    #[gpui_kit::test]
    fn loading_overlay_locks_width_respects_loading_delay_and_preserves_accent_fill(
        cx: &mut TestAppContext,
    ) {
        struct LoadingHarness {
            theme: MonoTheme,
            loading: bool,
            delayed_loading: bool,
            clicks: Rc<Cell<usize>>,
        }

        impl Render for LoadingHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let c1 = Rc::clone(&self.clicks);
                let c2 = Rc::clone(&self.clicks);
                div()
                    .id("load-root")
                    .size_full()
                    .p_4()
                    .flex()
                    .gap_2()
                    .child(
                        MonoButton::new("btn-load-text", "Save Changes")
                            .variant(MonoButtonVariant::Primary)
                            .trailing_icon(IconName::ArrowRight)
                            .build(&self.theme, cx)
                            .loading(self.loading)
                            .on_click(move |_, _, _| c1.set(c1.get() + 1)),
                    )
                    .child(
                        MonoButton::new("btn-load-delay", "Export")
                            .icon(IconName::Download)
                            .build(&self.theme, cx)
                            .loading(self.delayed_loading)
                            .loading_delay(motion::dur_loading_delay())
                            .on_click(move |_, _, _| c2.set(c2.get() + 1)),
                    )
                    .child(
                        MonoButton::new("btn-disabled-focus", "Locked")
                            .focusable_when_disabled(true)
                            .build(&self.theme, cx)
                            .disabled(true)
                            .tooltip("Why disabled"),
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
        let clicks = Rc::new(Cell::new(0));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(560.), px(160.))),
            |_, cx| {
                cx.new(|_| LoadingHarness {
                    theme,
                    loading: false,
                    delayed_loading: false,
                    clicks: Rc::clone(&clicks),
                })
            },
        );

        let idle_width = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.find("btn-load-text").bounds().size.width
            })
            .unwrap();

        entity.update(cx, |v, cx| {
            v.loading = true;
            v.delayed_loading = true;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("btn-load-text").bounds().size.width,
                idle_width,
                "Overlay loading must lock width with zero jitter"
            );
            // Spinner visible immediately for 0ms delay, hidden at t=0 for 250ms delay.
            assert!(
                window
                    .try_find((ElementId::from("btn-load-text"), "spinner"))
                    .is_some()
            );
            assert!(
                window
                    .try_find((ElementId::from("btn-load-delay"), "spinner"))
                    .is_none()
            );

            // Clicks blocked immediately at t=0 even during loading_delay.
            window.click("btn-load-text", cx);
            window.click("btn-load-delay", cx);
            assert_eq!(clicks.get(), 0);

            // Loading Primary button keeps accent_fill (not send_disabled_bg).
            let expected = gpui_kit::Rgba::from(theme.accent_fill);
            let bounds = window
                .find("btn-load-text")
                .bounds()
                .scale(window.scale_factor());
            assert!(window.painted_quads().iter().any(|quad| {
                quad.bounds == bounds
                    && quad.background.as_solid().is_some_and(|bg| {
                        let actual = gpui_kit::Rgba::from(bg);
                        (actual.r - expected.r).abs() < 0.02
                            && (actual.g - expected.g).abs() < 0.02
                            && (actual.b - expected.b).abs() < 0.02
                    })
            }));

            // focusable_when_disabled preserves Tab stop and exposes disabled().
            assert_eq!(window.find("btn-disabled-focus").disabled(), Some(true));
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("btn-load-delay"), "spinner"))
                    .is_some(),
                "spinner reveals after 250ms loading_delay"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn press_state_handles_space_hold_escape_cancel_and_dropdown_arrow_open(
        cx: &mut TestAppContext,
    ) {
        use crate::MonoPopupMenuItem;
        struct PressHarness {
            theme: MonoTheme,
            clicks: Rc<Cell<usize>>,
        }

        impl Render for PressHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let clicks = Rc::clone(&self.clicks);
                let theme = self.theme;
                div()
                    .size_full()
                    .p_4()
                    .flex()
                    .gap_2()
                    .child(
                        MonoButton::new("press-btn", "Run")
                            .icon(IconName::Play)
                            .build(&theme, cx)
                            .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                    )
                    .child(
                        MonoButton::new("dd-btn", "Tools")
                            .build(&theme, cx)
                            .dropdown_caret(true)
                            .dropdown_menu(move |menu, _, _| {
                                menu.item(MonoPopupMenuItem::new("dd-item-1", "Inspect", theme))
                            }),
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
        let clicks = Rc::new(Cell::new(0));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(240.))),
            |_, cx| {
                cx.new(|_| PressHarness {
                    theme,
                    clicks: Rc::clone(&clicks),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.press("tab", cx);
            assert_eq!(window.find("press-btn").focused(), Some(true));

            // Space down holds without activating; Escape cancels; Space up does not fire.
            window.key_down("space", false, cx);
            assert_eq!(clicks.get(), 0);
            window.key_down("escape", false, cx);
            window.key_up("escape", cx);
            window.key_up("space", cx);
            assert_eq!(clicks.get(), 0, "Escape must cancel pending Space press");

            // Space down then up activates once.
            window.key_down("space", false, cx);
            assert_eq!(clicks.get(), 0);
            window.key_up("space", cx);
            assert_eq!(clicks.get(), 1);

            // Enter activates immediately on KeyDown.
            window.key_down("enter", false, cx);
            assert_eq!(clicks.get(), 2);
            window.key_up("enter", cx);
            assert_eq!(clicks.get(), 2);

            // ArrowDown opens MonoDropdownButton when focused and closed.
            window.press("tab", cx);
            assert_eq!(window.find("dd-btn").focused(), Some(true));
            window.press("down", cx);
            window.render_frame(cx);
            assert!(window.try_find("dd-item-1").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dropdown_menu_transfers_focus_before_prepaint_without_duplicate_focused_nodes(
        cx: &mut TestAppContext,
    ) {
        use crate::MonoPopupMenuItem;
        use gpui_kit::FocusHandle;
        use std::cell::RefCell;

        struct DropdownFocusHarness {
            theme: MonoTheme,
            is_open: Rc<Cell<bool>>,
            prepaint_focus_while_open: Rc<RefCell<Vec<Option<FocusHandle>>>>,
        }
        impl Render for DropdownFocusHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let is_open_flag = Rc::clone(&self.is_open);
                let is_open_probe = Rc::clone(&self.is_open);
                let focus_probe = Rc::clone(&self.prepaint_focus_while_open);
                div()
                    .size_full()
                    .p_4()
                    .child(
                        MonoButton::new("dd-trigger", "Add")
                            .build(&theme, cx)
                            .dropdown_caret(true)
                            .dropdown_menu(move |menu, _, _| {
                                menu.item(MonoPopupMenuItem::new(
                                    "dd-item-one",
                                    "Parametric EQ",
                                    theme,
                                ))
                            })
                            .on_open_change(move |open, _, _| is_open_flag.set(*open)),
                    )
                    .child(
                        gpui_kit::canvas(
                            move |_, window, cx| {
                                if is_open_probe.get() {
                                    focus_probe.borrow_mut().push(window.focused(cx));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .size_0(),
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
        let is_open = Rc::new(Cell::new(false));
        let prepaint_focus_while_open = Rc::new(RefCell::new(Vec::new()));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(280.))),
            |_, cx| {
                cx.new(|_| DropdownFocusHarness {
                    theme,
                    is_open: Rc::clone(&is_open),
                    prepaint_focus_while_open: Rc::clone(&prepaint_focus_while_open),
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            for _ in 0..10 {
                if window.find("dd-trigger").focused() == Some(true) {
                    break;
                }
                window.press("tab", cx);
                window.render_frame(cx);
            }
            assert_eq!(window.find("dd-trigger").focused(), Some(true));
            let trigger_focus = window.focused(cx).expect("dd-trigger focused");

            // Opening the dropdown must transfer focus in Phase 1 (before prepaint),
            // never shifting focus between base `prepaint_as_root` and `prepaint_deferred_draws`.
            window.press("down", cx);
            window.render_frame(cx);
            assert!(window.try_find("dd-item-one").is_some());
            let recorded = prepaint_focus_while_open.borrow();
            assert!(!recorded.is_empty(), "open frame prepaint should be sampled");
            assert!(
                recorded.iter().all(|f| f.as_ref() != Some(&trigger_focus)),
                "trigger must not still be focused during base prepaint when menu steals focus (sampled {recorded:?})"
            );
            assert_eq!(
                recorded[0],
                window.focused(cx),
                "focus must stay invariant across prepaint"
            );
        })
        .unwrap();
    }
}
