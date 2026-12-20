use std::collections::HashSet;

use gpui_kit::Context;
use rv_core::insertion_reorder;

use crate::state::LibraryState;

fn move_selection(order: &[i64], selected: &[i64], delta: i32) -> Vec<i64> {
    if delta == 0 || order.len() < 2 || selected.is_empty() {
        return order.to_vec();
    }
    let selected_set: HashSet<i64> = selected.iter().copied().collect();
    let mut next = order.to_vec();
    if delta < 0 {
        for i in 1..next.len() {
            if selected_set.contains(&next[i]) && !selected_set.contains(&next[i - 1]) {
                next.swap(i - 1, i);
            }
        }
    } else {
        for i in (0..next.len() - 1).rev() {
            if selected_set.contains(&next[i]) && !selected_set.contains(&next[i + 1]) {
                next.swap(i, i + 1);
            }
        }
    }
    next
}

pub(super) fn can_reorder_active_worklist(state: &LibraryState) -> bool {
    state.active_worklist_id().is_some()
        && !state.is_active_worklist_watched()
        && !state.has_active_filters()
        && state
            .query()
            .sort
            .as_ref()
            .is_none_or(|spec| spec.field == rv_core::SortField::WorklistPosition)
        && state.query().then_by.as_ref().is_none_or(Vec::is_empty)
}

pub(super) fn reorder_tracks_to_slot(
    state: &mut LibraryState,
    dragged_ids: &[i64],
    insert_index: usize,
    cx: &mut Context<LibraryState>,
) {
    if !can_reorder_active_worklist(state) || dragged_ids.is_empty() {
        return;
    }
    let current = state.track_row_ids();
    let Some(reordered) = insertion_reorder(current, dragged_ids, insert_index) else {
        return;
    };
    if reordered == current {
        return;
    }
    state.reorder_tracks_in_active_worklist(reordered, cx);
}

pub(super) fn move_selected_tracks_by(
    state: &mut LibraryState,
    delta: i32,
    cx: &mut Context<LibraryState>,
) {
    if !can_reorder_active_worklist(state) {
        return;
    }
    let mut selected = state.selected_track_ids().to_vec();
    if selected.is_empty()
        && let Some(active) = state.active_track_id()
    {
        selected.push(active);
    }
    if selected.is_empty() {
        return;
    }
    let visible = state.track_row_ids();
    let next = move_selection(visible, &selected, delta);
    if next == visible {
        return;
    }
    let toast = if delta < 0 {
        Some("library.table.reorderedUp")
    } else {
        Some("library.table.reorderedDown")
    };
    state.commit_worklist_reorder_with_toast(next, toast, cx);
}
