//! Pure track-table selection algebra, insertion reorder, and track clipboard model.

use crate::i64_set_with_capacity;

/// How a track-row click or keyboard move updates the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackSelectMode {
    Single,
    Toggle,
    Range,
}

/// Whether a track clipboard payload is copied or cut from a worklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackClipboardMode {
    Copy,
    Cut,
}

/// Tracks waiting to be pasted into a worklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackClipboard {
    pub mode: TrackClipboardMode,
    pub from_worklist_id: i64,
    pub track_ids: Vec<i64>,
}

/// Normalized track selection state produced by pure selection transitions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectionOutput {
    pub selected_ids: Vec<i64>,
    pub active_id: Option<i64>,
    pub anchor_id: Option<i64>,
}

/// Applies a single, toggle, or range selection against `ordered_row_ids`,
/// keeping selected rows in table order.
pub fn apply_track_selection(
    ordered_row_ids: &[i64],
    current_selected: &[i64],
    anchor_id: Option<i64>,
    target_id: i64,
    mode: TrackSelectMode,
) -> SelectionOutput {
    match mode {
        TrackSelectMode::Single => SelectionOutput {
            selected_ids: vec![target_id],
            active_id: Some(target_id),
            anchor_id: Some(target_id),
        },
        TrackSelectMode::Toggle => {
            let mut set = i64_set_with_capacity(current_selected.len() + 1);
            set.extend(current_selected.iter().copied());
            if !set.remove(&target_id) {
                set.insert(target_id);
            }
            let mut selected_ids: Vec<i64> = ordered_row_ids
                .iter()
                .copied()
                .filter(|id| set.remove(id))
                .collect();
            for &id in current_selected {
                if set.remove(&id) {
                    selected_ids.push(id);
                }
            }
            if set.contains(&target_id) {
                selected_ids.push(target_id);
            }
            SelectionOutput {
                selected_ids,
                active_id: Some(target_id),
                anchor_id: Some(target_id),
            }
        }
        TrackSelectMode::Range => {
            let anchor = anchor_id
                .filter(|id| ordered_row_ids.contains(id))
                .unwrap_or(target_id);
            let start = ordered_row_ids.iter().position(|id| *id == anchor);
            let stop = ordered_row_ids.iter().position(|id| *id == target_id);
            let selected_ids = match (start, stop) {
                (Some(a), Some(b)) => ordered_row_ids[a.min(b)..=a.max(b)].to_vec(),
                _ => vec![target_id],
            };
            SelectionOutput {
                selected_ids,
                active_id: Some(target_id),
                anchor_id: Some(anchor),
            }
        }
    }
}

/// Moves the active cursor by `delta` rows in `ordered_row_ids`, clamping at
/// boundaries and optionally extending the range selection from `anchor_id`.
pub fn move_selection_cursor(
    ordered_row_ids: &[i64],
    current_selected: &[i64],
    active_id: Option<i64>,
    anchor_id: Option<i64>,
    delta: isize,
    extend: bool,
) -> SelectionOutput {
    let Some(last) = ordered_row_ids.len().checked_sub(1) else {
        return SelectionOutput {
            selected_ids: current_selected.to_vec(),
            active_id,
            anchor_id,
        };
    };
    let current_index = active_id.and_then(|id| ordered_row_ids.iter().position(|row| *row == id));
    let next_index = match current_index {
        Some(index) => index.saturating_add_signed(delta).min(last),
        None if delta < 0 => last,
        None => 0,
    };
    let target_id = ordered_row_ids[next_index];
    if extend {
        apply_track_selection(
            ordered_row_ids,
            current_selected,
            anchor_id.or(active_id),
            target_id,
            TrackSelectMode::Range,
        )
    } else {
        apply_track_selection(
            ordered_row_ids,
            current_selected,
            anchor_id,
            target_id,
            TrackSelectMode::Single,
        )
    }
}

/// Moves `moving_ids` (preserving their relative order in `ordered_row_ids`)
/// to row-boundary `drop_slot`. Returns `None` when the drop is a no-op.
pub fn insertion_reorder(
    ordered_row_ids: &[i64],
    moving_ids: &[i64],
    drop_slot: usize,
) -> Option<Vec<i64>> {
    if ordered_row_ids.is_empty() || moving_ids.is_empty() {
        return None;
    }
    let mut moving_set = i64_set_with_capacity(moving_ids.len());
    moving_set.extend(moving_ids.iter().copied());

    let clamped = drop_slot.min(ordered_row_ids.len());
    let mut moving = Vec::new();
    let mut remaining = Vec::with_capacity(ordered_row_ids.len());
    let mut unselected_before = 0usize;
    let mut first_moving = None;
    let mut last_moving = 0usize;

    for (index, &id) in ordered_row_ids.iter().enumerate() {
        if moving_set.contains(&id) {
            if first_moving.is_none() {
                first_moving = Some(index);
            }
            last_moving = index;
            moving.push(id);
        } else {
            if index < clamped {
                unselected_before += 1;
            }
            remaining.push(id);
        }
    }

    let first = first_moving?;
    let contiguous = last_moving - first + 1 == moving.len();
    if contiguous && first == unselected_before {
        return None;
    }

    let mut next = Vec::with_capacity(ordered_row_ids.len());
    next.extend_from_slice(&remaining[..unselected_before]);
    next.extend_from_slice(&moving);
    next.extend_from_slice(&remaining[unselected_before..]);
    (next != ordered_row_ids).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_toggle_range_and_insertion_reorder_preserve_row_order() {
        let rows = [10, 20, 30, 40, 50];
        let s1 = apply_track_selection(&rows, &[], None, 20, TrackSelectMode::Single);
        assert_eq!(
            (s1.selected_ids.as_slice(), s1.active_id, s1.anchor_id),
            (&[20][..], Some(20), Some(20))
        );
        let s2 = apply_track_selection(
            &rows,
            &s1.selected_ids,
            s1.anchor_id,
            40,
            TrackSelectMode::Range,
        );
        assert_eq!(s2.selected_ids, vec![20, 30, 40]);
        let s3 = apply_track_selection(
            &rows,
            &s2.selected_ids,
            s2.anchor_id,
            30,
            TrackSelectMode::Toggle,
        );
        assert_eq!(s3.selected_ids, vec![20, 40]);
        assert_eq!(
            insertion_reorder(&rows, &[20, 40], 5),
            Some(vec![10, 30, 50, 20, 40])
        );
        assert_eq!(insertion_reorder(&rows, &[20, 30], 2), None);
    }

    #[test]
    fn toggle_reinsert_preserves_row_order_and_range_falls_back_cleanly() {
        let rows = [10, 20, 30, 40, 50];
        let toggled =
            apply_track_selection(&rows, &[20, 40], Some(40), 30, TrackSelectMode::Toggle);
        assert_eq!(toggled.selected_ids, vec![20, 30, 40]);
        assert_eq!(toggled.active_id, Some(30));
        assert_eq!(toggled.anchor_id, Some(30));

        // Reverse range preserves table order and original anchor.
        let rev_range = apply_track_selection(&rows, &[40], Some(40), 20, TrackSelectMode::Range);
        assert_eq!(rev_range.selected_ids, vec![20, 30, 40]);
        assert_eq!(rev_range.active_id, Some(20));
        assert_eq!(rev_range.anchor_id, Some(40));

        // Stale anchor falls back to target_id.
        let stale = apply_track_selection(&rows, &[], Some(999), 30, TrackSelectMode::Range);
        assert_eq!(stale.selected_ids, vec![30]);
        assert_eq!(stale.active_id, Some(30));
        assert_eq!(stale.anchor_id, Some(30));
    }

    #[test]
    fn move_selection_cursor_moves_clamps_and_extends_ranges() {
        let rows = [10, 20, 30, 40];
        let start = move_selection_cursor(&rows, &[], None, None, 1, false);
        assert_eq!(
            start,
            SelectionOutput {
                selected_ids: vec![10],
                active_id: Some(10),
                anchor_id: Some(10),
            }
        );

        let down = move_selection_cursor(
            &rows,
            &start.selected_ids,
            start.active_id,
            start.anchor_id,
            1,
            true,
        );
        assert_eq!(
            down,
            SelectionOutput {
                selected_ids: vec![10, 20],
                active_id: Some(20),
                anchor_id: Some(10),
            }
        );

        let end = move_selection_cursor(
            &rows,
            &down.selected_ids,
            down.active_id,
            down.anchor_id,
            99,
            true,
        );
        assert_eq!(
            end,
            SelectionOutput {
                selected_ids: vec![10, 20, 30, 40],
                active_id: Some(40),
                anchor_id: Some(10),
            }
        );

        let up_from_none = move_selection_cursor(&rows, &[], None, None, -1, false);
        assert_eq!(up_from_none.active_id, Some(40));
        assert_eq!(
            move_selection_cursor(&[], &[1], Some(1), Some(1), 1, false).selected_ids,
            vec![1]
        );
    }

    #[test]
    fn insertion_reorder_handles_noop_and_non_contiguous_moves() {
        let rows = [1, 2, 3, 4];
        assert_eq!(insertion_reorder(&rows, &[1, 4], 3), Some(vec![2, 3, 1, 4]));
        assert_eq!(insertion_reorder(&rows, &[2, 3], 1), None);
        assert_eq!(insertion_reorder(&rows, &[2, 3], 2), None);
        assert_eq!(insertion_reorder(&rows, &[2, 3], 3), None);
        assert_eq!(insertion_reorder(&rows, &[99], 0), None);
        assert_eq!(insertion_reorder(&[], &[1], 0), None);
        assert_eq!(
            TrackClipboard {
                mode: TrackClipboardMode::Cut,
                from_worklist_id: 3,
                track_ids: vec![1, 2],
            }
            .track_ids,
            vec![1, 2]
        );
    }
}
