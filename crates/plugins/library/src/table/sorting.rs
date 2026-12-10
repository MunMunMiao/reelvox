use std::cmp::Ordering;

use rv_core::{
    ColumnId, SortDir, SortField, SortSpec, TrackRow, column_meta, plain_sort_replacing_secondary,
    shift_secondary_sort,
};
use rv_i18n::Locale;

use super::formatting::cell_text;
use crate::state::LibraryState;

pub(super) fn column_sort_field(col: ColumnId) -> Option<SortField> {
    column_meta(col).sort_field
}

pub(super) fn toggle_column_sort(
    state: &mut LibraryState,
    col: ColumnId,
    additive: bool,
    cx: &mut gpui_kit::Context<LibraryState>,
) {
    let Some(field) = column_sort_field(col) else {
        return;
    };
    let query = state.query();
    if additive {
        let secondary = query.then_by.as_deref().unwrap_or(&[]);
        let (next_primary, next_sec) = shift_secondary_sort(query.sort, secondary, field);
        state.set_sort(next_primary, next_sec, cx);
    } else {
        let next_primary = plain_sort_replacing_secondary(query.sort, field);
        state.set_sort(next_primary, Vec::new(), cx);
    }
}

pub(super) fn set_explicit_column_sort(
    state: &mut LibraryState,
    col: ColumnId,
    dir: SortDir,
    cx: &mut gpui_kit::Context<LibraryState>,
) {
    let Some(field) = column_sort_field(col) else {
        return;
    };
    let secondary: Vec<SortSpec> = state
        .query()
        .then_by
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|s| s.field != field)
        .copied()
        .collect();
    state.set_sort(Some(SortSpec { field, dir }), secondary, cx);
}

pub(super) fn column_sort_direction(
    state: &LibraryState,
    col: ColumnId,
) -> Option<(SortDir, Option<usize>)> {
    let field = column_sort_field(col)?;
    let query = state.query();
    if let Some(primary) = query.sort
        && primary.field == field
    {
        return Some((primary.dir, None));
    }
    let secondary = query.then_by.as_deref()?;
    secondary
        .iter()
        .position(|s| s.field == field)
        .map(|idx| (secondary[idx].dir, Some(idx + 1)))
}

enum SortValue {
    Number(i64),
    Text(String),
}

fn natural_cmp(left: &str, right: &str) -> Ordering {
    let mut l = left;
    let mut r = right;
    while let (Some(a), Some(b)) = (l.chars().next(), r.chars().next()) {
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let l_len = l.bytes().take_while(u8::is_ascii_digit).count();
            let r_len = r.bytes().take_while(u8::is_ascii_digit).count();
            let a_digits = l[..l_len].trim_start_matches('0');
            let b_digits = r[..r_len].trim_start_matches('0');
            let cmp = a_digits
                .len()
                .cmp(&b_digits.len())
                .then_with(|| a_digits.cmp(b_digits));
            if cmp != Ordering::Equal {
                return cmp;
            }
            l = &l[l_len..];
            r = &r[r_len..];
        } else {
            let al = a.to_lowercase();
            let bl = b.to_lowercase();
            let cmp = al.cmp(bl);
            if cmp != Ordering::Equal {
                return cmp;
            }
            l = &l[a.len_utf8()..];
            r = &r[b.len_utf8()..];
        }
    }
    l.len().cmp(&r.len())
}

pub(super) fn sort_selected_subset(
    rows: &[TrackRow],
    visible_ids: &[i64],
    selected_ids: &[i64],
    col: ColumnId,
    dir: SortDir,
    locale: Locale,
) -> Option<Vec<i64>> {
    if selected_ids.len() < 2 {
        return None;
    }
    let selected_set: std::collections::HashSet<i64> = selected_ids.iter().copied().collect();
    let slots: Vec<(usize, i64)> = visible_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| selected_set.contains(id))
        .map(|(idx, id)| (idx, *id))
        .collect();
    if slots.len() < 2 {
        return None;
    }

    let mut keyed: Vec<(SortValue, usize, i64)> = slots
        .iter()
        .filter_map(|&(idx, id)| {
            let row = rows.iter().find(|r| r.id == id)?;
            let val = match col {
                ColumnId::Duration => SortValue::Number(row.duration_ms),
                ColumnId::Year => SortValue::Number(row.year.unwrap_or(0)),
                ColumnId::TrackNo => SortValue::Number(row.track_no.unwrap_or(0)),
                ColumnId::DiscNo => SortValue::Number(row.disc_no.unwrap_or(0)),
                ColumnId::Bitrate => SortValue::Number(row.bitrate.unwrap_or(0)),
                ColumnId::Size => SortValue::Number(row.size_bytes),
                _ => SortValue::Text(cell_text(locale, row, col)),
            };
            Some((val, idx, id))
        })
        .collect();

    keyed.sort_by(|(a, _, _), (b, _, _)| {
        let ord = match (a, b) {
            (SortValue::Number(x), SortValue::Number(y)) => x.cmp(y),
            (SortValue::Text(x), SortValue::Text(y)) => natural_cmp(x, y),
            (SortValue::Number(_), SortValue::Text(_)) => Ordering::Less,
            (SortValue::Text(_), SortValue::Number(_)) => Ordering::Greater,
        };
        if dir == SortDir::Desc {
            ord.reverse()
        } else {
            ord
        }
    });

    let mut next = visible_ids.to_vec();
    for ((slot, _), (_, _, id)) in slots.into_iter().zip(keyed) {
        next[slot] = id;
    }
    Some(next)
}
