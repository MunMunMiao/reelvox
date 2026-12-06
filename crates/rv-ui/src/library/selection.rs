//! Track-table selection modifiers, roving cursor/range logic, and row highlight styling.

use std::collections::HashSet;

use gpui_kit::base::LogicalStyledExt as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Hsla, IntoElement as _, Modifiers, ScrollStrategy,
    Styled as _, Window, div, px,
};

use super::TrackTableView;
use crate::state::TrackSelectMode;
use rv_ui_kit::theme::MonoTheme;

/// Leading accent bar of the selected-row outline.
const SELECTION_BAR_W: gpui_kit::Pixels = px(3.);

/// Combines press and release modifiers so brief Shift/Cmd releases before `mouse_up`
/// do not downgrade range or toggle clicks into plain replacement clicks.
pub(super) fn click_modifiers(event: &ClickEvent) -> Modifiers {
    match event {
        ClickEvent::Mouse(mouse) => Modifiers {
            control: mouse.down.modifiers.control || mouse.up.modifiers.control,
            alt: mouse.down.modifiers.alt || mouse.up.modifiers.alt,
            shift: mouse.down.modifiers.shift || mouse.up.modifiers.shift,
            platform: mouse.down.modifiers.platform || mouse.up.modifiers.platform,
            function: mouse.down.modifiers.function || mouse.up.modifiers.function,
        },
        ClickEvent::Keyboard(_) | ClickEvent::Touch(_) => Modifiers::default(),
    }
}

/// Resolves row fill with clear accent tint contrast over both regular and zebra rows.
pub(super) fn row_background(
    selected: bool,
    current: bool,
    located: bool,
    index: usize,
    theme: MonoTheme,
) -> Hsla {
    if located || selected {
        theme.bg_sel
    } else if current {
        theme.bg_play
    } else if index % 2 == 1 {
        theme.bg_row_alt
    } else {
        theme.bg
    }
}

/// Crisp start-edge accent indicator bar for selected rows (LTR left edge, RTL right edge).
pub(super) fn selected_edge_bar(theme: MonoTheme, app: &App) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .border_s(SELECTION_BAR_W, app)
        .border_color(theme.accent)
        .into_any_element()
}

impl TrackTableView {
    pub(super) fn move_cursor(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(id) = self.state.read(cx).track_row_ids().get(index).copied() else {
            return;
        };
        let mode = if extend {
            TrackSelectMode::Range
        } else {
            TrackSelectMode::Replace
        };
        self.select_row(id, mode, cx);
        self.scroll_handle
            .scroll_to_item(index, ScrollStrategy::Nearest);
    }

    pub(super) fn current_track_id(&self, cx: &App) -> Option<i64> {
        self.cursor_index(cx)
            .and_then(|index| self.state.read(cx).track_row_ids().get(index).copied())
    }

    pub(super) fn effective_track_ids(&self, row: Option<i64>, cx: &App) -> Vec<i64> {
        let selection = self.selection_slice.read(cx);
        match row {
            Some(id) if !selection.selected_track_id_set().contains(&id) => vec![id],
            _ => selection.selected_track_ids().to_vec(),
        }
    }

    pub(super) fn select_row(&mut self, id: i64, mode: TrackSelectMode, cx: &mut Context<Self>) {
        if matches!(mode, TrackSelectMode::Range) {
            self.select_range(id, false, cx);
        } else {
            self.selection_anchor = Some(id);
            self.focused_track_id = Some(id);
            self.state
                .update(cx, |state, cx| state.select_track_mode(id, mode, cx));
        }
        cx.notify();
    }

    pub(super) fn select_range(&mut self, end: i64, additive: bool, cx: &mut Context<Self>) {
        let order = self.row_ids(cx);
        let focused = self.current_track_id(cx);
        let (anchor, start, stop) = {
            let state = self.state.read(cx);
            let selection = self.selection_slice.read(cx);
            let anchor = self
                .selection_anchor
                .filter(|id| {
                    state.track_index_by_id(*id).is_some()
                        && (Some(*id) == focused || selection.selected_track_id_set().contains(id))
                })
                .or(focused)
                .unwrap_or(end);
            let Some(start) = state.track_index_by_id(anchor) else {
                return;
            };
            let Some(stop) = state.track_index_by_id(end) else {
                return;
            };
            (anchor, start, stop)
        };
        let mut selected = order[start.min(stop)..=start.max(stop)].to_vec();
        if additive {
            let previous = self.selection_slice.read(cx).selected_track_ids();
            let range = selected.iter().copied().collect::<HashSet<_>>();
            selected.extend(previous.iter().copied().filter(|id| !range.contains(id)));
        }
        self.selection_anchor = Some(anchor);
        self.focused_track_id = Some(end);
        self.state
            .update(cx, |state, cx| state.select_tracks(selected, cx));
        cx.notify();
    }

    pub(super) fn cursor_index(&self, cx: &App) -> Option<usize> {
        let state = self.state.read(cx);
        if let Some(id) = self.focused_track_id
            && let Some(index) = state.track_index_by_id(id)
        {
            return Some(index);
        }
        let active = self.selection_slice.read(cx).active_track_id()?;
        state.track_index_by_id(active)
    }

    pub(super) fn set_focused_track(&mut self, id: i64, window: &Window, cx: &mut Context<Self>) {
        if self.focused_track_id != Some(id) {
            self.focused_track_id = Some(id);
            // Rendering discovers focus changes; refresh roving row focus after the draw.
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
    }

    pub(super) fn move_focus(&mut self, delta: i32, extend: bool, cx: &mut Context<Self>) {
        let ids = self.row_ids(cx);
        if ids.is_empty() {
            return;
        }
        let next_index = match (self.cursor_index(cx), delta < 0) {
            (Some(index), _) => {
                let Some(next) = index
                    .checked_add_signed(delta as isize)
                    .filter(|next| *next < ids.len())
                else {
                    return;
                };
                next
            }
            (None, true) => ids.len() - 1,
            (None, false) => 0,
        };
        let Some(next_id) = ids.get(next_index).copied() else {
            return;
        };
        if extend {
            self.select_range(next_id, true, cx);
        } else {
            self.focused_track_id = Some(next_id);
            self.selection_anchor = Some(next_id);
        }
        self.scroll_handle
            .scroll_to_item(next_index, ScrollStrategy::Nearest);
        cx.notify();
    }
}
