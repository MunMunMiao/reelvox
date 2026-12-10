//! [`BlockSettingsPopover`]: unified block/pane `⚙` settings overlay with in-place drill-down.
//!
//! Replaces legacy per-plugin popovers and nested `compact_select_end` dropdowns across every
//! configurable canvas block (`library`, `lyrics`, `peak-meter`, `spectrum`, `oscilloscope`,
//! `spectrogram`). Key guarantees:
//! - Owns the `⚙` [`MonoButton::icon_only`] trigger and passes it directly into
//!   [`AnchoredPopover::trigger`], so clicking `⚙` cleanly toggles open/closed with zero reopen
//!   flicker and anchors directly to the trigger button (mirroring automatically in RTL).
//! - Scales strictly in `Rems` (`21.5rem` wide, up to `47.5rem` tall and dynamically clamped to
//!   viewport room by [`AnchoredPopover`]) across all 4 `UiFontSize` steps (`14 / 16 / 18 / 20 px`).
//! - Matches the shell menu/picker primitive scale (`CONTROL_H_MD` 28 px interactive rows,
//!   `FONT_SIZE_MD` 13 px sheet titles, `FONT_SIZE_SM` 12 px item labels, `FONT_SIZE_XS` 11 px
//!   section headings/hints, `MonoButtonSize::Sm` segmented controls, default `MonoSwitch`,
//!   `MonoCheckbox::small()`, `p(SPACE_6)` / `gap(SPACE_2)` body rhythm).
//! - Keeps header and optional footer sticky while only the inner body scrolls.
//! - Zero popup-in-popup nesting: short 2–4 option enums use [`super::MonoSegmentedTabs`] (SM),
//!   booleans use [`super::MonoSwitch`], multi-select lists use 2-column [`super::MonoCheckbox`] grids,
//!   numeric nudges use compact [`MonoButton`] steppers, and long/swatch enums push an in-place
//!   drill-down sub-page (`‹ Back` + full-width option rows) inside the same popover card.
//! - `Escape` pops an active drill sub-page back to root first, and closes the popover (restoring
//!   focus to `⚙`) on a second press.

mod rows;
#[cfg(test)]
mod tests;

use std::fmt;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnimationExt as _, AnyElement, App, ElementId, FocusHandle, FontWeight, Hsla, IntoElement,
    MouseButton, Rems, RenderOnce, SharedString, Window, div, px, rems,
};

use super::anchored_popover::{AnchoredPopover, PopoverAlign};
use super::button::{MonoButton, MonoButtonSize, MonoButtonVariant};
use crate::motion;
use crate::theme::{MonoTheme, metrics, rgba_to_hsla};

/// Popover width (`344 px` at `16 px` root), scaling proportionally with `UiFontSize`.
pub const BLOCK_SETTINGS_W: Rems = rems(344. / rv_core::REM_BASE_PX);
/// Maximum popover height (`760 px` at `16 px` root) before clamping to viewport room.
pub const BLOCK_SETTINGS_MAX_H: Rems = rems(760. / rv_core::REM_BASE_PX);

pub(crate) type OpenChangeHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub(crate) type ActionHandler = Rc<dyn Fn(&mut Window, &mut App)>;
pub(crate) type BoolHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub(crate) type IndexHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Horizontal multi-stop color preview strip for palette options inside [`BlockSettingsRow::Drill`].
#[derive(Clone, Debug, PartialEq)]
pub struct BlockSettingsSwatch {
    pub(crate) stops: Vec<Hsla>,
}

impl BlockSettingsSwatch {
    pub fn from_stops(stops: impl IntoIterator<Item = Hsla>) -> Self {
        Self {
            stops: stops.into_iter().collect(),
        }
    }

    pub fn from_rgba_stops(stops: &[rv_core::RgbaColor]) -> Self {
        Self {
            stops: stops.iter().copied().map(rgba_to_hsla).collect(),
        }
    }
}

/// One segment inside [`BlockSettingsRow::Segmented`].
pub struct BlockSettingsSegment {
    pub id: ElementId,
    pub label: SharedString,
    pub aria_label: Option<SharedString>,
}

impl fmt::Debug for BlockSettingsSegment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockSettingsSegment")
            .field("id", &self.id)
            .field("label", &self.label)
            .finish()
    }
}

impl BlockSettingsSegment {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
        }
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }
}

/// One selectable option inside a [`BlockSettingsRow::Drill`] sub-page.
pub struct BlockSettingsOption {
    pub id: ElementId,
    pub label: SharedString,
    pub swatch: Option<BlockSettingsSwatch>,
    pub selected: bool,
    pub disabled: bool,
    pub on_select: ActionHandler,
}

impl fmt::Debug for BlockSettingsOption {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockSettingsOption")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("selected", &self.selected)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl BlockSettingsOption {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: bool,
        on_select: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            swatch: None,
            selected,
            disabled: false,
            on_select: Rc::new(on_select),
        }
    }

    pub fn swatch(mut self, swatch: impl Into<Option<BlockSettingsSwatch>>) -> Self {
        self.swatch = swatch.into();
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// One toggleable checkbox item inside [`BlockSettingsRow::ChecklistGrid`].
pub struct BlockSettingsCheckItem {
    pub id: ElementId,
    pub label: SharedString,
    pub checked: bool,
    pub disabled: bool,
    pub tooltip: Option<SharedString>,
    pub on_toggle: BoolHandler,
}

impl fmt::Debug for BlockSettingsCheckItem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockSettingsCheckItem")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("checked", &self.checked)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl BlockSettingsCheckItem {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            tooltip: None,
            on_toggle: Rc::new(on_toggle),
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<Option<SharedString>>) -> Self {
        self.tooltip = tooltip.into();
        self
    }
}

/// Optional sticky footer action rendered below the scrollable body on the root view.
pub struct BlockSettingsFooterAction {
    pub id: ElementId,
    pub icon: IconName,
    pub label: SharedString,
    pub disabled: bool,
    pub close_on_click: bool,
    pub on_click: ActionHandler,
}

impl fmt::Debug for BlockSettingsFooterAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockSettingsFooterAction")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("disabled", &self.disabled)
            .field("close_on_click", &self.close_on_click)
            .finish_non_exhaustive()
    }
}

impl BlockSettingsFooterAction {
    pub fn new(
        id: impl Into<ElementId>,
        icon: IconName,
        label: impl Into<SharedString>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            label: label.into(),
            disabled: false,
            close_on_click: true,
            on_click: Rc::new(on_click),
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn close_on_click(mut self, close: bool) -> Self {
        self.close_on_click = close;
        self
    }
}

/// Declarative control row inside a [`BlockSettingsSection`].
pub enum BlockSettingsRow {
    /// Segmented control ([`super::MonoSegmentedTabs`], XS), either stacked full-width or compact
    /// single-line inline (`inline = true`, best for short numeric options).
    Segmented {
        id: ElementId,
        label: SharedString,
        segments: Vec<BlockSettingsSegment>,
        selected_index: usize,
        inline: bool,
        hint: Option<SharedString>,
        on_select: IndexHandler,
    },
    /// Label + small [`super::MonoSwitch`]; never closes the popover on toggle.
    Switch {
        id: ElementId,
        label: SharedString,
        checked: bool,
        disabled: bool,
        on_change: BoolHandler,
    },
    /// Interactive row pushing an in-place sub-page with full-width [`BlockSettingsOption`] list.
    Drill {
        id: ElementId,
        subpage_key: SharedString,
        label: SharedString,
        current_value: SharedString,
        current_swatch: Option<BlockSettingsSwatch>,
        options: Vec<BlockSettingsOption>,
    },
    /// Label + compact `[ - ] value [ + ]` XS ghost stepper.
    Stepper {
        label: SharedString,
        value_text: SharedString,
        minus_id: ElementId,
        minus_label: SharedString,
        minus_disabled: bool,
        on_minus: ActionHandler,
        plus_id: ElementId,
        plus_label: SharedString,
        plus_disabled: bool,
        on_plus: ActionHandler,
    },
    /// 1- or 2-column [`super::MonoCheckbox`] multi-select grid; never closes on toggle.
    ChecklistGrid {
        columns: u8,
        items: Vec<BlockSettingsCheckItem>,
    },
}

impl fmt::Debug for BlockSettingsRow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Segmented { id, label, .. } => formatter
                .debug_struct("Segmented")
                .field("id", id)
                .field("label", label)
                .finish_non_exhaustive(),
            Self::Switch {
                id, label, checked, ..
            } => formatter
                .debug_struct("Switch")
                .field("id", id)
                .field("label", label)
                .field("checked", checked)
                .finish_non_exhaustive(),
            Self::Drill {
                id,
                subpage_key,
                label,
                ..
            } => formatter
                .debug_struct("Drill")
                .field("id", id)
                .field("subpage_key", subpage_key)
                .field("label", label)
                .finish_non_exhaustive(),
            Self::Stepper {
                label, value_text, ..
            } => formatter
                .debug_struct("Stepper")
                .field("label", label)
                .field("value_text", value_text)
                .finish_non_exhaustive(),
            Self::ChecklistGrid { columns, items } => formatter
                .debug_struct("ChecklistGrid")
                .field("columns", columns)
                .field("item_count", &items.len())
                .finish(),
        }
    }
}

impl BlockSettingsRow {
    pub fn segmented(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        segments: Vec<BlockSettingsSegment>,
        selected_index: usize,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Segmented {
            id: id.into(),
            label: label.into(),
            segments,
            selected_index,
            inline: false,
            hint: None,
            on_select: Rc::new(on_select),
        }
    }

    /// Compact single-line segmented row (`label` at start, shrink-wrapped XS tabs at end).
    /// Reserve for short numeric/unit options (e.g. `1× / 2× / 4×`, `1024 / 2048 / 4096 / 8192`,
    /// `0 dB / -12 dB`) whose segment labels stay narrow across all 10 locales.
    pub fn segmented_inline(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        segments: Vec<BlockSettingsSegment>,
        selected_index: usize,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Segmented {
            id: id.into(),
            label: label.into(),
            segments,
            selected_index,
            inline: true,
            hint: None,
            on_select: Rc::new(on_select),
        }
    }

    pub fn segmented_with_hint(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        segments: Vec<BlockSettingsSegment>,
        selected_index: usize,
        hint: impl Into<SharedString>,
        on_select: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Segmented {
            id: id.into(),
            label: label.into(),
            segments,
            selected_index,
            inline: false,
            hint: Some(hint.into()),
            on_select: Rc::new(on_select),
        }
    }

    pub fn switch(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        on_change: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Switch {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            on_change: Rc::new(on_change),
        }
    }

    pub fn drill(
        id: impl Into<ElementId>,
        subpage_key: impl Into<SharedString>,
        label: impl Into<SharedString>,
        current_value: impl Into<SharedString>,
        current_swatch: Option<BlockSettingsSwatch>,
        options: Vec<BlockSettingsOption>,
    ) -> Self {
        Self::Drill {
            id: id.into(),
            subpage_key: subpage_key.into(),
            label: label.into(),
            current_value: current_value.into(),
            current_swatch,
            options,
        }
    }

    pub fn stepper(
        label: impl Into<SharedString>,
        value_text: impl Into<SharedString>,
        minus_id: impl Into<ElementId>,
        minus_label: impl Into<SharedString>,
        on_minus: impl Fn(&mut Window, &mut App) + 'static,
        plus_id: impl Into<ElementId>,
        plus_label: impl Into<SharedString>,
        on_plus: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self::Stepper {
            label: label.into(),
            value_text: value_text.into(),
            minus_id: minus_id.into(),
            minus_label: minus_label.into(),
            minus_disabled: false,
            on_minus: Rc::new(on_minus),
            plus_id: plus_id.into(),
            plus_label: plus_label.into(),
            plus_disabled: false,
            on_plus: Rc::new(on_plus),
        }
    }

    pub fn checklist_grid(columns: u8, items: Vec<BlockSettingsCheckItem>) -> Self {
        Self::ChecklistGrid {
            columns: columns.clamp(1, 2),
            items,
        }
    }
}

/// Grouped section inside a [`BlockSettingsPopover`] root view.
#[derive(Debug)]
pub struct BlockSettingsSection {
    pub label: Option<SharedString>,
    pub badge: Option<SharedString>,
    pub rows: Vec<BlockSettingsRow>,
}

impl BlockSettingsSection {
    pub fn new(label: Option<impl Into<SharedString>>) -> Self {
        Self {
            label: label.map(Into::into),
            badge: None,
            rows: Vec::new(),
        }
    }

    pub fn titled(label: impl Into<SharedString>) -> Self {
        Self {
            label: Some(label.into()),
            badge: None,
            rows: Vec::new(),
        }
    }

    pub fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        self.badge = Some(badge.into());
        self
    }

    pub fn row(mut self, row: BlockSettingsRow) -> Self {
        self.rows.push(row);
        self
    }

    pub fn rows(mut self, rows: impl IntoIterator<Item = BlockSettingsRow>) -> Self {
        self.rows.extend(rows);
        self
    }
}

struct ResetAction {
    id: ElementId,
    label: SharedString,
    on_reset: ActionHandler,
}

#[derive(Default)]
pub(crate) struct BlockSettingsDrillState {
    pub(crate) active_subpage: Option<SharedString>,
    pub(crate) was_open: bool,
    pub(crate) focus_handle: Option<FocusHandle>,
}

/// Unified `⚙` block settings trigger + anchored popover with sticky chrome & inline drill-down.
#[derive(IntoElement)]
pub struct BlockSettingsPopover {
    popover_id: ElementId,
    trigger_id: ElementId,
    trigger_label: SharedString,
    title: SharedString,
    back_label: SharedString,
    theme: MonoTheme,
    open: bool,
    reset: Option<ResetAction>,
    footer_action: Option<BlockSettingsFooterAction>,
    on_open_change: Option<OpenChangeHandler>,
    sections: Vec<BlockSettingsSection>,
}

impl fmt::Debug for BlockSettingsPopover {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BlockSettingsPopover")
            .field("popover_id", &self.popover_id)
            .field("trigger_id", &self.trigger_id)
            .field("open", &self.open)
            .field("sections", &self.sections.len())
            .finish_non_exhaustive()
    }
}

impl BlockSettingsPopover {
    pub fn new(
        popover_id: impl Into<ElementId>,
        trigger_id: impl Into<ElementId>,
        trigger_label: impl Into<SharedString>,
        title: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            popover_id: popover_id.into(),
            trigger_id: trigger_id.into(),
            trigger_label: trigger_label.into(),
            title: title.into(),
            back_label: SharedString::from("Back"),
            theme,
            open: false,
            reset: None,
            footer_action: None,
            on_open_change: None,
            sections: Vec::new(),
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn back_label(mut self, label: impl Into<SharedString>) -> Self {
        self.back_label = label.into();
        self
    }

    pub fn reset(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_reset: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.reset = Some(ResetAction {
            id: id.into(),
            label: label.into(),
            on_reset: Rc::new(on_reset),
        });
        self
    }

    pub fn footer_action(mut self, action: BlockSettingsFooterAction) -> Self {
        self.footer_action = Some(action);
        self
    }

    pub fn on_open_change(
        mut self,
        handler: impl Fn(bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_change = Some(Rc::new(handler));
        self
    }

    pub fn section(mut self, section: BlockSettingsSection) -> Self {
        self.sections.push(section);
        self
    }

    pub fn sections(mut self, sections: impl IntoIterator<Item = BlockSettingsSection>) -> Self {
        self.sections.extend(sections);
        self
    }
}

impl RenderOnce for BlockSettingsPopover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let open = self.open;
        let rtl = LayoutDirection::global(cx).is_rtl();
        let parent_view_id = window.current_view();
        let on_open_change = self.on_open_change;

        let drill_state = window.use_keyed_state(
            SharedString::from(format!("block-settings-drill:{:?}", self.popover_id)),
            cx,
            |_, cx| BlockSettingsDrillState {
                active_subpage: None,
                was_open: false,
                focus_handle: Some(cx.focus_handle()),
            },
        );

        let (active_key, popover_focus) = drill_state.update(cx, |state, cx| {
            if !open || (!state.was_open && open) {
                state.active_subpage = None;
            }
            state.was_open = open;
            let focus = state
                .focus_handle
                .get_or_insert_with(|| cx.focus_handle())
                .clone();
            (state.active_subpage.clone(), focus)
        });

        let trigger = {
            let on_open_change = on_open_change.clone();
            let drill_state = drill_state.clone();
            MonoButton::icon_only(self.trigger_id, IconName::Settings, self.trigger_label)
                .size(MonoButtonSize::Xs)
                .active_toggle(open)
                .build_base(&theme)
                .aria_expanded(open)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    let next = !open;
                    if !next {
                        drill_state.update(cx, |state, _| state.active_subpage = None);
                    }
                    if let Some(handler) = &on_open_change {
                        handler(next, window, cx);
                    }
                })
        };

        let mut popover = AnchoredPopover::new(self.popover_id.clone(), theme)
            .open(open)
            .trigger(trigger)
            .align(PopoverAlign::End)
            .w(BLOCK_SETTINGS_W)
            .max_height(BLOCK_SETTINGS_MAX_H.to_pixels(window.rem_size()))
            .scrollable(false)
            .overflow_hidden()
            .p(metrics::SPACE_0)
            .gap(metrics::SPACE_0)
            .focus_handle(popover_focus.clone());

        if !open {
            return popover;
        }

        // Resolve active drill sub-page; if stale (e.g. compare tracks removed while open), fall
        // back to the root view so the user never sees an empty sheet.
        let mut active_drill: Option<(SharedString, Vec<BlockSettingsOption>)> = None;
        let mut sections = self.sections;
        if let Some(ref key) = active_key {
            'search: for section in &mut sections {
                for row in &mut section.rows {
                    if let BlockSettingsRow::Drill {
                        subpage_key,
                        label,
                        options,
                        ..
                    } = row
                        && subpage_key == key
                    {
                        active_drill = Some((label.clone(), std::mem::take(options)));
                        break 'search;
                    }
                }
            }
            if active_drill.is_none() {
                drill_state.update(cx, |state, _| state.active_subpage = None);
            }
        }

        let in_subpage = active_drill.is_some();

        let close_drill = drill_state.clone();
        let close_handler = on_open_change.clone();
        popover = popover
            .close_on_escape(!in_subpage)
            .on_close(move |window, cx| {
                close_drill.update(cx, |state, _| state.active_subpage = None);
                if let Some(handler) = &close_handler {
                    handler(false, window, cx);
                }
            });

        if in_subpage {
            let esc_drill = drill_state.clone();
            let esc_focus = popover_focus.clone();
            popover = popover.on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    esc_drill.update(cx, |state, _| state.active_subpage = None);
                    esc_focus.focus(window, cx);
                    cx.notify(parent_view_id);
                    cx.stop_propagation();
                }
            });
        }

        let body_id = SharedString::from(format!("{:?}-body", self.popover_id));

        if let Some((subpage_title, options)) = active_drill {
            let back_icon = if rtl {
                IconName::ChevronRight
            } else {
                IconName::ChevronLeft
            };
            let back_id = SharedString::from(format!("{:?}-back", self.popover_id));
            let back_drill = drill_state.clone();
            let back_focus = popover_focus.clone();
            let header = div()
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_6)
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_8)
                .border_b(px(1.))
                .border_color(theme.border)
                .child(
                    MonoButton::icon_only(back_id, back_icon, self.back_label)
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Sm)
                        .build(&theme, cx)
                        .on_click(move |_, window, cx| {
                            back_drill.update(cx, |state, _| state.active_subpage = None);
                            back_focus.focus(window, cx);
                            cx.notify(parent_view_id);
                        }),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_MD)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.fg)
                        .text_start(cx)
                        .child(subpage_title.clone().test_text(subpage_title)),
                );

            let option_rows: Vec<AnyElement> = options
                .into_iter()
                .map(|option| {
                    rows::render_drill_option(
                        option,
                        drill_state.clone(),
                        popover_focus.clone(),
                        parent_view_id,
                        theme,
                        cx,
                    )
                })
                .collect();

            let subpage_list = div()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_2)
                .children(option_rows);
            let subpage_content: AnyElement = if motion::should_animate(cx) {
                let slide_sign = if rtl { -1.0 } else { 1.0 };
                subpage_list
                    .with_animation(
                        (self.popover_id.clone(), "block-settings-subpage-enter"),
                        motion::enter_animation(motion::dur_snap(), rv_core::EASE_SNAP),
                        move |el, delta| {
                            let travel = metrics::MOTION_SLIDE_SM * (1.0 - delta) * slide_sign;
                            el.opacity(delta).ml(travel)
                        },
                    )
                    .into_any_element()
            } else {
                subpage_list.into_any_element()
            };

            let body = div()
                .id(body_id)
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .p(metrics::SPACE_6)
                .child(subpage_content);

            return popover.child(header).child(body);
        }

        // Root view: sticky header + scrollable grouped sections + optional sticky footer.
        let header = div()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .px(metrics::SPACE_12)
            .py(metrics::SPACE_8)
            .border_b(px(1.))
            .border_color(theme.border)
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(metrics::FONT_SIZE_MD)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg)
                    .text_start(cx)
                    .child(self.title.clone().test_text(self.title)),
            )
            .when_some(self.reset, |this, reset| {
                this.child(
                    MonoButton::icon_only(reset.id, IconName::RotateCcw, reset.label)
                        .variant(MonoButtonVariant::Ghost)
                        .size(MonoButtonSize::Sm)
                        .tooltip(true)
                        .build(&theme, cx)
                        .on_click(move |_, window, cx| (reset.on_reset)(window, cx)),
                )
            });

        let mut body_children: Vec<AnyElement> = Vec::new();
        for (section_ix, section) in sections.into_iter().enumerate() {
            if section_ix > 0 {
                body_children.push(
                    div()
                        .h(px(1.))
                        .flex_shrink_0()
                        .my(metrics::SPACE_4)
                        .bg(theme.divider_subtle)
                        .into_any_element(),
                );
            }
            if section.label.is_some() || section.badge.is_some() {
                body_children.push(rows::render_section_header(
                    section.label,
                    section.badge,
                    theme,
                    cx,
                ));
            }
            for row in section.rows {
                body_children.push(rows::render_row(
                    row,
                    drill_state.clone(),
                    popover_focus.clone(),
                    parent_view_id,
                    rtl,
                    theme,
                    cx,
                ));
            }
        }

        let body = div()
            .id(body_id)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p(metrics::SPACE_6)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_2)
                    .children(body_children),
            );

        popover = popover.child(header).child(body);

        if let Some(footer_action) = self.footer_action {
            let footer =
                rows::render_footer_action(footer_action, drill_state, on_open_change, theme, cx);
            popover = popover.child(footer);
        }

        popover
    }
}
