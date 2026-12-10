use gpui_kit::Context;
use rv_core::{TrackSelectMode, apply_track_selection, move_selection_cursor};

use crate::state::LibraryState;

pub(super) fn select_track_with_mode(
    state: &mut LibraryState,
    track_id: i64,
    mode: TrackSelectMode,
    cx: &mut Context<LibraryState>,
) {
    let row_ids = state.track_row_ids();
    let current = state.selected_track_ids();
    let anchor = state.selection_anchor();
    let output = apply_track_selection(row_ids, current, anchor, track_id, mode);
    state.apply_selection_output(output, cx);
}

pub(super) fn move_selection_with_mode(
    state: &mut LibraryState,
    delta: isize,
    extend: bool,
    cx: &mut Context<LibraryState>,
) {
    let row_ids = state.track_row_ids();
    let current = state.selected_track_ids();
    let active = state.active_track_id();
    let anchor = state.selection_anchor();
    let output = move_selection_cursor(row_ids, current, active, anchor, delta, extend);
    state.apply_selection_output(output, cx);
}
