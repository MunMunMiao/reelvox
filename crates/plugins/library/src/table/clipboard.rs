use gpui_kit::{ClipboardItem, Context};
use rv_core::{ColumnId, TrackClipboardMode};

use super::formatting::{cell_text, format_tracks_tsv_localized};
use crate::state::LibraryState;

pub(super) fn effective_target_ids(state: &LibraryState, row_id: i64) -> Vec<i64> {
    if state.is_track_selected(row_id) && !state.selected_track_ids().is_empty() {
        state.selected_track_ids().to_vec()
    } else {
        vec![row_id]
    }
}

pub(super) fn copy_selected_tracks(state: &mut LibraryState, cx: &mut Context<LibraryState>) {
    let ids = state.selected_track_ids().to_vec();
    state.copy_tracks(ids, TrackClipboardMode::Copy, cx);
}

pub(super) fn cut_selected_tracks(state: &mut LibraryState, cx: &mut Context<LibraryState>) {
    let ids = state.selected_track_ids().to_vec();
    state.copy_tracks(ids, TrackClipboardMode::Cut, cx);
}

pub(super) fn paste_tracks_at_selection(state: &mut LibraryState, cx: &mut Context<LibraryState>) {
    let after = state
        .active_track_id()
        .or_else(|| state.selected_track_ids().last().copied());
    state.paste_tracks_after(after, cx);
}

pub(super) fn copy_track_cell(
    state: &LibraryState,
    track_id: i64,
    col: ColumnId,
    cx: &mut Context<LibraryState>,
) {
    let Some(row) = state.track_by_id(track_id) else {
        return;
    };
    let locale = state.host().services().locale(cx);
    let text = cell_text(locale, row, col);
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

pub(super) fn copy_track_details_tsv(
    state: &LibraryState,
    track_ids: &[i64],
    cx: &mut Context<LibraryState>,
) {
    let rows: Vec<_> = track_ids
        .iter()
        .filter_map(|id| state.track_by_id(*id).cloned())
        .collect();
    let locale = state.host().services().locale(cx);
    let tsv = format_tracks_tsv_localized(locale, &rows, state.library_columns());
    if !tsv.is_empty() {
        cx.write_to_clipboard(ClipboardItem::new_string(tsv));
    }
}
