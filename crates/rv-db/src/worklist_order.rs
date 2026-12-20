//! Checked worklist reorder, transactional paste, id-only worklist reads and membership counts.
//!
//! # Positions
//!
//! A worklist is ordered by `("position", "track_id")`. Positions are sort keys, not ranks:
//! they may have gaps (a removal leaves one) and nothing renumbers the list to `0..n`.
//! [`plan_positions`] gives a new order its keys while rewriting as few rows as it can. It
//! prices three plans and applies the cheapest:
//!
//! 1. **Re-deal the existing keys** in the new order. Rows outside the moved range keep
//!    their keys, so this rewrites exactly the affected range and keeps a dense list dense.
//!    It is only possible when no row is inserted and the existing keys are distinct.
//! 2. **Keep a longest increasing run.** The members whose keys already increase along the
//!    new order (a longest increasing subsequence, O(n log n)) stay put; every other row
//!    gets a key between its kept neighbours, [`POSITION_GAP`] apart past either end of the
//!    list. When neighbours leave no room, the window around the run widens one row per side
//!    at a time until its keys can be spread at least `MIN_REBALANCED_STEP` apart (a local
//!    rebalance). Moving one track to the far end of a 100k list rewrites one row here, where
//!    plan 1 rewrites 100k.
//! 3. **Respace** every row to `index × POSITION_GAP`, the bound the other two never exceed.
//!
//! Every write runs inside the caller's transaction, after membership was validated against
//! the order read in that same transaction.

use crate::library_repo::query_vec_cached;
use crate::schema::{DatabaseError, DbResult, now_iso};
use rusqlite::{Connection, OptionalExtension};
use rv_core::{
    InvocationMetricsRegistry, PasteMode, PasteTracksParams, PasteTracksResult,
    ReorderWorklistParams, WorklistMembershipCount, WorklistOrderResult, WorklistReorder,
};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Distance between neighbouring keys a plan creates. Sixteen consecutive inserts at the
/// same spot fit before that spot needs a rebalance.
pub const POSITION_GAP: i64 = 1 << 16;
/// Smallest spacing a rebalanced window must reach, so the next inserts there fit without
/// widening again.
const MIN_REBALANCED_STEP: i128 = 64;

/// Conflict text for a reorder or paste that no longer matches the live membership.
pub const WORKLIST_ORDER_CONFLICT: &str =
    "Worklist membership changed. Refresh the library and try again.";

const LOAD_ORDER_SQL: &str = r#"SELECT "track_id", "position" FROM "worklist_tracks"
WHERE "worklist_id" = ?1 ORDER BY "position" ASC, "track_id" ASC"#;
const WORKLIST_TRACK_IDS_SQL: &str = r#"SELECT "track_id" FROM "worklist_tracks"
WHERE "worklist_id" = ?1 ORDER BY "position" ASC, "track_id" ASC"#;
const MEMBERSHIPS_SQL: &str = r#"SELECT "wt"."worklist_id"
FROM json_each(?1) AS "sel"
CROSS JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "sel"."value""#;
const EXISTING_TRACKS_SQL: &str = r#"SELECT COUNT(*)
FROM json_each(?1) AS "sel"
CROSS JOIN "tracks" ON "tracks"."id" = "sel"."value""#;
const UPDATE_POSITION_SQL: &str =
    r#"UPDATE "worklist_tracks" SET "position" = ?1 WHERE "worklist_id" = ?2 AND "track_id" = ?3"#;
const INSERT_MEMBER_SQL: &str = r#"INSERT INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
VALUES (?1, ?2, ?3, ?4)"#;
const CUT_FROM_SOURCE_SQL: &str = r#"DELETE FROM "worklist_tracks"
WHERE "worklist_id" = ?1 AND "track_id" IN (SELECT "value" FROM json_each(?2))"#;
const TOUCH_WORKLIST_SQL: &str = r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#;

fn conflict() -> DatabaseError {
    DatabaseError::constraint(WORKLIST_ORDER_CONFLICT)
}

pub(crate) fn require_worklist(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<()> {
    let mut stmt = conn.prepare_cached(r#"SELECT 1 FROM "worklists" WHERE "id" = ?1"#)?;
    let found: Option<i64> = stmt.query_row([worklist_id], |row| row.get(0)).optional()?;
    telemetry.record_db_query(usize::from(found.is_some()));
    found
        .map(|_| ())
        .ok_or_else(|| DatabaseError::not_found(format!("Worklist {worklist_id} not found")))
}

pub(crate) fn require_custom_worklist(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<()> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "kind", "watched_root_path" FROM "worklists" WHERE "id" = ?1 LIMIT 1"#,
    )?;
    let found: Option<(String, Option<String>)> = stmt
        .query_row([worklist_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    telemetry.record_db_query(usize::from(found.is_some()));
    let Some((kind, watched_path)) = found else {
        return Err(DatabaseError::not_found(format!(
            "Worklist {worklist_id} not found"
        )));
    };
    if kind == "watched-folder" || watched_path.is_some() {
        return Err(DatabaseError::constraint(
            "Watched-folder playlists mirror disk directories automatically and do not accept manual track changes",
        ));
    }
    Ok(())
}

fn load_order(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<Vec<(i64, i64)>> {
    query_vec_cached(conn, telemetry, LOAD_ORDER_SQL, [worklist_id], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })
}

pub(crate) use rv_core::dedup_ids;

/// A JSON array of `ids` for `json_each(?)`, which binds any number of ids as one parameter.
pub(crate) fn json_id_array(ids: &[i64]) -> String {
    let mut buf: Vec<u8> = Vec::with_capacity(ids.len() * 7 + 2);
    buf.push(b'[');
    let mut tmp = [0_u8; 21];
    for (idx, &id) in ids.iter().enumerate() {
        if idx > 0 {
            buf.push(b',');
        }
        let negative = id < 0;
        let mut mag = id.unsigned_abs();
        let mut pos = tmp.len();
        loop {
            pos -= 1;
            tmp[pos] = b'0' + (mag % 10) as u8;
            mag /= 10;
            if mag == 0 {
                break;
            }
        }
        if negative {
            pos -= 1;
            tmp[pos] = b'-';
        }
        buf.extend_from_slice(&tmp[pos..]);
    }
    buf.push(b']');
    String::from_utf8(buf).expect("ASCII decimal JSON array")
}

pub(crate) fn worklist_track_ids_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<Vec<i64>> {
    require_worklist(conn, telemetry, worklist_id)?;
    query_vec_cached(
        conn,
        telemetry,
        WORKLIST_TRACK_IDS_SQL,
        [worklist_id],
        |row| row.get(0),
    )
}

/// For each worklist holding any of `track_ids`, how many of them it holds, by worklist id.
pub(crate) fn worklist_membership_counts_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    track_ids: &[i64],
) -> DbResult<Vec<WorklistMembershipCount>> {
    let unique = dedup_ids(track_ids);
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    // One statement for any selection size: `json_each` drives covering lookups into
    // `worklist_tracks_track_worklist`, and the few worklists are tallied here rather than
    // in a `GROUP BY` sorter.
    let mut stmt = conn.prepare_cached(MEMBERSHIPS_SQL)?;
    let mut rows = stmt.query([json_id_array(&unique)])?;
    let mut counts: BTreeMap<i64, i64> = BTreeMap::new();
    let mut read = 0_usize;
    while let Some(row) = rows.next()? {
        *counts.entry(row.get(0)?).or_default() += 1;
        read += 1;
    }
    telemetry.record_db_query(read);
    Ok(counts
        .into_iter()
        .map(|(worklist_id, track_count)| WorklistMembershipCount {
            worklist_id,
            track_count,
        })
        .collect())
}

/// Applies `params` to the live order in one transaction (the caller's) and returns the order
/// before and after. Fails with a `Constraint` (RPC `Conflict`) error, writing nothing, when
/// the request does not match the live membership.
pub(crate) fn reorder_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    params: &ReorderWorklistParams,
) -> DbResult<WorklistOrderResult> {
    let worklist_id = params.worklist_id;
    require_worklist(conn, telemetry, worklist_id)?;
    let current = load_order(conn, telemetry, worklist_id)?;
    let previous: Vec<i64> = current.iter().map(|&(id, _)| id).collect();
    let order = match &params.reorder {
        WorklistReorder::Exact { ordered_track_ids } => exact_order(&previous, ordered_track_ids)?,
        WorklistReorder::Visible {
            visible,
            next_visible,
        } => merge_visible_order(&previous, visible, next_visible).ok_or_else(conflict)?,
        WorklistReorder::Restore { snapshot } => restore_order(&previous, snapshot),
    };
    let position_of: HashMap<i64, i64> = current.iter().copied().collect();
    let slots: Vec<Option<i64>> = order
        .iter()
        .map(|id| position_of.get(id).copied())
        .collect();
    let positions = plan_positions(&slots);
    let mut update = conn.prepare_cached(UPDATE_POSITION_SQL)?;
    let mut repositioned = Vec::new();
    for ((&track_id, &old), &new) in order.iter().zip(&slots).zip(&positions) {
        if old != Some(new) {
            update.execute(rusqlite::params![new, worklist_id, track_id])?;
            repositioned.push(track_id);
        }
    }
    if !repositioned.is_empty() {
        touch_worklist(conn, worklist_id)?;
    }
    telemetry.record_db_write(repositioned.len());
    Ok(WorklistOrderResult {
        worklist_id,
        previous_order: previous,
        order,
        repositioned_track_ids: repositioned,
    })
}

/// Inserts the clipboard tracks the target lacks after the anchor and, for a cut across
/// worklists, removes them from the source, all inside the caller's transaction.
pub(crate) fn paste_worklist_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    params: &PasteTracksParams,
) -> DbResult<PasteTracksResult> {
    let target = params.target_worklist_id;
    require_custom_worklist(conn, telemetry, target)?;
    let cut = params.mode == PasteMode::Cut && params.source_worklist_id != target;
    if cut {
        require_custom_worklist(conn, telemetry, params.source_worklist_id)?;
    }
    let pasted = dedup_ids(&params.track_ids);
    let pasted_json = json_id_array(&pasted);
    if !pasted.is_empty() {
        let mut stmt = conn.prepare_cached(EXISTING_TRACKS_SQL)?;
        let existing: i64 = stmt.query_row([&pasted_json], |row| row.get(0))?;
        telemetry.record_db_query(1);
        if usize::try_from(existing).ok() != Some(pasted.len()) {
            return Err(DatabaseError::constraint(
                "Some pasted tracks are no longer in the library. Refresh the library and try again.",
            ));
        }
    }

    let current = load_order(conn, telemetry, target)?;
    let previous: Vec<i64> = current.iter().map(|&(id, _)| id).collect();
    let members: HashSet<i64> = previous.iter().copied().collect();
    let inserted: Vec<i64> = pasted
        .iter()
        .copied()
        .filter(|id| !members.contains(id))
        .collect();
    let order = match params.view_order.as_deref() {
        _ if inserted.is_empty() => previous.clone(),
        None => splice_after(&previous, &inserted, params.insert_after_track_id),
        Some(view) => {
            let mut shown_ids = HashSet::with_capacity(view.len());
            let shown: Vec<i64> = view
                .iter()
                .copied()
                .filter(|id| members.contains(id) && shown_ids.insert(*id))
                .collect();
            let next_shown = splice_after(&shown, &inserted, params.insert_after_track_id);
            // The inserted rows join the shown set at the end of the list, as an append
            // would put them, and the shown slots are re-dealt in display order.
            let mut appended = previous.clone();
            appended.extend_from_slice(&inserted);
            let mut dealt = shown;
            dealt.extend_from_slice(&inserted);
            merge_visible_order(&appended, &dealt, &next_shown).ok_or_else(conflict)?
        }
    };
    let position_of: HashMap<i64, i64> = current.iter().copied().collect();
    let slots: Vec<Option<i64>> = order
        .iter()
        .map(|id| position_of.get(id).copied())
        .collect();

    let mut written = 0_usize;
    if !inserted.is_empty() {
        let positions = plan_positions(&slots);
        let now = now_iso();
        let mut update = conn.prepare_cached(UPDATE_POSITION_SQL)?;
        let mut insert = conn.prepare_cached(INSERT_MEMBER_SQL)?;
        for ((&track_id, &old), &new) in order.iter().zip(&slots).zip(&positions) {
            match old {
                None => {
                    insert.execute(rusqlite::params![target, track_id, new, now])?;
                    written += 1;
                }
                Some(old) if old != new => {
                    update.execute(rusqlite::params![new, target, track_id])?;
                    written += 1;
                }
                Some(_) => {}
            }
        }
        touch_worklist(conn, target)?;
    }

    let mut removed = 0_usize;
    if cut && !pasted.is_empty() {
        let mut delete = conn.prepare_cached(CUT_FROM_SOURCE_SQL)?;
        removed = delete.execute(rusqlite::params![params.source_worklist_id, pasted_json])?;
        if removed > 0 {
            touch_worklist(conn, params.source_worklist_id)?;
        }
    }
    telemetry.record_db_write(written + removed);
    Ok(PasteTracksResult {
        target_worklist_id: target,
        inserted_track_ids: inserted,
        removed_from_source: i64::try_from(removed).unwrap_or(i64::MAX),
        previous_order: previous,
        order,
    })
}

fn touch_worklist(conn: &Connection, worklist_id: i64) -> DbResult<()> {
    let mut stmt = conn.prepare_cached(TOUCH_WORKLIST_SQL)?;
    stmt.execute(rusqlite::params![now_iso(), worklist_id])?;
    Ok(())
}

/// `order` with `inserted` placed right after `anchor`, or at the end without one.
fn splice_after(order: &[i64], inserted: &[i64], anchor: Option<i64>) -> Vec<i64> {
    let at = anchor
        .and_then(|anchor| order.iter().position(|&id| id == anchor))
        .map_or(order.len(), |index| index + 1);
    let mut spliced = Vec::with_capacity(order.len() + inserted.len());
    spliced.extend_from_slice(&order[..at]);
    spliced.extend_from_slice(inserted);
    spliced.extend_from_slice(&order[at..]);
    spliced
}

fn exact_order(live: &[i64], requested: &[i64]) -> DbResult<Vec<i64>> {
    let mut members: HashSet<i64> = live.iter().copied().collect();
    if requested.len() != live.len() || !requested.iter().all(|id| members.remove(id)) {
        return Err(conflict());
    }
    Ok(requested.to_vec())
}

/// `full` with the slots of the `visible` members refilled in `next` order. `None` when
/// `visible` repeats an id, `next` is not a permutation of it, or a visible id is not a member.
pub fn merge_visible_order(full: &[i64], visible: &[i64], next: &[i64]) -> Option<Vec<i64>> {
    let visible_ids: HashSet<i64> = visible.iter().copied().collect();
    if visible_ids.len() != visible.len()
        || next.len() != visible.len()
        || next.iter().copied().collect::<HashSet<_>>() != visible_ids
    {
        return None;
    }
    let mut next = next.iter().copied();
    let mut filled = 0_usize;
    let merged = full
        .iter()
        .map(|&id| {
            if visible_ids.contains(&id) {
                filled += 1;
                next.next().unwrap_or(id)
            } else {
                id
            }
        })
        .collect();
    (filled == visible.len()).then_some(merged)
}

/// `current` with the members it shares with `snapshot` put back in snapshot order. Members
/// added after the snapshot keep their slots; snapshot ids that left are ignored.
pub fn restore_order(current: &[i64], snapshot: &[i64]) -> Vec<i64> {
    let mut added: HashSet<i64> = current.iter().copied().collect();
    let restored: Vec<i64> = snapshot
        .iter()
        .copied()
        .filter(|id| added.remove(id))
        .collect();
    let mut restored = restored.into_iter();
    current
        .iter()
        .map(|&id| {
            if added.contains(&id) {
                id
            } else {
                restored.next().unwrap_or(id)
            }
        })
        .collect()
}

/// Positions for a new order. `slots[i]` is the current position of the row that goes to
/// index `i`, or `None` for a row being inserted. The result is strictly increasing; the rows
/// to write are those where it differs from `slots`. See the module docs for the plans.
pub fn plan_positions(slots: &[Option<i64>]) -> Vec<i64> {
    let mut best: Option<(usize, Vec<i64>)> = None;
    let mut consider = |plan: Vec<i64>| {
        let cost = rewrites(slots, &plan);
        if best.as_ref().is_none_or(|(least, _)| cost < *least) {
            best = Some((cost, plan));
        }
    };
    if let Some(plan) = redeal_existing(slots) {
        consider(plan);
    }
    if let Some(plan) = keep_increasing_run(slots, slots.len()) {
        consider(plan);
    }
    consider(respace(slots.len()));
    best.map(|(_, plan)| plan).unwrap_or_default()
}

/// Rows a plan writes: inserts plus members whose key changes.
pub fn rewrites(slots: &[Option<i64>], positions: &[i64]) -> usize {
    slots
        .iter()
        .zip(positions)
        .filter(|(old, new)| **old != Some(**new))
        .count()
}

fn redeal_existing(slots: &[Option<i64>]) -> Option<Vec<i64>> {
    let mut keys: Vec<i64> = slots.iter().copied().collect::<Option<_>>()?;
    keys.sort_unstable();
    keys.windows(2)
        .all(|pair| pair[0] < pair[1])
        .then_some(keys)
}

fn respace(count: usize) -> Vec<i64> {
    (0..count)
        .map(|index| i64::try_from(index).unwrap_or(i64::MAX / POSITION_GAP) * POSITION_GAP)
        .collect()
}

/// Indices of one longest strictly increasing subsequence of the `Some` slots.
fn longest_increasing(slots: &[Option<i64>]) -> Vec<bool> {
    let mut tail_values: Vec<i64> = Vec::new();
    let mut tail_index: Vec<usize> = Vec::new();
    let mut parent = vec![usize::MAX; slots.len()];
    for (index, slot) in slots.iter().enumerate() {
        let Some(value) = *slot else {
            continue;
        };
        let length = tail_values.partition_point(|&tail| tail < value);
        if length > 0 {
            parent[index] = tail_index[length - 1];
        }
        if length == tail_values.len() {
            tail_values.push(value);
            tail_index.push(index);
        } else {
            tail_values[length] = value;
            tail_index[length] = index;
        }
    }
    let mut keep = vec![false; slots.len()];
    let mut cursor = tail_index.last().copied();
    while let Some(index) = cursor {
        keep[index] = true;
        cursor = (parent[index] != usize::MAX).then(|| parent[index]);
    }
    keep
}

fn next_placed(placed: &[Option<i64>], from: usize) -> usize {
    placed[from..]
        .iter()
        .position(Option::is_some)
        .map_or(placed.len(), |offset| from + offset)
}

/// Plan 2 of the module docs. `None` when it would reassign more than `budget` rows or a key
/// would leave the `i64` range; plan 3 covers both.
fn keep_increasing_run(slots: &[Option<i64>], budget: usize) -> Option<Vec<i64>> {
    let len = slots.len();
    let keep = longest_increasing(slots);
    let mut placed: Vec<Option<i64>> = slots
        .iter()
        .zip(&keep)
        .map(|(&slot, &kept)| if kept { slot } else { None })
        .collect();
    let gap = i128::from(POSITION_GAP);
    let mut spent = 0_usize;
    let mut index = 0;
    while index < len {
        if placed[index].is_some() {
            index += 1;
            continue;
        }
        let (mut start, mut end) = (index, next_placed(&placed, index));
        let mut widened = false;
        let keys: Vec<i128> = loop {
            let count = end - start;
            let wide = i128::try_from(count).ok()?;
            // Everything left of `start` is placed for good; `end` is a kept row.
            let lo = start.checked_sub(1).and_then(|left| placed[left]);
            let hi = placed.get(end).copied().flatten();
            match (lo, hi) {
                (None, None) => break (0..wide).map(|k| k * gap).collect(),
                (Some(lo), None) => break (1..=wide).map(|k| i128::from(lo) + k * gap).collect(),
                (None, Some(hi)) => {
                    break (0..wide)
                        .map(|k| i128::from(hi) - (wide - k) * gap)
                        .collect();
                }
                (Some(lo), Some(hi)) => {
                    let (lo, hi) = (i128::from(lo), i128::from(hi));
                    let step = (hi - lo) / (wide + 1);
                    let needed = if widened { MIN_REBALANCED_STEP } else { 1 };
                    if step >= needed {
                        break (1..=wide).map(|k| lo + k * step).collect();
                    }
                }
            }
            widened = true;
            start = start.saturating_sub(1);
            if end < len {
                end = next_placed(&placed, end + 1);
            }
        };
        spent += end - start;
        if spent > budget {
            return None;
        }
        for (slot, key) in placed[start..end].iter_mut().zip(keys) {
            *slot = Some(i64::try_from(key).ok()?);
        }
        index = end;
    }
    placed.into_iter().collect()
}
