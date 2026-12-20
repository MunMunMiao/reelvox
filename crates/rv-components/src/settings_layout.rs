//! Layer-2 Settings layout components matching Sketch Page 05:
//!
//! - [`SettingsCard`] — grouped `SurfaceCard::subtle` (`#F3F1ED` Light / `#1E1D1B` Dark, `R10`)
//!   that automatically suppresses the bottom hairline on its final row.
//! - [`KeyValueRow`] — read-only key/value row with optional [`MonoClipboard`] and trailing button.
//! - [`MetricStatCard`] & [`MetricStatRow`] — 3-column elevated stat tiles (About log statistics).
//! - [`RadioListCard`] — vertical [`RadioGroup`] + [`SelectableCard`] list with leading radio
//!   indicators and optional conditional sub-rows inside the same card.
//! - [`ThemePreviewCard`] — 2×2 miniature workbench preview radio card (Appearance theme picker).

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{
    LogicalStyledExt as _, MotionReveal, RadioGroup, StyledExt as _, TestSupportExt as _,
    TestTextExt as _, Transition,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, FontWeight, IntoElement, ParentElement, Pixels, Rems,
    RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, div, px, rems,
};
use rv_core::ColorThemeId;

use super::badges::{BadgeVariant, StatusBadge};
use super::clipboard::MonoClipboard;
use super::control_size::ControlSize;
use super::panel::{FieldRow, FieldRowDensity, FieldRowInset};
use super::path_picker::middle_truncate_path;
use super::selectable_card::SelectableCard;
use super::surface_card::SurfaceCard;
use super::tooltip::build_shell_tooltip;
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

const HAIRLINE_PX: Pixels = px(1.);
const PREVIEW_CANVAS_H: Rems = rems(82.0 / rv_core::REM_BASE_PX);
const PREVIEW_MAIN_BAR_H: Pixels = px(4.);
const PREVIEW_SUB_BAR_H: Pixels = px(3.);
const PREVIEW_SIDE_W: Rems = rems(44.0 / rv_core::REM_BASE_PX);
const RADIO_RING_BORDER: Pixels = px(1.5);
const KV_MIDDLE_TRUNCATE_CHARS: usize = 38;

/// Grouped Settings card (`#F3F1ED` Light / `#1E1D1B` Dark, `R10`, `1px` border).
///
enum SettingsCardItem {
    Field(Box<FieldRow>),
    KeyValue(Box<KeyValueRow>),
    Custom(AnyElement),
}

/// Bordered subtle settings group card (`SurfaceCard::subtle`, `R10`, `24px` outer page inset).
///
/// Accepts typed [`FieldRow`]s via [`Self::field_row`] / [`Self::field_rows`], [`KeyValueRow`]s
/// via [`Self::key_value_row`] (both automatically styled with card inset and omitting the bottom
/// hairline on the final item), as well as arbitrary custom child elements in exact insertion order.
#[derive(IntoElement)]
pub struct SettingsCard {
    id: ElementId,
    highlighted: bool,
    inset_x: Rems,
    header_title: Option<SharedString>,
    header_trailing: Option<AnyElement>,
    items: Vec<SettingsCardItem>,
    theme: MonoTheme,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(SettingsCard, id, highlighted);

impl SettingsCard {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            highlighted: false,
            inset_x: metrics::SPACE_24,
            header_title: None,
            header_trailing: None,
            items: Vec::new(),
            theme,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        highlighted: bool;
        inset_x: Rems;
    }

    /// Optional card title bar rendered above all rows with a bottom hairline.
    pub fn header(mut self, title: impl Into<SharedString>, trailing: Option<AnyElement>) -> Self {
        self.header_title = Some(title.into());
        self.header_trailing = trailing;
        self
    }

    /// Removes outer horizontal page margin (useful inside already-padded Level-4 detail bodies).
    pub fn flush_margin(mut self) -> Self {
        self.inset_x = metrics::SPACE_0;
        self
    }

    /// Appends a [`FieldRow`]; automatically styled with `Standard (42px)` density, `Card (16px)`
    /// horizontal inset, and no trailing divider on the final item.
    pub fn field_row(mut self, row: FieldRow) -> Self {
        self.items.push(SettingsCardItem::Field(Box::new(row)));
        self
    }

    /// Appends multiple [`FieldRow`]s.
    pub fn field_rows(mut self, rows: impl IntoIterator<Item = FieldRow>) -> Self {
        self.items.extend(
            rows.into_iter()
                .map(|row| SettingsCardItem::Field(Box::new(row))),
        );
        self
    }

    /// Appends a [`KeyValueRow`]; automatically styled with `Card (16px)` inset and no trailing
    /// divider on the final item.
    pub fn key_value_row(mut self, row: KeyValueRow) -> Self {
        self.items.push(SettingsCardItem::KeyValue(Box::new(row)));
        self
    }

    /// Appends a custom row or body block in exact declaration order.
    pub fn item(mut self, el: impl IntoElement) -> Self {
        self.items
            .push(SettingsCardItem::Custom(el.into_any_element()));
        self
    }
}

impl_styled!(SettingsCard);

impl RenderOnce for SettingsCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let total = self.items.len();
        let mut card = SurfaceCard::subtle(theme)
            .id(self.id)
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col();
        if self.highlighted {
            card = card.border_override(theme.accent);
        }
        if let Some(title) = self.header_title {
            card = card.child(
                div()
                    .w_full()
                    .px(metrics::SPACE_16)
                    .py(metrics::SPACE_10)
                    .border_b(HAIRLINE_PX)
                    .border_color(theme.divider_subtle)
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(metrics::FONT_SIZE_SM)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.fg)
                            .child(title.clone().test_text(title)),
                    )
                    .when_some(self.header_trailing, |row, trailing| {
                        row.child(div().flex_shrink_0().child(trailing))
                    }),
            );
        }
        for (ix, item) in self.items.into_iter().enumerate() {
            let is_last = ix + 1 == total;
            match item {
                SettingsCardItem::Field(row) => {
                    card = card.child(row.in_card().divider(!is_last));
                }
                SettingsCardItem::KeyValue(row) => {
                    card = card.child(row.inset(FieldRowInset::Card).divider(!is_last));
                }
                SettingsCardItem::Custom(el) => {
                    card = card.child(el);
                }
            }
        }

        div()
            .w_full()
            .px(self.inset_x)
            .refine_style(&self.style)
            .child(card)
    }
}

/// Read-only key/value row for Settings cards (About components, Data/Log dirs, Shortcuts).
#[derive(IntoElement)]
pub struct KeyValueRow {
    id: ElementId,
    label: SharedString,
    value: SharedString,
    mono_value: bool,
    tabular_value: bool,
    copyable: bool,
    middle_truncate: bool,
    wrap_value: bool,
    badge: Option<StatusBadge>,
    density: FieldRowDensity,
    inset: FieldRowInset,
    divider: bool,
    trailing: Vec<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(KeyValueRow, id, label);

impl KeyValueRow {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            mono_value: false,
            tabular_value: true,
            copyable: false,
            middle_truncate: false,
            wrap_value: false,
            badge: None,
            density: FieldRowDensity::Standard,
            inset: FieldRowInset::Card,
            divider: true,
            trailing: Vec::new(),
            theme,
        }
    }

    builder_setters! {
        mono_value: bool;
        tabular_value: bool;
        copyable: bool;
        middle_truncate: bool;
        wrap_value: bool;
        opt badge: StatusBadge;
        density: FieldRowDensity;
        inset: FieldRowInset;
        divider: bool;
    }

    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

impl RenderOnce for KeyValueRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let height = match self.density {
            FieldRowDensity::Compact => metrics::FIELD_ROW_H,
            FieldRowDensity::Standard => metrics::FIELD_ROW_STANDARD_H,
        };
        let pad_x = match self.inset {
            FieldRowInset::Page => metrics::SPACE_24,
            FieldRowInset::Card => metrics::SPACE_16,
            FieldRowInset::Flush => metrics::SPACE_0,
        };
        let label = self.label;
        let raw_value = self.value;
        let display_value = if self.middle_truncate {
            SharedString::from(middle_truncate_path(
                raw_value.as_ref(),
                KV_MIDDLE_TRUNCATE_CHARS,
            ))
        } else {
            raw_value.clone()
        };
        let copy_btn = self.copyable.then(|| {
            MonoClipboard::new((self.id.clone(), "copy"), theme)
                .size(ControlSize::Compact)
                .value(raw_value.clone())
                .accessibility_label(SharedString::from(format!("Copy {label}")))
        });

        div()
            .id(self.id.clone())
            .test_support()
            .w_full()
            .min_h(height)
            .flex_shrink_0()
            .px(pad_x)
            .py(metrics::SPACE_6)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .when(self.divider, |row| {
                row.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
            })
            .role(Role::Group)
            .aria_label(SharedString::from(format!("{label}: {raw_value}")))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(metrics::FONT_SIZE_SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.fg)
                    .text_start(cx)
                    .child(label.clone().test_text(label)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .id((self.id, "value"))
                            .min_w_0()
                            .when(!self.wrap_value, |el| el.truncate())
                            .when(self.middle_truncate, |el| {
                                let tip = raw_value.clone();
                                el.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx))
                            })
                            .text_end(cx)
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg_2)
                            .when(self.mono_value, |el| el.font_family(mono_font_family(cx)))
                            .when(self.tabular_value, |el| {
                                el.font_features(tabular_font_features())
                            })
                            .child(display_value.clone().test_text(display_value))
                            .test_support(),
                    )
                    .when_some(self.badge, |row, b| row.child(b))
                    .when_some(copy_btn, |row, b| row.child(b))
                    .children(self.trailing),
            )
    }
}

/// Elevated metric stat card (caption top, prominent tabular figure bottom — Sketch Page 05·12).
#[derive(Debug, IntoElement)]
pub struct MetricStatCard {
    id: ElementId,
    label: SharedString,
    value: SharedString,
    theme: MonoTheme,
}

impl MetricStatCard {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value: value.into(),
            theme,
        }
    }
}

impl RenderOnce for MetricStatCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let label = self.label;
        let value = self.value;
        SurfaceCard::elevated(theme)
            .id(self.id)
            .rounded(metrics::RADIUS_MD)
            .border_override(theme.border)
            .flex_1()
            .min_w_0()
            .px(metrics::SPACE_12)
            .py(metrics::SPACE_10)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_4)
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_3)
                    .text_start(cx)
                    .truncate()
                    .child(label.clone().test_text(label)),
            )
            .child(
                div()
                    .text_size(metrics::FONT_SIZE_MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_features(tabular_font_features())
                    .text_color(theme.fg)
                    .text_start(cx)
                    .truncate()
                    .child(value.clone().test_text(value)),
            )
    }
}

/// Equal-width horizontal row of [`MetricStatCard`] tiles.
#[derive(Debug, IntoElement)]
pub struct MetricStatRow {
    id: ElementId,
    cards: Vec<MetricStatCard>,
}

impl MetricStatRow {
    pub fn new(id: impl Into<ElementId>, cards: Vec<MetricStatCard>) -> Self {
        Self {
            id: id.into(),
            cards,
        }
    }
}

impl RenderOnce for MetricStatRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .id(self.id.clone())
            .test_support()
            .w_full()
            .px(metrics::SPACE_16)
            .py(metrics::SPACE_12)
            .flex_row_dir(cx)
            .items_stretch()
            .gap(metrics::SPACE_10)
            .children(self.cards)
    }
}

/// One radio row inside [`RadioListCard`].
#[derive(Clone, Debug)]
pub struct RadioListOption<T: Clone + 'static> {
    pub id: SharedString,
    pub label: SharedString,
    pub value: T,
    pub selected: bool,
    pub disabled: bool,
    pub badge: Option<(SharedString, SharedString, BadgeVariant)>,
}

impl<T: Clone + 'static> RadioListOption<T> {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        value: T,
        selected: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value,
            selected,
            disabled: false,
            badge: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn badge(
        mut self,
        badge_id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        variant: BadgeVariant,
    ) -> Self {
        self.badge = Some((badge_id.into(), label.into(), variant));
        self
    }
}

type RadioSelectHandler<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// Vertical radio list framed in a [`SettingsCard`] (Sketch Page 05·03 Seamless Playback & SACD,
/// Page 05·07 Lyrics source/target).
///
/// Selected items elevate to `#FFFFFF` (`bg_elev`) with a `1.5px` vermilion border and leading
/// circular radio indicator; optional conditional sub-rows (`FieldRow`) render cleanly below.
#[derive(IntoElement)]
pub struct RadioListCard<T: Clone + 'static> {
    id: ElementId,
    group_id: ElementId,
    aria_label: SharedString,
    inset_x: Rems,
    options: Vec<RadioListOption<T>>,
    footer_rows: Vec<FieldRow>,
    footer_open: Option<bool>,
    theme: MonoTheme,
    on_select: Option<RadioSelectHandler<T>>,
}

impl<T: Clone + 'static> std::fmt::Debug for RadioListCard<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadioListCard")
            .field("id", &self.id)
            .field("options", &self.options.len())
            .finish_non_exhaustive()
    }
}

impl<T: Clone + 'static> RadioListCard<T> {
    pub fn new(
        id: impl Into<ElementId>,
        group_id: impl Into<ElementId>,
        aria_label: impl Into<SharedString>,
        options: Vec<RadioListOption<T>>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            group_id: group_id.into(),
            aria_label: aria_label.into(),
            inset_x: metrics::SPACE_24,
            options,
            footer_rows: Vec::new(),
            footer_open: None,
            theme,
            on_select: None,
        }
    }

    pub fn inset_x(mut self, inset_x: Rems) -> Self {
        self.inset_x = inset_x;
        self
    }

    pub fn flush_margin(mut self) -> Self {
        self.inset_x = metrics::SPACE_0;
        self
    }

    pub fn footer_row(mut self, row: FieldRow) -> Self {
        self.footer_rows.push(row);
        self
    }

    /// Controls visibility of appended [`Self::footer_row`] items so `200ms / 100ms` collapse can
    /// run cleanly while the rows remain provided.
    pub fn footer_open(mut self, open: bool) -> Self {
        self.footer_open = Some(open);
        self
    }

    pub fn on_select(mut self, handler: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + 'static> RenderOnce for RadioListCard<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let total = self.options.len();
        let on_select = self.on_select;
        let mut group = RadioGroup::new(self.group_id)
            .aria_label(self.aria_label)
            .w_full()
            .p(metrics::SPACE_10)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6);

        for (ix, opt) in self.options.into_iter().enumerate() {
            let mut card = SelectableCard::new(opt.id, theme)
                .checked(opt.selected)
                .disabled(opt.disabled)
                .radio_indicator(true)
                .set_position(ix + 1, total)
                .accessibility_label(opt.label.clone())
                .w_full()
                .px(metrics::SPACE_12)
                .py(metrics::SPACE_8);

            if !opt.disabled
                && let Some(cb) = on_select.clone()
            {
                let val = opt.value;
                card = card.on_change(move |checked, window, cx| {
                    if *checked {
                        cb(val.clone(), window, cx);
                    }
                });
            }

            let row_content = div()
                .w_full()
                .min_h(metrics::CONTROL_H_XS)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .line_height(metrics::LINE_HEIGHT_SM)
                        .text_size(metrics::FONT_SIZE_SM)
                        .font_weight(if opt.selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(theme.fg)
                        .child(opt.label.clone().test_text(opt.label)),
                )
                .when_some(opt.badge, |row, (bid, blabel, variant)| {
                    row.child(StatusBadge::new(bid, blabel, variant, theme))
                });

            group = group.child(card.child(row_content));
        }

        let mut card = SurfaceCard::subtle(theme)
            .id(self.id.clone())
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(group);

        let footer_count = self.footer_rows.len();
        let footer_present = footer_count > 0 && self.footer_open.unwrap_or(true);
        let mounted =
            window.use_keyed_state((self.id.clone(), "rl-footer-mounted"), cx, |_, _| false);
        let first_frame = !*mounted.read(cx);
        if first_frame {
            mounted.update(cx, |m, _| *m = true);
        }
        let enter_tr = if first_frame && footer_present {
            Transition::new(Duration::ZERO)
        } else {
            motion::transition_base()
        };
        let presence = motion::sample_presence(
            (self.id.clone(), "rl-footer"),
            footer_present,
            enter_tr,
            motion::transition_exit(),
            window,
            cx,
        );

        if footer_count > 0 && presence.should_render() {
            let mut drawer = div()
                .w_full()
                .flex()
                .flex_col()
                .opacity(presence.progress)
                .child(
                    div()
                        .w_full()
                        .h(HAIRLINE_PX)
                        .bg(theme.divider_subtle)
                        .flex_shrink_0(),
                );
            for (ix, row) in self.footer_rows.into_iter().enumerate() {
                let is_last = ix + 1 == footer_count;
                drawer = drawer.child(row.in_card().divider(!is_last));
            }
            if motion::should_animate(cx) && presence.progress < 1.0 {
                card = card.child(MotionReveal::new(
                    (self.id, "rl-footer-reveal"),
                    presence.progress,
                    drawer.into_any_element(),
                ));
            } else {
                card = card.child(drawer);
            }
        }

        div().w_full().px(self.inset_x).child(card)
    }
}

type ThemeSelectCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// 2×2 theme selector card with a miniature Light/Dark workbench wireframe preview painted from
/// the target [`ColorThemeId`]'s own [`MonoTheme`] tokens (Sketch Page 05·01).
#[derive(IntoElement)]
pub struct ThemePreviewCard {
    id: ElementId,
    title: SharedString,
    default_badge: Option<(SharedString, SharedString)>,
    preview_theme_id: ColorThemeId,
    preview_dark: bool,
    checked: bool,
    show_preview: bool,
    position: Option<(usize, usize)>,
    focus_handle: Option<FocusHandle>,
    host_theme: MonoTheme,
    on_select: Option<ThemeSelectCallback>,
}

impl_debug_non_exhaustive!(ThemePreviewCard, id, title, preview_theme_id, checked);

impl ThemePreviewCard {
    pub fn new(
        id: impl Into<ElementId>,
        title: impl Into<SharedString>,
        preview_theme_id: ColorThemeId,
        host_theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            default_badge: None,
            preview_theme_id,
            preview_dark: host_theme.is_dark,
            checked: false,
            show_preview: true,
            position: None,
            focus_handle: None,
            host_theme,
            on_select: None,
        }
    }

    builder_setters! {
        checked: bool;
        preview_dark: bool;
        show_preview: bool;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
    }

    pub fn default_badge(
        mut self,
        badge_id: impl Into<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        self.default_badge = Some((badge_id.into(), label.into()));
        self
    }

    pub fn set_position(mut self, position: usize, size: usize) -> Self {
        self.position = Some((position, size));
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ThemePreviewCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let host = self.host_theme;
        let preview = MonoTheme::resolve(
            self.preview_theme_id,
            if self.preview_dark {
                rv_core::ThemePreference::Dark
            } else {
                rv_core::ThemePreference::Light
            },
            self.preview_dark,
        );
        let title = self.title;
        let checked = self.checked;
        let radio_ring = div()
            .size(metrics::ICON_SIZE_MD)
            .flex_shrink_0()
            .rounded_full()
            .bg(if checked {
                host.bg_elev
            } else {
                host.surface_field
            })
            .border(RADIO_RING_BORDER)
            .border_color(if checked {
                host.accent
            } else {
                host.input_border
            })
            .flex()
            .items_center()
            .justify_center()
            .when(checked, |ring| {
                ring.child(div().size(metrics::SPACE_8).rounded_full().bg(host.accent))
            });

        let header = div()
            .w_full()
            .min_h(metrics::CONTROL_H_XS)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .min_w_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(radio_ring)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(metrics::FONT_SIZE_SM)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(host.fg)
                            .child(title.clone().test_text(title.clone())),
                    ),
            )
            .when_some(self.default_badge, |row, (bid, blabel)| {
                row.child(StatusBadge::new(bid, blabel, BadgeVariant::Neutral, host))
            });

        let mut card = SelectableCard::new(self.id, host)
            .checked(checked)
            .radius(metrics::RADIUS_CARD)
            .accessibility_label(title)
            .w_full()
            .p(metrics::SPACE_12)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .child(header);

        if let Some((pos, total)) = self.position {
            card = card.set_position(pos, total);
        }
        if let Some(focus) = self.focus_handle {
            card = card.track_focus(&focus);
        }
        if let Some(on_select) = self.on_select {
            card = card.on_change(move |selected, window, cx| {
                if *selected {
                    on_select(window, cx);
                }
            });
        }

        if self.show_preview {
            let mini_stage = div()
                .w_full()
                .h(PREVIEW_CANVAS_H)
                .rounded(metrics::RADIUS_SM)
                .bg(preview.bg_canvas)
                .border_1()
                .border_color(preview.card_border)
                .p(metrics::SPACE_6)
                .flex_row_dir(cx)
                .gap(metrics::SPACE_6)
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .rounded(metrics::RADIUS_XS)
                        .bg(preview.bg)
                        .border_1()
                        .border_color(preview.card_border)
                        .p(metrics::SPACE_8)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .child(
                            div()
                                .w_full()
                                .h(PREVIEW_MAIN_BAR_H)
                                .rounded_full()
                                .bg(preview.accent_fill),
                        )
                        .child(
                            div()
                                .w_4_5()
                                .h(PREVIEW_SUB_BAR_H)
                                .rounded_full()
                                .bg(preview.fg),
                        )
                        .child(
                            div()
                                .w_3_5()
                                .h(PREVIEW_SUB_BAR_H)
                                .rounded_full()
                                .bg(preview.fg_3),
                        ),
                )
                .child(
                    div()
                        .w(PREVIEW_SIDE_W)
                        .h_full()
                        .rounded(metrics::RADIUS_XS)
                        .bg(preview.bg_elev)
                        .border_1()
                        .border_color(preview.card_border),
                );
            card = card.child(mini_stage);
        }

        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct SettingsLayoutHarness {
        theme: MonoTheme,
        selected: Rc<Cell<u8>>,
        theme_picked: Rc<Cell<bool>>,
    }

    impl Render for SettingsLayoutHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let selected = self.selected.clone();
            let picked = self.theme_picked.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_12)
                .child(
                    SettingsCard::new("sc-main", theme)
                        .field_row(FieldRow::new("row-1", "Row One", theme))
                        .field_row(FieldRow::new("row-2", "Row Two", theme))
                        .item(MetricStatRow::new(
                            "stats-row",
                            vec![
                                MetricStatCard::new("stat-1", "Files", "4", theme),
                                MetricStatCard::new("stat-2", "Size", "6.4 MB", theme),
                            ],
                        )),
                )
                .child(
                    RadioListCard::new(
                        "radio-card",
                        "radio-group",
                        "Seamless",
                        vec![
                            RadioListOption::new("opt-a", "Off", 0u8, self.selected.get() == 0),
                            RadioListOption::new("opt-b", "Gapless", 1u8, self.selected.get() == 1),
                        ],
                        theme,
                    )
                    .on_select(move |val, _, _| selected.set(val)),
                )
                .child(
                    ThemePreviewCard::new(
                        "theme-card",
                        "Archival Stone",
                        ColorThemeId::ArchivalStone,
                        theme,
                    )
                    .checked(true)
                    .default_badge("theme-default", "Default")
                    .on_select(move |_, _| picked.set(true)),
                )
        }
    }

    #[gpui_kit::test]
    fn settings_card_radio_list_and_theme_preview_render_and_select(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, false);
        let selected = Rc::new(Cell::new(0u8));
        let picked = Rc::new(Cell::new(false));
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(640.), px(640.))),
            |_, cx| {
                cx.new(|_| SettingsLayoutHarness {
                    theme,
                    selected: selected.clone(),
                    theme_picked: picked.clone(),
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("sc-main").visible());
            assert!(window.find("stat-1").visible());
            assert!(window.find("theme-card").visible());
            window.click("opt-b", cx);
            window.render_frame(cx);
        })
        .expect("verify settings layout components");
        assert_eq!(selected.get(), 1);
    }

    #[gpui_kit::test]
    fn settings_card_header_kv_copy_and_radio_footer_reveal(cx: &mut TestAppContext) {
        use crate::BadgeVariant;
        use gpui_kit::base::test_support::texts;

        struct CardExtras {
            theme: MonoTheme,
            footer_open: bool,
        }
        impl Render for CardExtras {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .child(
                        SettingsCard::new("sc-hdr", theme)
                            .header("Diagnostics", None)
                            .key_value_row(
                                KeyValueRow::new(
                                    "kv-path",
                                    "Library Path",
                                    "/Users/ada/Collections/Classical/Symphonies/Beethoven/Complete.flac",
                                    theme,
                                )
                                .middle_truncate(true)
                                .copyable(true)
                                .badge(StatusBadge::new("kv-ok", "Valid", BadgeVariant::Ok, theme)),
                            ),
                    )
                    .child(
                        RadioListCard::new(
                            "radio-ftr",
                            "radio-ftr-grp",
                            "Output",
                            vec![RadioListOption::new("rf-opt", "Custom", 0u8, true)],
                            theme,
                        )
                        .footer_open(self.footer_open)
                        .footer_row(FieldRow::new("rf-sub", "Buffer ms", theme)),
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
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(640.), px(420.))),
            |_, cx| {
                cx.new(|_| CardExtras {
                    theme,
                    footer_open: false,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(texts(window).iter().any(|t| t.text() == "Diagnostics"));
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.text().ends_with("/Complete.flac"))
            );
            assert!(window.try_find("rf-sub").is_none());
            window.click((ElementId::from("kv-path"), "copy"), cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("/Users/ada/Collections/Classical/Symphonies/Beethoven/Complete.flac")
        );

        entity.update(cx, |s, cx| {
            s.footer_open = true;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("rf-sub").visible());
        })
        .unwrap();
    }
}
