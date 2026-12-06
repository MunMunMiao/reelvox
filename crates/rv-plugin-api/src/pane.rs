//! Shared dock pane layout and input helpers.

use std::ops::Range;

use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::{ScrollableElement, Scrollbar};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, IntoElement, ParentElement, Pixels, SharedString,
    Styled, Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
};
use rv_ui_kit::components::{MonoButtonSize, MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::PluginHost;

/// Tallest a dock-tool preview viewport grows before it scrolls.
const PREVIEW_VIEWPORT_MAX_H: gpui_kit::Pixels = px(240.);
/// Minimum height of a dock-tool toolbar row (a 28 px control plus 3 px above and below).
const TOOLBAR_MIN_H: gpui_kit::Pixels = px(34.);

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

#[expect(
    clippy::too_many_arguments,
    reason = "virtualized preview table keeps table identity, sticky headings, scroll handle, and row builder explicit"
)]
pub fn preview_table<const COLS: usize>(
    id: String,
    caption: String,
    headings: [String; COLS],
    row_count: usize,
    row_height: Pixels,
    scroll_handle: &UniformListScrollHandle,
    render_rows: impl Fn(Range<usize>, &mut Window, &mut App) -> Vec<AnyElement> + 'static,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let id = SharedString::from(id);
    let body_h = (row_height * row_count as f32).min(PREVIEW_VIEWPORT_MAX_H);
    let mut list = uniform_list(
        (ElementId::from(id.clone()), "scroll"),
        row_count,
        render_rows,
    );
    list.style().restrict_scroll_to_axis = Some(true);
    div()
        .id(id.clone())
        .test_support()
        .role(gpui_kit::Role::Table)
        .aria_label(caption)
        .min_w(px(0.))
        .child(
            div()
                .flex()
                .flex_col()
                .border_1()
                .rounded(px(theme.radius_sm))
                .border_color(theme.border)
                .overflow_hidden()
                .child(
                    div()
                        .id("headings")
                        .role(gpui_kit::Role::Row)
                        .test_support()
                        .grid()
                        .grid_cols(COLS as u16)
                        .gap_2()
                        .p_2()
                        .bg(theme.bg_subtle)
                        .text_color(theme.fg_2)
                        .children(headings.into_iter().enumerate().map(|(index, heading)| {
                            grid_cell(index, COLS as u16, cx)
                                .id(index)
                                .role(gpui_kit::Role::ColumnHeader)
                                .test_support()
                                .min_w(px(0.))
                                .text_ellipsis()
                                .child(observed_text(heading))
                        })),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(body_h)
                        .overflow_hidden()
                        .child(list.track_scroll(scroll_handle).size_full().test_support())
                        .child(
                            div().absolute().inset_0().child(
                                Scrollbar::vertical(scroll_handle)
                                    .id((ElementId::from(id), "vscroll"))
                                    .viewport_from_layout(),
                            ),
                        ),
                ),
        )
}

pub fn observed_text(text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    text.clone().test_text(text)
}

/// Toolbar plus scrollable body for a dock pane.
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
        .bg(theme.bg_panel)
        .text_color(theme.fg)
        .text_size(metrics::FONT_SIZE_SM)
        .text_start(cx)
        .child(
            div()
                .id("dock-tool-toolbar")
                .test_support()
                .min_h(TOOLBAR_MIN_H)
                .flex_shrink_0()
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px(metrics::SPACE_10)
                .py_1()
                .bg(theme.bg_panel)
                .border_b(px(1.))
                .border_color(theme.border.opacity(0.55))
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .gap(metrics::SPACE_6)
                        .min_w(px(0.))
                        .flex_grow(1.)
                        .child(toolbar_leading),
                )
                .child(
                    div()
                        .flex_row_dir(cx)
                        .flex_wrap()
                        .items_center()
                        .justify_flex_end()
                        .gap_1()
                        .min_w(px(0.))
                        .max_w_full()
                        .child(toolbar_actions),
                ),
        )
        .child(
            // `Observed::new` (`.test_support()`) requires a non-empty element id, and
            // `Scrollable` does not implement `TestSupportExt`; `Scrollable::render`
            // keeps observation intact under `(scroll_id, "content")`.
            div()
                .id((scroll_id.clone(), "content"))
                .test_support()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scrollbar()
                .id(scroll_id)
                .p_3()
                .bg(theme.bg_panel)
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
        .size(MonoButtonSize::Xs)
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
