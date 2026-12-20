//! Shared Layer-2 layout chrome and micro-primitives:
//!
//! - [`Divider`] — `1px` hairline or labelled / dashed separator in semantic tones.
//! - [`IconTile`] — square matte icon container (`24 / 32 / 40px`) used in collection rows, detail headers, and empty states.
//! - [`OverflowMenuButton`] — the single canonical `•••` cascading menu button for all plugins.
//! - [`PaneHeader`] & [`PaneFooter`] — uniform plugin header and bottom action footer chrome.
//! - [`ScrollArea`] — scroll container with axis/visibility control and edge scroll fades.
//! - [`SplitPane`] — RTL-aware horizontal or stacked 2-pane split container with draggable splitter.
//! - [`FormField`] & [`FieldSet`] — standardized stacked/horizontal field + description + validation message.
//! - [`DropZone`] — drag-and-drop highlight wrapper with `60ms` accent border feedback and dashed mode.

mod form_field;
mod scroll_area;
mod split_pane;

pub use form_field::{FieldGroup, FieldMessage, FieldSet, FormField, FormFieldLayout};
pub use scroll_area::{ScrollArea, ScrollAreaAxes, ScrollAreaVisibility};
pub use split_pane::{SplitPane, SplitPaneHandle, SplitPaneState};

use std::rc::Rc;

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{
    LogicalStyledExt as _, StyledExt as _, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, FontWeight, IntoElement, MouseButton, ParentElement,
    Pixels, Rems, RenderOnce, SharedString, StyleRefinement, Styled, Window, div, px, rems,
};

use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use super::menu::MonoMenu;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const HAIRLINE_PX: Pixels = px(1.);
const DROP_ZONE_BORDER_PX: Pixels = px(1.5);
const ICON_TILE_SM: Rems = metrics::CONTROL_H_SM;
const ICON_TILE_MD: Rems = rems(32.0 / rv_core::REM_BASE_PX);
const ICON_TILE_LG: Rems = rems(40.0 / rv_core::REM_BASE_PX);
const PANE_HEADER_COMPACT_H: Rems = rems(30.0 / rv_core::REM_BASE_PX);
const PANE_HEADER_STANDARD_H: Rems = rems(36.0 / rv_core::REM_BASE_PX);
const LABEL_EDGE_STUB_W: Rems = metrics::SPACE_16;

/// Axis of a [`Divider`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DividerOrientation {
    #[default]
    Horizontal,
    Vertical,
}

/// Contrast tone of a [`Divider`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DividerTone {
    #[default]
    Subtle,
    Default,
    Strong,
}

/// Alignment of an optional inline label inside a horizontal [`Divider`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DividerLabelAlign {
    Start,
    #[default]
    Center,
    End,
}

/// Single-pixel hairline divider replacing raw `h(px(1.))` / `w(px(1.))` bars in plugins and views.
#[derive(Debug, IntoElement)]
pub struct Divider {
    orientation: DividerOrientation,
    tone: DividerTone,
    label: Option<SharedString>,
    label_align: DividerLabelAlign,
    dashed: bool,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl Divider {
    pub fn horizontal(theme: MonoTheme) -> Self {
        Self {
            orientation: DividerOrientation::Horizontal,
            tone: DividerTone::Subtle,
            label: None,
            label_align: DividerLabelAlign::Center,
            dashed: false,
            theme,
            style: StyleRefinement::default(),
        }
    }

    pub fn vertical(theme: MonoTheme) -> Self {
        Self {
            orientation: DividerOrientation::Vertical,
            tone: DividerTone::Subtle,
            label: None,
            label_align: DividerLabelAlign::Center,
            dashed: false,
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        tone: DividerTone;
        opt_into label: SharedString;
        label_align: DividerLabelAlign;
        dashed: bool;
    }
}

impl_styled!(Divider);

impl RenderOnce for Divider {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = match self.tone {
            DividerTone::Subtle => self.theme.divider_subtle,
            DividerTone::Default => self.theme.border,
            DividerTone::Strong => self.theme.card_border,
        };
        let make_line = |flex: bool| {
            let line = if self.dashed {
                div()
                    .h(HAIRLINE_PX)
                    .border_t(HAIRLINE_PX)
                    .border_color(color)
                    .border_dashed()
            } else {
                div().h(HAIRLINE_PX).bg(color)
            };
            if flex { line.flex_1().min_w_0() } else { line }
        };

        if self.orientation == DividerOrientation::Horizontal
            && let Some(label) = self.label
        {
            let (leading, trailing) = match self.label_align {
                DividerLabelAlign::Start => (
                    make_line(false).w(LABEL_EDGE_STUB_W).flex_shrink_0(),
                    make_line(true),
                ),
                DividerLabelAlign::Center => (make_line(true), make_line(true)),
                DividerLabelAlign::End => (
                    make_line(true),
                    make_line(false).w(LABEL_EDGE_STUB_W).flex_shrink_0(),
                ),
            };
            return div()
                .w_full()
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .child(leading)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(self.theme.fg_3)
                        .child(label.clone().test_text(label)),
                )
                .child(trailing)
                .refine_style(&self.style)
                .into_any_element();
        }

        let base = match self.orientation {
            DividerOrientation::Horizontal => {
                if self.dashed {
                    div()
                        .w_full()
                        .h(HAIRLINE_PX)
                        .border_t(HAIRLINE_PX)
                        .border_color(color)
                        .border_dashed()
                } else {
                    div().w_full().h(HAIRLINE_PX).bg(color)
                }
            }
            DividerOrientation::Vertical => {
                if self.dashed {
                    div()
                        .h_full()
                        .w(HAIRLINE_PX)
                        .border_l(HAIRLINE_PX)
                        .border_color(color)
                        .border_dashed()
                } else {
                    div().h_full().w(HAIRLINE_PX).bg(color)
                }
            }
        };
        base.flex_shrink_0()
            .refine_style(&self.style)
            .into_any_element()
    }
}

/// Size preset for [`IconTile`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconTileSize {
    /// `24×24px` compact inline tile.
    Sm,
    /// `32×32px` collection list row & detail header tile (Sketch Page 05).
    #[default]
    Md,
    /// `40×40px` empty-state or hero badge tile.
    Lg,
}

/// Square matte framed icon tile (`32×32px` default, `RADIUS_MD`, `1px` hairline border).
#[derive(Debug, IntoElement)]
pub struct IconTile {
    id: Option<ElementId>,
    icon: IconName,
    size: IconTileSize,
    accent: bool,
    theme: MonoTheme,
}

impl IconTile {
    pub fn new(icon: IconName, theme: MonoTheme) -> Self {
        Self {
            id: None,
            icon,
            size: IconTileSize::Md,
            accent: false,
            theme,
        }
    }

    builder_setters! {
        opt_into id: ElementId;
        size: IconTileSize;
        accent: bool;
    }
}

impl RenderOnce for IconTile {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let (box_side, icon_side, radius) = match self.size {
            IconTileSize::Sm => (ICON_TILE_SM, metrics::ICON_SIZE_SM, metrics::RADIUS_SM),
            IconTileSize::Md => (ICON_TILE_MD, metrics::ICON_SIZE_MD, metrics::RADIUS_MD),
            IconTileSize::Lg => (ICON_TILE_LG, metrics::ICON_SIZE_LG, metrics::RADIUS_CARD),
        };
        let (bg, border, fg) = if self.accent {
            (
                self.theme.accent_soft,
                self.theme.accent.opacity(0.32),
                self.theme.accent,
            )
        } else {
            (
                self.theme.surface_card_subtle,
                self.theme.border,
                self.theme.fg_2,
            )
        };
        let tile = div()
            .size(box_side)
            .flex_shrink_0()
            .rounded(radius)
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(self.icon).with_size(icon_side).text_color(fg));
        if let Some(id) = self.id {
            tile.id(id).test_support().into_any_element()
        } else {
            tile.into_any_element()
        }
    }
}

type OverflowMenuBuilder = Rc<dyn Fn(MonoMenu, &mut Window, &mut App) -> MonoMenu>;

/// Canonical `•••` pane overflow cascading menu button for all plugins.
#[derive(IntoElement)]
pub struct OverflowMenuButton {
    id: ElementId,
    aria_label: SharedString,
    variant: MonoButtonVariant,
    size: ControlSize,
    theme: MonoTheme,
    build: OverflowMenuBuilder,
}

impl_debug_non_exhaustive!(OverflowMenuButton, id, aria_label);

impl OverflowMenuButton {
    pub fn new(
        id: impl Into<ElementId>,
        aria_label: impl Into<SharedString>,
        theme: MonoTheme,
        build: impl Fn(MonoMenu, &mut Window, &mut App) -> MonoMenu + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            aria_label: aria_label.into(),
            variant: MonoButtonVariant::Ghost,
            size: ControlSize::Compact,
            theme,
            build: Rc::new(build),
        }
    }

    builder_setters! {
        variant: MonoButtonVariant;
        size: ControlSize;
    }
}

impl RenderOnce for OverflowMenuButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let build = self.build;
        MonoButton::icon_only(self.id, IconName::Ellipsis, self.aria_label)
            .variant(self.variant)
            .size(self.size)
            .build(&self.theme, cx)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                build(menu, window, cx)
            })
    }
}

/// Height preset for [`PaneHeader`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneHeaderDensity {
    /// `30px` compact analyzer / meter header.
    Compact,
    /// `36px` standard workbench pane header.
    #[default]
    Standard,
}

/// Uniform workbench plugin pane header bar with leading icon/title, trailing controls,
/// and a crisp bottom hairline.
#[derive(IntoElement)]
pub struct PaneHeader {
    id: ElementId,
    icon: Option<IconName>,
    title: Option<SharedString>,
    subtitle: Option<SharedString>,
    density: PaneHeaderDensity,
    divider: bool,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(PaneHeader, id, title, density);

impl PaneHeader {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            icon: None,
            title: None,
            subtitle: None,
            density: PaneHeaderDensity::Standard,
            divider: true,
            leading: Vec::new(),
            trailing: Vec::new(),
            theme,
        }
    }

    builder_setters! {
        opt icon: IconName;
        opt_into title: SharedString;
        opt_into subtitle: SharedString;
        density: PaneHeaderDensity;
        divider: bool;
    }

    pub fn leading(mut self, el: impl IntoElement) -> Self {
        self.leading.push(el.into_any_element());
        self
    }

    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

impl RenderOnce for PaneHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let height = match self.density {
            PaneHeaderDensity::Compact => PANE_HEADER_COMPACT_H,
            PaneHeaderDensity::Standard => PANE_HEADER_STANDARD_H,
        };
        let mut lead = div()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6);
        if let Some(icon) = self.icon {
            lead = lead.child(Icon::new(icon).small().text_color(theme.fg_2));
        }
        if let Some(title) = self.title {
            lead = lead.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(title.clone().test_text(title)),
            );
        }
        if let Some(subtitle) = self.subtitle {
            lead = lead.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_3)
                    .child(subtitle.clone().test_text(subtitle)),
            );
        }
        lead = lead.children(self.leading);

        div()
            .id(self.id)
            .test_support()
            .w_full()
            .min_h(height)
            .flex_shrink_0()
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_4)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .when(self.divider, |bar| {
                bar.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
            })
            .child(lead)
            .when(!self.trailing.is_empty(), |bar| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .children(self.trailing),
                )
            })
    }
}

/// Uniform bottom action bar for panes.
#[derive(IntoElement)]
pub struct PaneFooter {
    id: ElementId,
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(PaneFooter, id);

impl PaneFooter {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            leading: Vec::new(),
            trailing: Vec::new(),
            theme,
        }
    }

    pub fn leading(mut self, el: impl IntoElement) -> Self {
        self.leading.push(el.into_any_element());
        self
    }

    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

impl RenderOnce for PaneFooter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(metrics::SPACE_12)
            .py(metrics::SPACE_8)
            .bg(self.theme.surface_card_subtle)
            .border_t(HAIRLINE_PX)
            .border_color(self.theme.divider_subtle)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .children(self.leading),
            )
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .children(self.trailing),
            )
    }
}

/// Reusable drag-and-drop highlight wrapper painting a crisp `1.5px` vermilion border and
/// `60ms` `accent_soft` tint when active, with optional dashed resting outline and hint slot.
#[derive(IntoElement)]
pub struct DropZone {
    id: ElementId,
    active: bool,
    dashed: bool,
    hint: Option<SharedString>,
    radius: Pixels,
    theme: MonoTheme,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(DropZone, id, active, dashed);

impl DropZone {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            active: false,
            dashed: false,
            hint: None,
            radius: metrics::RADIUS_CARD,
            theme,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        active: bool;
        dashed: bool;
        opt_into hint: SharedString;
        radius: Pixels;
    }
}

impl_styled!(DropZone);
impl_parent_element!(DropZone);

impl RenderOnce for DropZone {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let active_t = if motion::should_animate(cx) {
            motion::sample_bool(
                (self.id.clone(), "drop-active"),
                self.active,
                motion::transition_fast(),
                window,
                cx,
            )
        } else if self.active {
            1.0
        } else {
            0.0
        };
        let rest_border = if self.dashed {
            self.theme.border_strong
        } else {
            gpui_kit::transparent_black()
        };
        let border_color = if active_t > 0.0 {
            rest_border.lerp(&self.theme.accent, active_t)
        } else {
            rest_border
        };

        div()
            .id(self.id)
            .test_support()
            .rounded(self.radius)
            .border(DROP_ZONE_BORDER_PX)
            .when(self.dashed, |el| el.border_dashed())
            .border_color(border_color)
            .when(active_t > 0.0, |el| {
                el.bg(self.theme.accent_soft.opacity(active_t))
            })
            .refine_style(&self.style)
            .children(self.children)
            .when_some(self.hint, |el, hint| {
                el.child(
                    div()
                        .pt(metrics::SPACE_4)
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(if self.active {
                            self.theme.accent
                        } else {
                            self.theme.fg_3
                        })
                        .child(hint.clone().test_text(hint)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MonoPopupMenuItem;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        Context, InputEvent as _, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render, Role,
        ScrollHandle, TestAppContext, point, size,
    };
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct ChromeHarness {
        theme: MonoTheme,
        scroll: ScrollHandle,
        split: SplitPaneHandle,
        message: Option<FieldMessage>,
    }

    impl Render for ChromeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    PaneHeader::new("pane-hdr", theme)
                        .icon(IconName::SlidersHorizontal)
                        .title("Header Title")
                        .subtitle("Sub")
                        .trailing(OverflowMenuButton::new(
                            "pane-more",
                            "More",
                            theme,
                            move |menu, _, _| {
                                menu.item(MonoPopupMenuItem::new("item-1", "Action", theme))
                            },
                        )),
                )
                .child(
                    ScrollArea::new("pane-scroll", self.scroll.clone())
                        .scrollbar_id("pane-vbar")
                        .axes(ScrollAreaAxes::Vertical)
                        .max_height(px(200.))
                        .p(metrics::SPACE_12)
                        .child(Divider::horizontal(theme).label("Meta").dashed(true))
                        .child(
                            FormField::new("Field Name", theme)
                                .id("field-wrap")
                                .required(true)
                                .description("Helper description")
                                .message(
                                    self.message
                                        .clone()
                                        .unwrap_or_else(|| FieldMessage::Ok("Looks good".into())),
                                )
                                .control(IconTile::new(IconName::Plug, theme).id("icon-tile")),
                        )
                        .child(
                            DropZone::new("drop-zone", theme)
                                .dashed(true)
                                .active(true)
                                .hint("Drop files here"),
                        ),
                )
                .child(
                    div().h(px(80.)).w_full().child(
                        SplitPane::new("split-view", theme)
                            .state(self.split.clone())
                            .min_primary(px(80.))
                            .min_secondary(px(80.))
                            .primary(div().id("split-p").test_support().size_full().child("P"))
                            .secondary(div().id("split-s").test_support().size_full().child("S")),
                    ),
                )
                .child(
                    PaneFooter::new("pane-ftr", theme)
                        .leading(div().child("Left"))
                        .trailing(div().child("Right")),
                )
        }
    }

    #[gpui_kit::test]
    fn chrome_primitives_render_open_overflow_and_mirror_rtl(cx: &mut TestAppContext) {
        for locale in [Locale::EnUs, Locale::Ar] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                cx.set_reduce_motion(true);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    ThemePreference::Light,
                    locale,
                    false,
                    UiFontSize::Default,
                    cx,
                );
            });
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
            let (window, entity) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(480.), px(360.))),
                |_, cx| {
                    let split = cx.new(|_| SplitPaneState::new(0.4));
                    cx.new(|_| ChromeHarness {
                        theme,
                        scroll: ScrollHandle::new(),
                        split,
                        message: Some(FieldMessage::Error("Invalid value".into())),
                    })
                },
            );
            let split_state = cx.read(|cx| entity.read(cx).split.clone());

            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find("pane-hdr").visible());
                assert!(window.find("pane-ftr").visible());
                assert!(window.find("icon-tile").visible());
                assert!(window.find("field-wrap").visible());
                assert!(texts(window).iter().any(|t| t.text() == "Invalid value"));
                assert!(texts(window).iter().any(|t| t.text() == "Meta"));
                assert!(texts(window).iter().any(|t| t.text() == "Drop files here"));
                assert_eq!(
                    window
                        .find((ElementId::from("split-view"), "handle"))
                        .role(),
                    Some(Role::Splitter)
                );

                // Keyboard resize respects LTR vs RTL direction and clamps to bounds.
                let before_w = window.find("split-p").bounds().size.width;
                window.click((ElementId::from("split-view"), "handle"), cx);
                let resize_key = if locale == Locale::Ar { "left" } else { "right" };
                window.press(resize_key, cx);
                window.render_frame(cx);
                let after_w = window.find("split-p").bounds().size.width;
                assert!(
                    after_w > before_w,
                    "expected {resize_key} to grow primary pane in {locale:?}: {before_w:?} -> {after_w:?}"
                );

                // Double click resets ratio back to 0.4.
                let h_center = window
                    .find((ElementId::from("split-view"), "handle"))
                    .bounds()
                    .center();
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: h_center,
                        modifiers: gpui_kit::Modifiers::default(),
                        click_count: 2,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.render_frame(cx);
                assert!((split_state.read(cx).ratio() - 0.4).abs() < 0.02);

                // Drag splitter and cancel with Escape reverts to pre-drag ratio.
                let h_center = window
                    .find((ElementId::from("split-view"), "handle"))
                    .bounds()
                    .center();
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: h_center,
                        modifiers: gpui_kit::Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(
                    MouseMoveEvent {
                        position: point(h_center.x + px(48.), h_center.y),
                        pressed_button: Some(MouseButton::Left),
                        modifiers: gpui_kit::Modifiers::default(),
                    }
                    .to_platform_input(),
                    cx,
                );
                assert!((split_state.read(cx).ratio() - 0.4).abs() > 0.05);
                window.press("escape", cx);
                assert!((split_state.read(cx).ratio() - 0.4).abs() < 0.02);
                window.dispatch_event(
                    MouseUpEvent {
                        button: MouseButton::Left,
                        position: h_center,
                        modifiers: gpui_kit::Modifiers::default(),
                        click_count: 1,
                    }
                    .to_platform_input(),
                    cx,
                );

                window.click("pane-more", cx);
                window.render_frame(cx);
                assert!(window.find("item-1").visible());
            })
            .expect("verify chrome primitives");
        }
    }

    #[gpui_kit::test]
    fn split_pane_continues_resizing_when_pointer_moves_outside_pane_bounds(
        cx: &mut TestAppContext,
    ) {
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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(600.), px(400.))),
            |_, cx| {
                let split = cx.new(|_| SplitPaneState::new(0.4));
                cx.new(|_| ChromeHarness {
                    theme,
                    scroll: ScrollHandle::new(),
                    split,
                    message: None,
                })
            },
        );
        let split_state = cx.read(|cx| entity.read(cx).split.clone());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let pane_bounds = window.find("split-view").bounds();
            let h_center = window
                .find((ElementId::from("split-view"), "handle"))
                .bounds()
                .center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: h_center,
                    modifiers: gpui_kit::Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            // Move pointer strictly outside the split-pane vertical bounds.
            let outside_pos = point(h_center.x + px(80.), pane_bounds.bottom() + px(90.));
            assert!(!pane_bounds.contains(&outside_pos));
            window.dispatch_event(
                MouseMoveEvent {
                    position: outside_pos,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui_kit::Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
            let dragged_ratio = split_state.read(cx).ratio();
            assert!(
                dragged_ratio > 0.45,
                "divider drag must continue outside pane bounds, got {dragged_ratio}"
            );

            // Releasing outside must stop the drag cleanly.
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: outside_pos,
                    modifiers: gpui_kit::Modifiers::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseMoveEvent {
                    position: point(h_center.x - px(40.), h_center.y),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: gpui_kit::Modifiers::default(),
                }
                .to_platform_input(),
                cx,
            );
            assert!(
                (split_state.read(cx).ratio() - dragged_ratio).abs() < 1e-4,
                "release outside pane bounds must end active divider drag"
            );
        })
        .expect("verify outside-bounds split pane drag");
    }
}
