use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, LogicalStyledExt as _, TestTextExt as _};
use gpui_kit::component::Icon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, EntityId, FocusHandle, FontWeight, IntoElement, Rems, SharedString,
    div, px, rems,
};

use super::{
    BlockSettingsCheckItem, BlockSettingsDrillState, BlockSettingsFooterAction,
    BlockSettingsOption, BlockSettingsRow, BlockSettingsSwatch, OpenChangeHandler,
};
use crate::components::{
    MonoButton, MonoButtonSize, MonoButtonVariant, MonoCheckbox, MonoSegmentedTab,
    MonoSegmentedTabs, MonoSwitch,
};
use crate::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

const SWATCH_W: Rems = rems(26. / rv_core::REM_BASE_PX);
const SWATCH_H: Rems = rems(12. / rv_core::REM_BASE_PX);
const DRILL_VALUE_MAX_W: Rems = rems(144. / rv_core::REM_BASE_PX);
const STEPPER_READOUT_MIN_W: Rems = rems(68. / rv_core::REM_BASE_PX);

pub(super) fn render_section_header(
    label: Option<SharedString>,
    badge: Option<SharedString>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    div()
        .min_h(metrics::CONTROL_H_XS)
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .px(metrics::SPACE_10)
        .pt(metrics::SPACE_4)
        .pb(metrics::SPACE_2)
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_size(metrics::FONT_SIZE_XS)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.fg_3)
                .text_start(cx)
                .when_some(label, |this, text| this.child(text.clone().test_text(text))),
        )
        .when_some(badge, |this, badge| {
            this.child(
                div()
                    .flex_shrink_0()
                    .font_family(mono_font_family(cx))
                    .font_features(tabular_font_features())
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_3)
                    .child(badge.clone().test_text(badge)),
            )
        })
        .into_any_element()
}

pub(super) fn render_row(
    row: BlockSettingsRow,
    drill_state: Entity<BlockSettingsDrillState>,
    popover_focus: FocusHandle,
    parent_view_id: EntityId,
    rtl: bool,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    match row {
        BlockSettingsRow::Segmented {
            id,
            label,
            segments,
            selected_index,
            inline,
            hint,
            on_select,
        } => {
            let mut tabs = MonoSegmentedTabs::new(id, theme)
                .accessibility_label(label.clone())
                .size(MonoButtonSize::Sm)
                .fill_width(!inline)
                .selected_index(selected_index)
                .on_select(move |index, window, cx| on_select(index, window, cx));
            for seg in segments {
                let mut tab = MonoSegmentedTab::new(seg.label).id(seg.id);
                if let Some(aria) = seg.aria_label {
                    tab = tab.aria_label(aria);
                }
                tabs = tabs.tab(tab);
            }
            if inline && hint.is_none() {
                div()
                    .min_h(metrics::CONTROL_H_MD)
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_8)
                    .px(metrics::SPACE_10)
                    .py(metrics::SPACE_2)
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .text_start(cx)
                            .child(label.clone().test_text(label)),
                    )
                    .child(tabs)
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_6)
                    .px(metrics::SPACE_10)
                    .py(metrics::SPACE_4)
                    .child(
                        div()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .text_start(cx)
                            .child(label.clone().test_text(label)),
                    )
                    .child(tabs)
                    .when_some(hint, |this, hint| {
                        this.child(
                            div()
                                .text_size(metrics::FONT_SIZE_XS)
                                .line_height(metrics::LINE_HEIGHT_XS)
                                .text_color(theme.fg_3)
                                .text_start(cx)
                                .child(hint.clone().test_text(hint)),
                        )
                    })
                    .into_any_element()
            }
        }
        BlockSettingsRow::Switch {
            id,
            label,
            checked,
            disabled,
            on_change,
        } => {
            let switch = MonoSwitch::new(id, theme)
                .checked(checked)
                .disabled(disabled)
                .accessibility_label(label.clone())
                .on_change(move |next, window, cx| on_change(*next, window, cx));
            div()
                .min_h(metrics::CONTROL_H_MD)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_4)
                .rounded(metrics::RADIUS_SM)
                .hover(move |s| s.bg(theme.surface_menu_hover))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg)
                        .text_start(cx)
                        .child(label.clone().test_text(label)),
                )
                .child(switch)
                .into_any_element()
        }
        BlockSettingsRow::Drill {
            id,
            subpage_key,
            label,
            current_value,
            current_swatch,
            ..
        } => {
            let chevron = if rtl {
                IconName::ChevronLeft
            } else {
                IconName::ChevronRight
            };
            let aria = SharedString::from(format!("{label}: {current_value}"));
            let drill_key = subpage_key;
            MonoButton::bare(id)
                .a11y_label(aria)
                .focus_ring()
                .on_press(move |window, cx| {
                    drill_state.update(cx, |state, _| {
                        state.active_subpage = Some(drill_key.clone());
                    });
                    popover_focus.focus(window, cx);
                    cx.notify(parent_view_id);
                })
                .build_base(&theme)
                .w_full()
                .min_h(metrics::CONTROL_H_MD)
                .flex_row_dir(cx)
                .items_center()
                .justify_between()
                .gap(metrics::SPACE_8)
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_4)
                .rounded(metrics::RADIUS_SM)
                .hover(move |s| s.bg(theme.surface_menu_hover))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_shrink_0()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg)
                        .text_start(cx)
                        .child(label.clone().test_text(label)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_row_dir(cx)
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .when_some(current_swatch, |this, swatch| {
                            this.child(render_swatch(swatch, theme))
                        })
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w(DRILL_VALUE_MAX_W)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .child(current_value.clone().test_text(current_value)),
                        )
                        .child(
                            Icon::new(chevron)
                                .size(metrics::ICON_SIZE_SM)
                                .text_color(theme.fg_3),
                        ),
                )
                .into_any_element()
        }
        BlockSettingsRow::Stepper {
            label,
            value_text,
            minus_id,
            minus_label,
            minus_disabled,
            on_minus,
            plus_id,
            plus_label,
            plus_disabled,
            on_plus,
        } => div()
            .min_h(metrics::CONTROL_H_MD)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap(metrics::SPACE_8)
            .px(metrics::SPACE_10)
            .py(metrics::SPACE_4)
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .text_size(metrics::FONT_SIZE_SM)
                    .text_color(theme.fg)
                    .text_start(cx)
                    .child(label.clone().test_text(label)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_4)
                    .child(
                        MonoButton::new(minus_id, minus_label)
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .disabled(minus_disabled)
                            .on_click(move |_, window, cx| on_minus(window, cx)),
                    )
                    .child(
                        div()
                            .min_w(STEPPER_READOUT_MIN_W)
                            .text_center()
                            .font_family(mono_font_family(cx))
                            .font_features(tabular_font_features())
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .child(value_text.clone().test_text(value_text)),
                    )
                    .child(
                        MonoButton::new(plus_id, plus_label)
                            .variant(MonoButtonVariant::Ghost)
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .disabled(plus_disabled)
                            .on_click(move |_, window, cx| on_plus(window, cx)),
                    ),
            )
            .into_any_element(),
        BlockSettingsRow::ChecklistGrid { columns, items } => {
            render_checklist_grid(columns, items, theme, cx)
        }
    }
}

fn render_checklist_grid(
    columns: u8,
    items: Vec<BlockSettingsCheckItem>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let cols = usize::from(columns.clamp(1, 2));
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut iter = items.into_iter();
    loop {
        let mut chunk: Vec<BlockSettingsCheckItem> = Vec::with_capacity(cols);
        for _ in 0..cols {
            if let Some(item) = iter.next() {
                chunk.push(item);
            }
        }
        if chunk.is_empty() {
            break;
        }
        let missing = cols.saturating_sub(chunk.len());
        let mut line = div()
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .px(metrics::SPACE_4);
        for item in chunk {
            line = line.child(render_check_cell(item, theme, cx));
        }
        for _ in 0..missing {
            line = line.child(div().flex_1().min_w(px(0.)));
        }
        rows.push(line.into_any_element());
    }
    div()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .children(rows)
        .into_any_element()
}

fn render_check_cell(item: BlockSettingsCheckItem, theme: MonoTheme, cx: &App) -> AnyElement {
    let disabled = item.disabled;
    let on_toggle = item.on_toggle;
    let label = item.label;
    let cell_id = SharedString::from(format!("{:?}-cell", item.id));
    let fg = if disabled { theme.fg_3 } else { theme.fg };

    let checkbox = MonoCheckbox::new(item.id)
        .small()
        .checked(item.checked)
        .disabled(disabled)
        .accessibility_label(label.clone())
        .on_change(move |checked, window, cx| on_toggle(*checked, window, cx))
        .child(
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(fg)
                .text_start(cx)
                .child(label.clone().test_text(label)),
        );

    div()
        .id(cell_id)
        .flex_1()
        .min_w(px(0.))
        .min_h(metrics::CONTROL_H_MD)
        .flex_row_dir(cx)
        .items_center()
        .px(metrics::SPACE_6)
        .py(metrics::SPACE_2)
        .rounded(metrics::RADIUS_SM)
        .when(!disabled, |this| {
            this.hover(move |s| s.bg(theme.surface_menu_hover))
        })
        .when(disabled, |this| this.opacity(0.6))
        .when_some(item.tooltip, |this, tip| {
            this.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(checkbox)
        .into_any_element()
}

pub(super) fn render_drill_option(
    option: BlockSettingsOption,
    drill_state: Entity<BlockSettingsDrillState>,
    popover_focus: FocusHandle,
    parent_view_id: EntityId,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let selected = option.selected;
    let disabled = option.disabled;
    let on_select = option.on_select;
    let label = option.label;

    let mut btn = MonoButton::bare(option.id)
        .a11y_label(label.clone())
        .focus_ring()
        .on_press(move |window, cx| {
            on_select(window, cx);
            drill_state.update(cx, |state, _| state.active_subpage = None);
            popover_focus.focus(window, cx);
            cx.notify(parent_view_id);
        })
        .build_base(&theme)
        .disabled(disabled)
        .aria_toggled(gpui_kit::Toggled::from(selected))
        .w_full()
        .min_h(metrics::CONTROL_H_MD)
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .px(metrics::SPACE_10)
        .py(metrics::SPACE_4)
        .rounded(metrics::RADIUS_SM)
        .when(selected, |this| {
            this.bg(theme.accent_soft).text_color(theme.accent)
        })
        .when(!selected, |this| {
            this.text_color(theme.fg).when(!disabled, |this| {
                this.hover(move |s| s.bg(theme.surface_menu_hover))
            })
        })
        .when(disabled, |this| this.opacity(0.5))
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .when_some(option.swatch, |this, swatch| {
                    this.child(render_swatch(swatch, theme))
                })
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .text_size(metrics::FONT_SIZE_SM)
                        .when(selected, |this| this.font_weight(FontWeight::MEDIUM))
                        .text_start(cx)
                        .child(label.clone().test_text(label)),
                ),
        );

    if selected {
        btn = btn.child(
            Icon::new(IconName::Check)
                .size(metrics::ICON_SIZE_SM)
                .text_color(theme.accent)
                .flex_shrink_0(),
        );
    }

    btn.into_any_element()
}

pub(super) fn render_footer_action(
    action: BlockSettingsFooterAction,
    drill_state: Entity<BlockSettingsDrillState>,
    on_open_change: Option<OpenChangeHandler>,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement {
    let close_on_click = action.close_on_click;
    let disabled = action.disabled;
    let on_click = action.on_click;
    let label = action.label;
    div()
        .flex_shrink_0()
        .border_t(px(1.))
        .border_color(theme.border)
        .bg(theme.bg_chrome)
        .p(metrics::SPACE_6)
        .child(
            MonoButton::bare(action.id)
                .a11y_label(label.clone())
                .focus_ring()
                .on_press(move |window, cx| {
                    on_click(window, cx);
                    if close_on_click {
                        drill_state.update(cx, |state, _| state.active_subpage = None);
                        if let Some(handler) = &on_open_change {
                            handler(false, window, cx);
                        }
                    }
                })
                .build_base(&theme)
                .disabled(disabled)
                .w_full()
                .min_h(metrics::CONTROL_H_MD)
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .px(metrics::SPACE_10)
                .py(metrics::SPACE_4)
                .rounded(metrics::RADIUS_SM)
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(FontWeight::MEDIUM)
                .text_color(if disabled { theme.fg_3 } else { theme.fg })
                .when(!disabled, |this| {
                    this.hover(move |s| s.bg(theme.surface_menu_hover))
                })
                .when(disabled, |this| this.opacity(0.5))
                .child(
                    Icon::new(action.icon)
                        .size(metrics::ICON_SIZE_SM)
                        .text_color(theme.fg_2)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_start(cx)
                        .child(label.clone().test_text(label)),
                ),
        )
        .into_any_element()
}

fn render_swatch(swatch: BlockSettingsSwatch, theme: MonoTheme) -> AnyElement {
    let mut strip = div()
        .flex_shrink_0()
        .w(SWATCH_W)
        .h(SWATCH_H)
        .flex()
        .flex_row()
        .overflow_hidden()
        .rounded(metrics::RADIUS_2XS)
        .border_1()
        .border_color(theme.border_strong);
    for stop in swatch.stops {
        strip = strip.child(div().flex_1().h_full().bg(stop));
    }
    strip.into_any_element()
}
