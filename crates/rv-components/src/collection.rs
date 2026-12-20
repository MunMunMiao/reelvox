//! Master-detail collection components for all 5 multi-item Settings pages (Sketch Page 05):
//!
//! - [`CollectionToolbar`] — single-row top bar with Primary text-only Add button, optional
//!   secondary button/segmented filter, standardized search input (`IconName::Search`), and
//!   optional refresh icon button (no harsh full-width bottom border).
//! - [`CollectionCard`] — inset rounded bordered card (`R10`, `24px` outer margin) framing
//!   [`EntityListRow`] items with `n - 1` internal dividers.
//! - [`EntityListRow`] — uniform 2-line row with optional [`IconTile`], inline title badge,
//!   optional [`StatusDot`](crate::StatusDot), single-line subtitle, click-safe trailing controls, and automatic
//!   RTL-aware disclosure chevron.
//! - [`DetailPageScaffold`] — Level-4 detail view layout (Row 1 ghost back link, Row 2 optional
//!   `IconTile` + title + inline badge/subtitle + trailing actions, Row 3 optional
//!   [`UnderlineTabs`], body [`ScrollArea`]).
//! - [`LoadingRow`] — centered loading spinner + muted status label.

use std::rc::Rc;

use gpui_kit::base::{
    A11yDisabledExt as _, LayoutDirection, LogicalStyledExt as _, TestSupportExt as _,
    TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, FontWeight, IntoElement, MouseButton,
    ParentElement, Pixels, Rems, RenderOnce, Role, ScrollHandle, SharedString, Styled, Window, div,
    px, rems,
};

use super::badges::StatusBadge;
use super::button::{MonoButton, MonoButtonVariant};
use super::chrome::{IconTile, IconTileSize, ScrollArea, ScrollAreaAxes};
use super::control_size::ControlSize;
use super::spinner::MonoSpinner;
use super::surface_card::SurfaceCard;
use super::tabs::{UnderlineTab, UnderlineTabs};
use rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::{MonoTheme, metrics};

const HAIRLINE_PX: Pixels = px(1.);
const ENTITY_ROW_MIN_H: Rems = rems(56.0 / rv_core::REM_BASE_PX);

type ClickCallback = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type TabSelectCallback = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Single-row Level-3 collection toolbar (Sketch Page 05 · 02 / 06 / 08 / 09 / 10).
///
/// Renders a vermilion `Primary` text-only add button on the leading edge (never with a `+` icon),
/// optional secondary actions or filter tabs beside it, and a right-aligned search/refresh cluster.
#[derive(IntoElement)]
pub struct CollectionToolbar {
    id: ElementId,
    add_id: ElementId,
    add_label: SharedString,
    add_disabled: bool,
    on_add: Option<ClickCallback>,
    leading_extras: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
    inset_x: Rems,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(CollectionToolbar, id, add_id, add_label);

impl CollectionToolbar {
    pub fn new(
        id: impl Into<ElementId>,
        add_id: impl Into<ElementId>,
        add_label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            add_id: add_id.into(),
            add_label: add_label.into(),
            add_disabled: false,
            on_add: None,
            leading_extras: Vec::new(),
            trailing: Vec::new(),
            inset_x: metrics::SPACE_24,
            theme,
        }
    }

    builder_setters! {
        add_disabled: bool;
        inset_x: Rems;
        opt_rc on_add: (&ClickEvent, &mut Window, &mut App);
    }

    /// Appends a secondary button or segmented filter next to the Primary add button.
    pub fn leading_extra(mut self, el: impl IntoElement) -> Self {
        self.leading_extras.push(el.into_any_element());
        self
    }

    /// Appends search input and/or refresh button on the logical trailing edge.
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

impl RenderOnce for CollectionToolbar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut add_btn = MonoButton::new(self.add_id, self.add_label)
            .variant(MonoButtonVariant::Primary)
            .size(ControlSize::Default)
            .build(&self.theme, cx)
            .disabled(self.add_disabled);
        if let Some(on_add) = self.on_add {
            add_btn = add_btn.on_click(move |ev, window, cx| on_add(ev, window, cx));
        }

        div()
            .id(self.id)
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(self.inset_x)
            .pt(metrics::SPACE_16)
            .pb(metrics::SPACE_12)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .flex_shrink_0()
                    .child(add_btn)
                    .children(self.leading_extras),
            )
            .when(!self.trailing.is_empty(), |bar| {
                bar.child(
                    div()
                        .min_w_0()
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_8)
                        .children(self.trailing),
                )
            })
    }
}

/// Inset rounded bordered container card framing [`EntityListRow`] rows with `n - 1` dividers.
#[derive(IntoElement)]
pub struct CollectionCard {
    id: ElementId,
    inset_x: Rems,
    rows: Vec<EntityListRow>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(CollectionCard, id);

impl CollectionCard {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            inset_x: metrics::SPACE_24,
            rows: Vec::new(),
            theme,
        }
    }

    builder_setters! {
        inset_x: Rems;
    }

    pub fn row(mut self, row: EntityListRow) -> Self {
        self.rows.push(row);
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = EntityListRow>) -> Self {
        self.rows.extend(rows);
        self
    }
}

impl RenderOnce for CollectionCard {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let count = self.rows.len();
        let mut card = SurfaceCard::stage(self.theme)
            .id(self.id)
            .rounded(metrics::RADIUS_CARD)
            .w_full()
            .overflow_hidden()
            .role(Role::List)
            .flex()
            .flex_col();
        for (ix, row) in self.rows.into_iter().enumerate() {
            card = card.child(row.divider(ix + 1 < count));
        }
        div()
            .w_full()
            .px(self.inset_x)
            .pb(metrics::SPACE_20)
            .child(card)
    }
}

/// Uniform 2-line master-list row for Level-3 Settings collections.
///
/// Places optional `title_badge` / `title_indicator` inline with the title (never stacking onto a
/// bloated 3rd line), protects trailing controls from triggering row click propagation, and paints
/// an automatic RTL-aware chevron on the trailing edge.
#[derive(IntoElement)]
pub struct EntityListRow {
    id: ElementId,
    icon: Option<IconName>,
    title: SharedString,
    title_badge: Option<StatusBadge>,
    title_indicator: Option<AnyElement>,
    subtitle: Option<SharedString>,
    trailing: Vec<AnyElement>,
    show_chevron: bool,
    selected: bool,
    disabled: bool,
    divider: bool,
    focus_handle: Option<FocusHandle>,
    on_click: Option<ClickCallback>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(EntityListRow, id, title, selected, disabled);

impl EntityListRow {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            icon: None,
            title: title.into(),
            title_badge: None,
            title_indicator: None,
            subtitle: None,
            trailing: Vec::new(),
            show_chevron: true,
            selected: false,
            disabled: false,
            divider: true,
            focus_handle: None,
            on_click: None,
            theme,
        }
    }

    builder_setters! {
        opt icon: IconName;
        opt title_badge: StatusBadge;
        opt_el title_indicator;
        opt_into subtitle: SharedString;
        show_chevron: bool;
        selected: bool;
        disabled: bool;
        divider: bool;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        opt_rc on_click: (&ClickEvent, &mut Window, &mut App);
    }

    /// Appends a trailing status badge, switch, or icon action before the disclosure chevron.
    pub fn trailing(mut self, el: impl IntoElement) -> Self {
        self.trailing.push(el.into_any_element());
        self
    }
}

impl RenderOnce for EntityListRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let rtl = LayoutDirection::global(cx).is_rtl();
        let chevron = if rtl {
            IconName::ChevronLeft
        } else {
            IconName::ChevronRight
        };
        let title = self.title;
        let disabled = self.disabled;
        let clickable = !disabled && self.on_click.is_some();
        let wants_focus = !disabled && (clickable || self.focus_handle.is_some());
        let focus_handle = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "row-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });
        let focused = wants_focus && focus_handle.is_focused(window);

        let title_row = div()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_MD)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if disabled { theme.fg_3 } else { theme.fg })
                    .child(title.clone().test_text(title.clone())),
            )
            .when_some(self.title_badge, |row, badge| row.child(badge))
            .when_some(self.title_indicator, |row, dot| row.child(dot));

        let text_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_2)
            .child(title_row)
            .when_some(self.subtitle, |col, sub| {
                col.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(if disabled { theme.fg_3 } else { theme.fg_2 })
                        .text_start(cx)
                        .child(sub.clone().test_text(sub)),
                )
            });

        let mut trailing_box = div()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8);
        if !self.trailing.is_empty() {
            trailing_box = trailing_box.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.trailing),
            );
        }
        if self.show_chevron {
            trailing_box = trailing_box.child(Icon::new(chevron).small().text_color(theme.fg_3));
        }

        let mut row = div()
            .id(self.id)
            .test_support()
            .when(wants_focus, |el| {
                el.track_focus(&focus_handle.tab_stop(!disabled))
            })
            .w_full()
            .min_h(ENTITY_ROW_MIN_H)
            .px(metrics::SPACE_14)
            .py(metrics::SPACE_10)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_12)
            .role(Role::ListItem)
            .aria_label(title)
            .bg(if self.selected {
                theme.bg_sel
            } else {
                gpui_kit::transparent_black()
            })
            .when(self.divider, |el| {
                el.border_b(HAIRLINE_PX).border_color(theme.divider_subtle)
            })
            .when(focused && window.last_input_was_keyboard(), |el| {
                el.border(FOCUS_VISIBLE_RING_PX).border_color(theme.focus)
            })
            .when(clickable, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(theme.surface_menu_hover))
            })
            .when(disabled, |el| el.opacity(0.55).cursor_default())
            .when_some(self.icon, |el, icon| {
                el.child(IconTile::new(icon, theme).size(IconTileSize::Md))
            })
            .child(text_col)
            .child(trailing_box);

        if clickable && let Some(on_click) = self.on_click {
            row = row.on_click(move |ev, window, cx| on_click(ev, window, cx));
        }
        row.a11y_disabled(disabled)
    }
}

/// Level-4 detail view scaffold matching Sketch Page 05 · 02 / 06 / 08 / 09 / 10 / 11:
/// - Row 1: Ghost `← 返回…` button (RTL-mirrored arrow)
/// - Row 2: Optional `IconTile` + Title (`16px` SemiBold) + optional badge/subtitle on left,
///   trailing action buttons & switches on right
/// - Row 3 (optional): [`UnderlineTabs`] with optional trailing filter/refresh slot
/// - Body: [`ScrollArea`] with uniform `24px` horizontal padding.
#[derive(IntoElement)]
pub struct DetailPageScaffold {
    id: ElementId,
    back_id: ElementId,
    back_label: SharedString,
    on_back: Option<ClickCallback>,
    icon: Option<IconName>,
    title: SharedString,
    title_badge: Option<StatusBadge>,
    subtitle: Option<SharedString>,
    subtitle_badge: Option<StatusBadge>,
    header_actions: Vec<AnyElement>,
    tabs_id: Option<ElementId>,
    tabs: Vec<UnderlineTab>,
    selected_tab: usize,
    on_select_tab: Option<TabSelectCallback>,
    tabs_trailing: Vec<AnyElement>,
    scroll_id: ElementId,
    scroll_handle: ScrollHandle,
    scroll_axes: ScrollAreaAxes,
    body: Vec<AnyElement>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(DetailPageScaffold, id, title);

impl DetailPageScaffold {
    pub fn new(
        id: impl Into<ElementId>,
        back_id: impl Into<ElementId>,
        back_label: impl Into<SharedString>,
        title: impl Into<SharedString>,
        scroll_id: impl Into<ElementId>,
        scroll_handle: ScrollHandle,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            back_id: back_id.into(),
            back_label: back_label.into(),
            on_back: None,
            icon: None,
            title: title.into(),
            title_badge: None,
            subtitle: None,
            subtitle_badge: None,
            header_actions: Vec::new(),
            tabs_id: None,
            tabs: Vec::new(),
            selected_tab: 0,
            on_select_tab: None,
            tabs_trailing: Vec::new(),
            scroll_id: scroll_id.into(),
            scroll_handle,
            scroll_axes: ScrollAreaAxes::Vertical,
            body: Vec::new(),
            theme,
        }
    }

    builder_setters! {
        opt icon: IconName;
        opt title_badge: StatusBadge;
        opt_into subtitle: SharedString;
        opt subtitle_badge: StatusBadge;
        scroll_axes: ScrollAreaAxes;
        opt_rc on_back: (&ClickEvent, &mut Window, &mut App);
    }

    pub fn header_action(mut self, el: impl IntoElement) -> Self {
        self.header_actions.push(el.into_any_element());
        self
    }

    pub fn tabs(
        mut self,
        tabs_id: impl Into<ElementId>,
        tabs: Vec<UnderlineTab>,
        selected_tab: usize,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.tabs_id = Some(tabs_id.into());
        self.tabs = tabs;
        self.selected_tab = selected_tab;
        self.on_select_tab = Some(Rc::new(on_select));
        self
    }

    pub fn tabs_trailing(mut self, el: impl IntoElement) -> Self {
        self.tabs_trailing.push(el.into_any_element());
        self
    }

    pub fn body_child(mut self, el: impl IntoElement) -> Self {
        self.body.push(el.into_any_element());
        self
    }
}

impl RenderOnce for DetailPageScaffold {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let rtl = LayoutDirection::global(cx).is_rtl();
        let back_icon = if rtl {
            IconName::ArrowRight
        } else {
            IconName::ArrowLeft
        };
        let mut back_btn = MonoButton::new(self.back_id, self.back_label)
            .icon(back_icon)
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(&theme, cx);
        if let Some(on_back) = self.on_back {
            back_btn = back_btn.on_click(move |ev, window, cx| on_back(ev, window, cx));
        }

        let title = self.title;
        let title_row = div()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_8)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::FONT_SIZE_XL)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .child(title.clone().test_text(title)),
            )
            .when_some(self.title_badge, |row, badge| row.child(badge));

        let heading_left = div()
            .flex_1()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_10)
            .when_some(self.icon, |row, icon| {
                row.child(IconTile::new(icon, theme).size(IconTileSize::Md))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_2)
                    .child(title_row)
                    .when(
                        self.subtitle.is_some() || self.subtitle_badge.is_some(),
                        |col| {
                            col.child(
                                div()
                                    .min_w_0()
                                    .flex_row_dir(cx)
                                    .items_center()
                                    .gap(metrics::SPACE_6)
                                    .when_some(self.subtitle, |row, sub| {
                                        row.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(metrics::FONT_SIZE_XS)
                                                .text_color(theme.fg_2)
                                                .text_start(cx)
                                                .child(sub.clone().test_text(sub)),
                                        )
                                    })
                                    .when_some(self.subtitle_badge, |row, badge| row.child(badge)),
                            )
                        },
                    ),
            );

        let header = div()
            .w_full()
            .flex_shrink_0()
            .px(metrics::SPACE_24)
            .pt(metrics::SPACE_12)
            .pb(metrics::SPACE_8)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_8)
            .child(div().flex_row_dir(cx).items_center().child(back_btn))
            .child(
                div()
                    .w_full()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_12)
                    .child(heading_left)
                    .when(!self.header_actions.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_8)
                                .children(self.header_actions),
                        )
                    }),
            );

        let tabs_row = if let Some(tabs_id) = self.tabs_id
            && !self.tabs.is_empty()
        {
            let mut utabs = UnderlineTabs::new(tabs_id, theme)
                .tabs(self.tabs)
                .selected_index(self.selected_tab);
            if let Some(on_sel) = self.on_select_tab {
                utabs = utabs.on_select(move |ix, window, cx| on_sel(ix, window, cx));
            }
            Some(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(metrics::SPACE_24)
                    .border_b(HAIRLINE_PX)
                    .border_color(theme.divider_subtle)
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_12)
                    .child(utabs)
                    .when(!self.tabs_trailing.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_8)
                                .pb(metrics::SPACE_4)
                                .children(self.tabs_trailing),
                        )
                    }),
            )
        } else {
            None
        };

        div()
            .id(self.id)
            .test_support()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(tabs_row)
            .child(
                ScrollArea::new(self.scroll_id, self.scroll_handle)
                    .axes(self.scroll_axes)
                    .px(metrics::SPACE_24)
                    .py(metrics::SPACE_16)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_16)
                            .children(self.body),
                    ),
            )
    }
}

/// Centered loading indicator row for asynchronous Settings collections.
#[derive(Debug, IntoElement)]
pub struct LoadingRow {
    id: ElementId,
    label: SharedString,
    theme: MonoTheme,
}

impl LoadingRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            theme,
        }
    }
}

impl RenderOnce for LoadingRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let label = self.label;
        div()
            .id(self.id.clone())
            .test_support()
            .w_full()
            .py(metrics::SPACE_24)
            .flex_row_dir(cx)
            .items_center()
            .justify_center()
            .gap(metrics::SPACE_8)
            .text_size(metrics::FONT_SIZE_SM)
            .text_color(self.theme.fg_3)
            .child(MonoSpinner::new((self.id, "spinner")).small())
            .child(label.clone().test_text(label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BadgeVariant, StatusDot};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct CollectionHarness {
        theme: MonoTheme,
        clicked: Rc<Cell<usize>>,
        trailing_clicked: Rc<Cell<usize>>,
        scroll: ScrollHandle,
    }

    impl Render for CollectionHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = self.theme;
            let clicked = self.clicked.clone();
            let trailing_clicked = self.trailing_clicked.clone();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(CollectionToolbar::new(
                    "col-bar",
                    "col-add",
                    "Add Preset",
                    theme,
                ))
                .child(
                    CollectionCard::new("col-card", theme).row(
                        EntityListRow::new("row-1", "Standard Preset", theme)
                            .icon(IconName::Columns3)
                            .title_badge(StatusBadge::new(
                                "badge-def",
                                "Default",
                                BadgeVariant::Neutral,
                                theme,
                            ))
                            .title_indicator(StatusDot::new("row-dot", theme.ok))
                            .subtitle("Cover · Title · Artist · Album")
                            .trailing(
                                MonoButton::new("row-action", "Ping")
                                    .variant(MonoButtonVariant::Secondary)
                                    .size(ControlSize::Compact)
                                    .build(&theme, cx)
                                    .on_click(move |_, _, _| {
                                        trailing_clicked.set(trailing_clicked.get() + 1)
                                    }),
                            )
                            .on_click(move |_, _, _| clicked.set(clicked.get() + 1)),
                    ),
                )
                .child(
                    DetailPageScaffold::new(
                        "detail-root",
                        "detail-back",
                        "Back",
                        "Detail Title",
                        "detail-scroll",
                        self.scroll.clone(),
                        theme,
                    )
                    .body_child(LoadingRow::new(
                        "load-row",
                        "Loading...",
                        theme,
                    )),
                )
        }
    }

    #[gpui_kit::test]
    fn collection_row_isolates_trailing_clicks_and_mirrors_in_rtl(cx: &mut TestAppContext) {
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
            let clicked = Rc::new(Cell::new(0usize));
            let trailing_clicked = Rc::new(Cell::new(0usize));
            let (window, _) = rv_ui_kit::test_support::open_test_window(
                cx,
                Some(size(px(640.), px(520.))),
                |_, cx| {
                    cx.new(|_| CollectionHarness {
                        theme,
                        clicked: clicked.clone(),
                        trailing_clicked: trailing_clicked.clone(),
                        scroll: ScrollHandle::new(),
                    })
                },
            );
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.find("col-add").visible());
                assert!(window.find("row-dot").visible());
                assert!(window.find("detail-back").visible());
                window.click("row-action", cx);
                window.render_frame(cx);
            })
            .expect("verify collection controls");
            assert_eq!(trailing_clicked.get(), 1);
            assert_eq!(clicked.get(), 0, "trailing click must not activate row");
        }
    }
}
