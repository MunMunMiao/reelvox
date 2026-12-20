//! Shared dock pane layout and input helpers.

use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, IntoElement, ParentElement, SharedString, Styled, Subscription, Window,
    div, px,
};
use rv_components::{
    ControlSize, InputEvent, InputState, MonoSegmentedTab, MonoSegmentedTabs, PaneHeader,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::PluginHost;

pub fn form_grid_cols(width: f32) -> u16 {
    match width {
        width if width >= 580. => 3,
        width if width >= 360. => 2,
        _ => 1,
    }
}

// GPUI grids do not inherit LayoutDirection, including the last partial row.
pub fn grid_cell(index: usize, columns: u16, cx: &App) -> gpui_kit::Div {
    let column = index % usize::from(columns);
    let column = if gpui_kit::base::LayoutDirection::global(cx).is_rtl() {
        usize::from(columns) - column - 1
    } else {
        column
    };
    div()
        .col_start(column as i16 + 1)
        .row_start((index / usize::from(columns)) as i16 + 1)
        .text_start(cx)
}

pub fn observed_text(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    text.clone().test_text(text)
}

/// Toolbar plus scrollable body for a dock pane, built on [`PaneHeader`].
pub fn pane_shell(
    scroll_id: impl Into<SharedString>,
    theme: MonoTheme,
    toolbar_leading: impl IntoElement,
    toolbar_actions: impl IntoElement,
    body: impl IntoElement,
    cx: &App,
) -> gpui_kit::Div {
    let scroll_id: SharedString = scroll_id.into();
    let scroll_id = gpui_kit::ElementId::from(scroll_id);
    div()
        .size_full()
        .flex()
        .flex_col()
        .min_h(px(0.))
        .bg(theme.bg)
        .text_color(theme.fg)
        .text_size(metrics::FONT_SIZE_SM)
        .text_start(cx)
        .child(
            PaneHeader::new("dock-tool-toolbar", theme)
                .leading(toolbar_leading)
                .trailing(toolbar_actions),
        )
        .child(
            div()
                .id((scroll_id.clone(), "content"))
                .test_support()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .p(metrics::SPACE_12)
                .bg(theme.bg)
                .child(body),
        )
}

/// Segmented sub-tab strip shared by dock tool panes.
pub fn dock_segmented_tabs<T: Copy + PartialEq + 'static, const N: usize>(
    id: impl Into<gpui_kit::ElementId>,
    aria_label: Option<SharedString>,
    options: [(SharedString, String, T); N],
    selected: T,
    theme: MonoTheme,
    on_select: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    let selected_index = options.iter().position(|(_, _, value)| *value == selected);
    let values = options.each_ref().map(|(_, _, value)| *value);
    MonoSegmentedTabs::new(id, theme)
        .size(ControlSize::Compact)
        .when_some(aria_label, |tabs, label| tabs.accessibility_label(label))
        .when_some(selected_index, |tabs, index| tabs.selected_index(index))
        .tabs(
            options
                .iter()
                .map(|(id, label, _)| MonoSegmentedTab::new(label.clone()).id(id.clone())),
        )
        .on_select(move |index, _, cx| on_select(values[index], cx))
}

/// Subscribe to changes and keep the shell's text-editing state in sync with focus.
pub fn watch_input<V: 'static>(
    input: &Entity<InputState>,
    host: &PluginHost,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, &mut Context<V>) + 'static,
) -> Subscription {
    let host = host.clone();
    cx.subscribe(input, move |view, _, event, cx| match event {
        InputEvent::Change => on_change(view, cx),
        InputEvent::Focus => host.services().note_text_editing(true, cx),
        InputEvent::Blur => host.services().note_text_editing(false, cx),
        InputEvent::PressEnter { .. } => {}
    })
}

/// Push `value` into `input` when the rendered text drifted from the model.
pub fn sync_input(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    if input.read(cx).value().as_ref() != value {
        input.update(cx, |input, cx| {
            input.set_value(value.to_owned(), window, cx);
        });
    }
}

pub fn sync_input_placeholder(
    input: &Entity<InputState>,
    current: &mut String,
    placeholder: String,
    window: &mut Window,
    cx: &mut App,
) {
    if *current != placeholder {
        current.clone_from(&placeholder);
        input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx)
        });
    }
}

pub fn fresh_input(
    placeholder: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut Context<InputState>,
) -> InputState {
    let mut input = InputState::new(window, cx);
    input.set_placeholder(placeholder, window, cx);
    input
}

pub fn empty_mark() -> &'static str {
    "∅"
}
