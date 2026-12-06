//! Tests for the id-only reads, membership counts, checked reorder, transactional paste,
//! reader pool, cached library stats and the v4/v5 migrations.

use crate::{
    CURRENT_SCHEMA_VERSION, DROPPED_INDEXES, DatabaseErrorCode, LibraryDatabase, LibraryRepository,
    NewTrack, POSITION_GAP, READER_POOL_CAPACITY, merge_visible_order, plan_positions,
    restore_order, rewrites,
};
use proptest::prelude::*;
use rv_core::{
    LibraryFilters, LibraryQuery, LibraryView, PasteMode, PasteTracksParams, ReorderWorklistParams,
    SearchColumn, SortDir, SortField, SortSpec, WorklistMembershipCount, WorklistReorder,
};
use std::collections::{BTreeMap, HashSet};
use std::sync::mpsc;
use std::time::Duration;

fn new_track(index: usize) -> NewTrack {
    let containers = ["flac", "mp3", "ogg"];
    let path = format!("/lib/{index:05}.{}", containers[index % 3]);
    NewTrack {
        track_key: format!("file:{path}"),
        path,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 1_000 + index as i64,
        mtime: 1,
        container: containers[index % 3].to_owned(),
        codec: containers[index % 3].to_owned(),
        duration_ms: 60_000 + index as i64,
        bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        title: (!index.is_multiple_of(7)).then(|| format!("Title {:03}", (index * 37) % 101)),
        artist: Some(format!("Artist {}", index % 5)),
        album: (!index.is_multiple_of(4)).then(|| format!("Album {}", index % 9)),
        album_artist: None,
        genre: Some("Jazz".to_owned()),
        year: (!index.is_multiple_of(3)).then_some(1990 + (index % 30) as i64),
        track_no: (!index.is_multiple_of(6)).then_some((index % 12) as i64 + 1),
        track_total: None,
        disc_no: Some((index % 2) as i64 + 1),
        disc_total: None,
        comment: None,
        has_cover: index.is_multiple_of(2),
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

fn seeded(db: &LibraryDatabase, count: usize) -> (LibraryRepository, Vec<i64>) {
    let repo = LibraryRepository::new(db.clone());
    let tracks: Vec<NewTrack> = (0..count).map(new_track).collect();
    let report = repo.upsert_tracks(&tracks).expect("seed");
    let ids = tracks
        .iter()
        .map(|track| report.track_ids_by_key[&track.track_key])
        .collect();
    (repo, ids)
}

fn memory_library(count: usize) -> (LibraryDatabase, LibraryRepository, Vec<i64>) {
    let db = LibraryDatabase::open_in_memory().expect("memory database");
    let (repo, ids) = seeded(&db, count);
    (db, repo, ids)
}

fn positions(db: &LibraryDatabase, worklist_id: i64) -> Vec<(i64, i64)> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            r#"SELECT "track_id", "position" FROM "worklist_tracks" WHERE "worklist_id" = ?1
               ORDER BY "position", "track_id""#,
        )?;
        let rows = stmt.query_map([worklist_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
    .unwrap()
}

fn order_of(db: &LibraryDatabase, worklist_id: i64) -> Vec<i64> {
    positions(db, worklist_id)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

fn reorder(worklist_id: i64, reorder: WorklistReorder) -> ReorderWorklistParams {
    ReorderWorklistParams {
        worklist_id,
        reorder,
    }
}

fn paste(
    target: i64,
    source: i64,
    mode: PasteMode,
    track_ids: &[i64],
    insert_after: Option<i64>,
) -> PasteTracksParams {
    PasteTracksParams {
        target_worklist_id: target,
        source_worklist_id: source,
        mode,
        track_ids: track_ids.to_vec(),
        insert_after_track_id: insert_after,
        view_order: None,
    }
}

fn strictly_increasing(values: &[i64]) -> bool {
    values.windows(2).all(|pair| pair[0] < pair[1])
}

#[test]
fn plan_rewrites_only_the_moved_rows() {
    let dense: Vec<Option<i64>> = (0..1_000).map(Some).collect();

    // Alt+Up on a dense list: re-dealing the two keys keeps the list dense.
    let mut swapped = dense.clone();
    swapped.swap(500, 501);
    let plan = plan_positions(&swapped);
    assert_eq!(rewrites(&swapped, &plan), 2);
    assert_eq!(plan, (0..1_000).collect::<Vec<_>>());

    // First track to the end: one key past the last one instead of 1 000 renumbers.
    let mut to_end = dense[1..].to_vec();
    to_end.push(Some(0));
    let plan = plan_positions(&to_end);
    assert_eq!(rewrites(&to_end, &plan), 1);
    assert_eq!(plan[999], 999 + POSITION_GAP);

    // Last track to the front.
    let mut to_front = vec![Some(999)];
    to_front.extend_from_slice(&dense[..999]);
    let plan = plan_positions(&to_front);
    assert_eq!(rewrites(&to_front, &plan), 1);
    assert!(strictly_increasing(&plan));

    // Ten inserts in the middle of a gapped list take ten rows and touch no member.
    let gapped: Vec<Option<i64>> = (0..1_000).map(|i| Some(i * POSITION_GAP)).collect();
    let mut with_inserts = gapped[..400].to_vec();
    with_inserts.extend(std::iter::repeat_n(None, 10));
    with_inserts.extend_from_slice(&gapped[400..]);
    let plan = plan_positions(&with_inserts);
    assert_eq!(rewrites(&with_inserts, &plan), 10);
    assert!(strictly_increasing(&plan));

    // An insert into a dense list rebalances toward the nearer end, not the whole list.
    let mut dense_insert = dense[..100].to_vec();
    dense_insert.push(None);
    dense_insert.extend_from_slice(&dense[100..]);
    let plan = plan_positions(&dense_insert);
    assert!(strictly_increasing(&plan));
    assert!(rewrites(&dense_insert, &plan) <= 2 * 101 + 1);
}

#[test]
fn repeated_inserts_at_one_spot_stay_ordered_and_amortised() {
    let mut keys: Vec<i64> = (0..2_000).map(|i| i * POSITION_GAP).collect();
    let mut total_rewrites = 0;
    for _ in 0..500 {
        let mut slots: Vec<Option<i64>> = keys.iter().copied().map(Some).collect();
        slots.insert(1_000, None);
        let plan = plan_positions(&slots);
        assert!(strictly_increasing(&plan));
        total_rewrites += rewrites(&slots, &plan);
        keys = plan;
    }
    // A full respace per insert would be 1 000 000 writes.
    assert!(total_rewrites < 20_000, "{total_rewrites} rows rewritten");
}

proptest! {
    #[test]
    fn plans_are_strictly_increasing_and_bounded(
        keys in proptest::collection::vec(-50_i64..50, 0..60),
        inserts in proptest::collection::vec(0_usize..60, 0..8),
        seed in any::<u64>(),
    ) {
        let mut slots: Vec<Option<i64>> = keys.into_iter().map(Some).collect();
        // Shuffle deterministically so duplicates and inversions both occur.
        let len = slots.len();
        let mut state = seed;
        for index in (1..len).rev() {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            slots.swap(index, (state >> 33) as usize % (index + 1));
        }
        for at in inserts {
            let at = at.min(slots.len());
            slots.insert(at, None);
        }
        let plan = plan_positions(&slots);
        prop_assert_eq!(plan.len(), slots.len());
        prop_assert!(strictly_increasing(&plan));
        prop_assert!(rewrites(&slots, &plan) <= slots.len());
    }

    #[test]
    fn already_ordered_distinct_keys_are_never_rewritten(
        mut keys in proptest::collection::btree_set(any::<i32>(), 0..80),
    ) {
        let slots: Vec<Option<i64>> =
            std::mem::take(&mut keys).into_iter().map(|key| Some(i64::from(key))).collect();
        let plan = plan_positions(&slots);
        prop_assert_eq!(rewrites(&slots, &plan), 0);
    }
}

#[test]
fn merge_and_restore_match_the_ui_semantics() {
    let full = [1, 2, 3, 4, 5];
    assert_eq!(
        merge_visible_order(&full, &[2, 4], &[4, 2]),
        Some(vec![1, 4, 3, 2, 5])
    );
    assert_eq!(merge_visible_order(&full, &[2, 2], &[2, 2]), None);
    assert_eq!(merge_visible_order(&full, &[2, 4], &[4, 3]), None);
    assert_eq!(merge_visible_order(&full, &[2, 9], &[9, 2]), None);
    // 6 joined after the snapshot keeps its slot; 9 left and is ignored.
    assert_eq!(
        restore_order(&[3, 6, 1, 2], &[1, 9, 2, 3]),
        vec![1, 6, 2, 3]
    );
}

#[test]
fn worklist_track_ids_follow_manual_order() {
    let (db, repo, ids) = memory_library(5);
    let list = repo.create_worklist("Ids", None).unwrap().id;
    repo.add_tracks_to_worklist(list, &[ids[3], ids[1], ids[4]])
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(list).unwrap(),
        [ids[3], ids[1], ids[4]]
    );
    assert_eq!(repo.worklist_track_ids(list).unwrap(), order_of(&db, list));
    let missing = repo.worklist_track_ids(999_999).unwrap_err();
    assert_eq!(missing.code, DatabaseErrorCode::NotFound);
}

#[test]
fn query_track_ids_match_the_table_query_for_every_shape() {
    let (db, repo, ids) = memory_library(240);
    let list = db.default_worklist_id();
    repo.add_tracks_to_worklist(list, &ids.iter().rev().copied().collect::<Vec<_>>())
        .unwrap();
    let mut queries = vec![
        LibraryQuery::default(),
        LibraryQuery {
            text: Some("Title 0".to_owned()),
            ..LibraryQuery::default()
        },
        LibraryQuery {
            text: Some("Al".to_owned()),
            search_fields: Some(vec![SearchColumn::Album]),
            ..LibraryQuery::default()
        },
        LibraryQuery {
            view: Some(LibraryView::NeedsAttention),
            ..LibraryQuery::default()
        },
        LibraryQuery {
            filters: Some(LibraryFilters {
                formats: Some(vec!["MP3".to_owned()]),
                ..LibraryFilters::default()
            }),
            ..LibraryQuery::default()
        },
        LibraryQuery {
            worklist_id: Some(list),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            text: Some("Title".to_owned()),
            ..LibraryQuery::default()
        },
    ];
    for field in [
        SortField::Format,
        SortField::DiscNo,
        SortField::TrackNo,
        SortField::Year,
        SortField::Title,
    ] {
        for dir in [SortDir::Asc, SortDir::Desc] {
            queries.push(LibraryQuery {
                worklist_id: Some(list),
                sort: Some(SortSpec { field, dir }),
                then_by: Some(vec![SortSpec {
                    field: SortField::Path,
                    dir: SortDir::Desc,
                }]),
                // Paging must not leak into the id list.
                offset: Some(7),
                limit: Some(3),
                ..LibraryQuery::default()
            });
        }
    }
    for query in queries {
        let mut table = query.clone();
        table.offset = None;
        table.limit = Some(crate::MAX_TABLE_QUERY_LIMIT);
        let expected: Vec<i64> = repo
            .query_tracks_table(&table)
            .unwrap()
            .rows
            .iter()
            .map(|row| row.id)
            .collect();
        assert!(!expected.is_empty(), "{query:?}");
        assert_eq!(repo.query_track_ids(&query).unwrap(), expected, "{query:?}");
    }
    let invalid = LibraryQuery {
        sort: Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        }),
        ..LibraryQuery::default()
    };
    assert_eq!(
        repo.query_track_ids(&invalid).unwrap_err().code,
        DatabaseErrorCode::InvalidInput
    );
}

#[test]
fn membership_counts_group_any_number_of_tracks_by_worklist() {
    let (db, repo, ids) = memory_library(1_200);
    let home = db.default_worklist_id();
    let odd = repo.create_worklist("Odd", None).unwrap().id;
    let empty = repo.create_worklist("Empty", None).unwrap().id;
    repo.add_tracks_to_worklist(home, &ids).unwrap();
    let odd_ids: Vec<i64> = ids.iter().skip(1).step_by(2).copied().collect();
    repo.add_tracks_to_worklist(odd, &odd_ids).unwrap();

    let mut selection = ids[..1_000].to_vec();
    selection.extend_from_slice(&ids[..10]); // repeats count once
    selection.push(987_654_321); // unknown ids are ignored
    assert_eq!(
        repo.worklist_membership_counts(&selection).unwrap(),
        [
            WorklistMembershipCount {
                worklist_id: home,
                track_count: 1_000
            },
            WorklistMembershipCount {
                worklist_id: odd,
                track_count: 500
            },
        ]
    );
    assert!(
        repo.worklist_membership_counts(&[])
            .unwrap()
            .iter()
            .all(|count| count.worklist_id != empty)
    );
    // Same answer as the per-track query it replaces.
    let mut per_track: BTreeMap<i64, i64> = BTreeMap::new();
    for id in &ids[..40] {
        for worklist in repo.list_track_worklist_ids(*id).unwrap() {
            *per_track.entry(worklist).or_default() += 1;
        }
    }
    let grouped: BTreeMap<i64, i64> = repo
        .worklist_membership_counts(&ids[..40])
        .unwrap()
        .into_iter()
        .map(|count| (count.worklist_id, count.track_count))
        .collect();
    assert_eq!(grouped, per_track);
}

#[test]
fn checked_reorder_applies_each_kind_and_returns_the_live_orders() {
    let (db, repo, ids) = memory_library(6);
    let list = repo.create_worklist("Order", None).unwrap().id;
    repo.add_tracks_to_worklist(list, &ids).unwrap();
    let [a, b, c, d, e, f] = ids.as_slice().try_into().unwrap();

    let exact = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Exact {
                ordered_track_ids: vec![b, a, c, d, e, f],
            },
        ))
        .unwrap();
    assert_eq!(exact.previous_order, ids);
    assert_eq!(exact.order, [b, a, c, d, e, f]);
    assert_eq!(exact.order, order_of(&db, list));
    // `b` gets a key before `a`'s; nothing else moves.
    assert_eq!(exact.repositioned_track_ids, [b]);

    // A view filtered to b, d, f and sorted differently: hidden members keep their slots.
    let visible = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Visible {
                visible: vec![f, d, b],
                next_visible: vec![d, f, b],
            },
        ))
        .unwrap();
    assert_eq!(visible.order, [d, a, c, f, e, b]);
    assert_eq!(visible.order, order_of(&db, list));

    // Undo to the first snapshot; a member added since keeps its slot.
    let extra = seeded_extra(&repo, 100);
    repo.add_tracks_to_worklist(list, &[extra]).unwrap();
    let restored = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Restore {
                snapshot: exact.previous_order.clone(),
            },
        ))
        .unwrap();
    assert_eq!(restored.previous_order, [d, a, c, f, e, b, extra]);
    assert_eq!(restored.order, [a, b, c, d, e, f, extra]);
    assert_eq!(restored.order, order_of(&db, list));

    // Restoring the current order writes nothing.
    let noop = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Restore {
                snapshot: restored.order.clone(),
            },
        ))
        .unwrap();
    assert!(noop.repositioned_track_ids.is_empty());
}

fn seeded_extra(repo: &LibraryRepository, index: usize) -> i64 {
    let track = new_track(index);
    repo.upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key]
}

#[test]
fn stale_reorders_conflict_and_write_nothing() {
    let (db, repo, ids) = memory_library(4);
    let list = repo.create_worklist("Stale", None).unwrap().id;
    repo.add_tracks_to_worklist(list, &ids[..3]).unwrap();
    let before = positions(&db, list);
    let stale = [
        WorklistReorder::Exact {
            ordered_track_ids: vec![ids[1], ids[0]],
        },
        WorklistReorder::Exact {
            ordered_track_ids: vec![ids[1], ids[0], ids[0]],
        },
        WorklistReorder::Exact {
            ordered_track_ids: vec![ids[1], ids[0], ids[3]],
        },
        WorklistReorder::Visible {
            visible: vec![ids[0], ids[3]],
            next_visible: vec![ids[3], ids[0]],
        },
        WorklistReorder::Visible {
            visible: vec![ids[0], ids[1]],
            next_visible: vec![ids[1], ids[2]],
        },
    ];
    for kind in stale {
        let error = repo.reorder_worklist(&reorder(list, kind)).unwrap_err();
        assert_eq!(error.code, DatabaseErrorCode::Constraint);
        assert_eq!(error.to_rpc_code(), rv_core::RpcErrorCode::Conflict);
    }
    assert_eq!(positions(&db, list), before);
    assert_eq!(
        repo.reorder_worklist(&reorder(
            999_999,
            WorklistReorder::Restore { snapshot: vec![] }
        ))
        .unwrap_err()
        .code,
        DatabaseErrorCode::NotFound
    );
}

#[test]
fn reorder_rewrites_only_the_rows_whose_slot_changed() {
    let (db, repo, ids) = memory_library(2_000);
    let list = repo.create_worklist("Big", None).unwrap().id;
    repo.add_tracks_to_worklist(list, &ids).unwrap();
    // A removal near the top leaves a gap; the legacy reorder compacted every later row.
    repo.remove_tracks_from_worklist(list, &[ids[1]]).unwrap();
    let mut order = repo.worklist_track_ids(list).unwrap();
    let before = positions(&db, list);

    order.swap(1_500, 1_501);
    let swapped = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Exact {
                ordered_track_ids: order.clone(),
            },
        ))
        .unwrap();
    assert_eq!(swapped.repositioned_track_ids.len(), 2);
    let after = positions(&db, list);
    let changed = before.iter().filter(|row| !after.contains(row)).count();
    assert_eq!(changed, 2);

    let first = order.remove(0);
    order.push(first);
    let to_end = repo
        .reorder_worklist(&reorder(
            list,
            WorklistReorder::Exact {
                ordered_track_ids: order.clone(),
            },
        ))
        .unwrap();
    assert_eq!(to_end.repositioned_track_ids, [first]);
    assert_eq!(order_of(&db, list), order);
}

#[test]
fn paste_copy_inserts_missing_tracks_after_the_anchor_only() {
    let (db, repo, ids) = memory_library(8);
    let source = repo.create_worklist("Source", None).unwrap().id;
    let target = repo.create_worklist("Target", None).unwrap().id;
    repo.add_tracks_to_worklist(source, &ids[4..]).unwrap();
    repo.add_tracks_to_worklist(target, &ids[..4]).unwrap();
    let [a, b, c, d, x, y, z, _] = ids.as_slice().try_into().unwrap();

    // `c` is already a member, so it stays put; `y` repeats.
    let result = repo
        .paste_worklist_tracks(&paste(
            target,
            source,
            PasteMode::Copy,
            &[y, c, x, y],
            Some(b),
        ))
        .unwrap();
    assert_eq!(result.inserted_track_ids, [y, x]);
    assert_eq!(result.previous_order, [a, b, c, d]);
    assert_eq!(result.order, [a, b, y, x, c, d]);
    assert_eq!(order_of(&db, target), result.order);
    assert_eq!(result.removed_from_source, 0);
    assert_eq!(order_of(&db, source), ids[4..]);

    // No anchor, or an anchor that is not a member, appends.
    let appended = repo
        .paste_worklist_tracks(&paste(target, source, PasteMode::Copy, &[z], Some(999)))
        .unwrap();
    assert_eq!(appended.order.last(), Some(&z));
    let noop = repo
        .paste_worklist_tracks(&paste(target, source, PasteMode::Copy, &[z, a], None))
        .unwrap();
    assert!(noop.inserted_track_ids.is_empty());
    assert_eq!(noop.order, noop.previous_order);
}

#[test]
fn paste_into_a_view_matches_the_table_semantics() {
    let (db, repo, ids) = memory_library(8);
    let target = repo.create_worklist("Target", None).unwrap().id;
    let [a, x, b, y, c, p, q, d] = ids.as_slice().try_into().unwrap();
    repo.add_tracks_to_worklist(target, &[a, x, b, y, c])
        .unwrap();
    let in_view = |view: &[i64], pasted: &[i64], anchor: Option<i64>| PasteTracksParams {
        view_order: Some(view.to_vec()),
        ..paste(target, target, PasteMode::Copy, pasted, anchor)
    };

    // A filter hides x and y: the pasted track takes the next shown slot and the later
    // shown members move down a slot; hidden members stay where they are.
    let filtered = repo
        .paste_worklist_tracks(&in_view(&[a, b, c, 999], &[p], Some(a)))
        .unwrap();
    assert_eq!(filtered.order, [a, x, p, y, b, c]);
    assert_eq!(order_of(&db, target), filtered.order);

    // A view sorted by another column is adopted as the manual order around the paste.
    let sorted = repo
        .paste_worklist_tracks(&in_view(&[c, p, b, y, x, a], &[q], Some(b)))
        .unwrap();
    assert_eq!(sorted.order, [c, p, b, q, y, x, a]);
    assert_eq!(order_of(&db, target), sorted.order);

    // Without an insert nothing is reordered, whatever the view shows.
    let unchanged = repo
        .paste_worklist_tracks(&in_view(&[a, x, y], &[p], Some(a)))
        .unwrap();
    assert_eq!(unchanged.order, sorted.order);
    assert_eq!(order_of(&db, target), sorted.order);

    // An empty view (everything filtered out) appends.
    let appended = repo
        .paste_worklist_tracks(&in_view(&[], &[d], Some(a)))
        .unwrap();
    assert_eq!(appended.order.last(), Some(&d));
}

#[test]
fn paste_cut_moves_across_worklists_but_not_within_one() {
    let (db, repo, ids) = memory_library(6);
    let source = repo.create_worklist("Source", None).unwrap().id;
    let target = repo.create_worklist("Target", None).unwrap().id;
    repo.add_tracks_to_worklist(source, &ids[2..]).unwrap();
    repo.add_tracks_to_worklist(target, &ids[..3]).unwrap();

    // ids[2] is in both: it stays in the target and still leaves the source.
    let moved = repo
        .paste_worklist_tracks(&paste(
            target,
            source,
            PasteMode::Cut,
            &[ids[2], ids[4]],
            Some(ids[0]),
        ))
        .unwrap();
    assert_eq!(moved.inserted_track_ids, [ids[4]]);
    assert_eq!(moved.removed_from_source, 2);
    assert_eq!(order_of(&db, target), [ids[0], ids[4], ids[1], ids[2]]);
    assert_eq!(order_of(&db, source), [ids[3], ids[5]]);

    let within = repo
        .paste_worklist_tracks(&paste(source, source, PasteMode::Cut, &[ids[5]], None))
        .unwrap();
    assert_eq!(within.removed_from_source, 0);
    assert_eq!(order_of(&db, source), [ids[3], ids[5]]);
}

#[test]
fn a_failed_paste_rolls_back_inserts_positions_and_the_cut() {
    let (db, repo, ids) = memory_library(40);
    let source = repo.create_worklist("Source", None).unwrap().id;
    let target = repo.create_worklist("Target", None).unwrap().id;
    repo.add_tracks_to_worklist(source, &ids[20..]).unwrap();
    // A dense target, so the insert also rewrites existing positions before the cut fails.
    repo.add_tracks_to_worklist(target, &ids[..20]).unwrap();
    let target_before = positions(&db, target);
    let source_before = positions(&db, source);
    db.with_conn(|conn| {
        conn.execute_batch(&format!(
            "CREATE TRIGGER fail_cut BEFORE DELETE ON worklist_tracks
             WHEN old.worklist_id = {source}
             BEGIN SELECT RAISE(ABORT, 'cut failed for test'); END;"
        ))?;
        Ok(())
    })
    .unwrap();

    let error = repo
        .paste_worklist_tracks(&paste(
            target,
            source,
            PasteMode::Cut,
            &ids[20..30],
            Some(ids[9]),
        ))
        .unwrap_err();
    assert!(error.message.contains("cut failed for test"), "{error:?}");
    assert_eq!(positions(&db, target), target_before);
    assert_eq!(positions(&db, source), source_before);

    // Unknown tracks fail before anything is written.
    let error = repo
        .paste_worklist_tracks(&paste(
            target,
            target,
            PasteMode::Copy,
            &[ids[30], 777_777],
            None,
        ))
        .unwrap_err();
    assert_eq!(error.code, DatabaseErrorCode::Constraint);
    assert_eq!(positions(&db, target), target_before);

    db.with_conn(|conn| {
        conn.execute_batch("DROP TRIGGER fail_cut")?;
        Ok(())
    })
    .unwrap();
    let pasted = repo
        .paste_worklist_tracks(&paste(
            target,
            source,
            PasteMode::Cut,
            &ids[20..30],
            Some(ids[9]),
        ))
        .unwrap();
    assert_eq!(pasted.inserted_track_ids, ids[20..30]);
    let expected: Vec<i64> = ids[..10]
        .iter()
        .chain(&ids[20..30])
        .chain(&ids[10..20])
        .copied()
        .collect();
    assert_eq!(order_of(&db, target), expected);
    assert_eq!(order_of(&db, source), ids[30..]);
}

#[test]
fn paste_into_a_gapped_list_writes_only_the_new_rows() {
    let (db, repo, ids) = memory_library(1_100);
    let target = repo.create_worklist("Target", None).unwrap().id;
    // Append through paste so the list is spaced POSITION_GAP apart.
    repo.paste_worklist_tracks(&paste(target, target, PasteMode::Copy, &ids[..1_000], None))
        .unwrap();
    let before = positions(&db, target);
    let pasted = repo
        .paste_worklist_tracks(&paste(
            target,
            target,
            PasteMode::Copy,
            &ids[1_000..1_010],
            Some(ids[500]),
        ))
        .unwrap();
    assert_eq!(pasted.inserted_track_ids.len(), 10);
    let after = positions(&db, target);
    assert_eq!(after.len(), 1_010);
    assert!(before.iter().all(|row| after.contains(row)));
    assert_eq!(order_of(&db, target), pasted.order);
}

#[test]
fn file_reads_use_the_reader_pool_and_never_wait_for_the_writer() {
    let dir = tempfile::tempdir().unwrap();
    let db = LibraryDatabase::open(dir.path().join("pool.db")).unwrap();
    let (repo, ids) = seeded(&db, 50);
    let list = db.default_worklist_id();
    repo.add_tracks_to_worklist(list, &ids).unwrap();
    assert_eq!(db.reader_pool_stats().capacity, READER_POOL_CAPACITY);
    let served = db.reader_pool_stats().reads_served;
    assert_eq!(repo.worklist_track_ids(list).unwrap(), ids);
    assert_eq!(repo.view_counts(Some(list)).unwrap().all, 50);
    let stats = db.reader_pool_stats();
    assert!(stats.reads_served >= served + 2, "{stats:?}");
    assert!(stats.opened >= 1 && stats.opened <= READER_POOL_CAPACITY);
    assert_eq!(stats.writer_fallbacks, 0);

    // Full-text, LIKE and json_each reads all work on a read-only connection.
    let text = repo
        .query_tracks(&LibraryQuery {
            text: Some("Title".to_owned()),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert!(text.total > 0);
    assert_eq!(
        repo.worklist_membership_counts(&ids).unwrap()[0].track_count,
        50
    );

    // Readers are `query_only`.
    let refused = db.with_read(|conn| {
        conn.execute(r#"DELETE FROM "worklist_tracks""#, ())?;
        Ok(())
    });
    assert!(refused.is_err());
    assert_eq!(repo.worklist_track_ids(list).unwrap().len(), 50);

    // Hold the writer on another thread: reads still complete, a write waits its turn.
    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let holder = {
        let db = db.clone();
        std::thread::spawn(move || {
            db.with_conn_mut(|conn| {
                let tx = conn.transaction()?;
                tx.execute(
                    r#"UPDATE "worklists" SET "name" = 'held' WHERE "id" = ?1"#,
                    [list],
                )?;
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                tx.commit()?;
                Ok(())
            })
            .unwrap();
        })
    };
    locked_rx.recv().unwrap();
    let (read_tx, read_rx) = mpsc::channel();
    {
        let repo = repo.clone();
        std::thread::spawn(move || {
            let lists = repo.list_worklists().unwrap();
            read_tx.send(lists).unwrap();
        });
    }
    let lists = read_rx
        .recv_timeout(Duration::from_secs(20))
        .expect("a read must not wait for the writer");
    // The uncommitted rename is invisible to the reader.
    assert!(lists.iter().all(|list| list.name != "held"));
    let (write_tx, write_rx) = mpsc::channel();
    {
        let repo = repo.clone();
        std::thread::spawn(move || {
            write_tx.send(repo.create_worklist("Queued", None)).unwrap();
        });
    }
    assert!(
        write_rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "a second write must wait for the writer"
    );
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    write_rx
        .recv_timeout(Duration::from_secs(20))
        .unwrap()
        .unwrap();
    let names: HashSet<String> = repo
        .list_worklists()
        .unwrap()
        .into_iter()
        .map(|list| list.name)
        .collect();
    assert!(names.contains("held") && names.contains("Queued"));
}

#[test]
fn concurrent_writes_through_the_handle_are_serialised() {
    let dir = tempfile::tempdir().unwrap();
    let db = LibraryDatabase::open(dir.path().join("writers.db")).unwrap();
    let (repo, ids) = seeded(&db, 400);
    let lists: Vec<i64> = (0..4)
        .map(|index| repo.create_worklist(&format!("W{index}"), None).unwrap().id)
        .collect();
    let threads: Vec<_> = lists
        .iter()
        .map(|&list| {
            let repo = repo.clone();
            let ids = ids.clone();
            std::thread::spawn(move || {
                for chunk in ids.chunks(20) {
                    repo.paste_worklist_tracks(&paste(list, list, PasteMode::Copy, chunk, None))
                        .unwrap();
                    assert!(!repo.worklist_track_ids(list).unwrap().is_empty());
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    for list in lists {
        assert_eq!(repo.worklist_track_ids(list).unwrap(), ids);
    }
}

#[test]
fn memory_databases_read_on_the_writer() {
    let (db, repo, ids) = memory_library(3);
    assert_eq!(db.reader_pool_stats(), Default::default());
    repo.add_tracks_to_worklist(db.default_worklist_id(), &ids)
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(db.default_worklist_id()).unwrap(),
        ids
    );
}

#[test]
fn counts_and_overview_are_cached_until_the_data_changes() {
    let (db, repo, ids) = memory_library(30);
    let list = db.default_worklist_id();
    repo.add_tracks_to_worklist(list, &ids[..20]).unwrap();

    let misses = repo.library_stats_misses();
    let counts = repo.view_counts(Some(list)).unwrap();
    let overview = repo.overview(Some(list)).unwrap();
    assert_eq!(repo.library_stats_misses(), misses + 1);
    for _ in 0..5 {
        assert_eq!(repo.view_counts(Some(list)).unwrap(), counts);
        assert_eq!(repo.overview(Some(list)).unwrap(), overview);
    }
    assert_eq!(repo.library_stats_misses(), misses + 1);

    // Same numbers as computing each aggregate directly.
    let direct = |sql: &str| -> i64 {
        db.with_conn(|conn| Ok(conn.query_row(sql, [list], |row| row.get(0))?))
            .unwrap()
    };
    let scope = r#"FROM "tracks" JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?1"#;
    assert_eq!(counts.all, direct(&format!("SELECT COUNT(*) {scope}")));
    assert_eq!(counts.all, 20);
    assert_eq!(
        counts.needs_attention,
        direct(&format!(
            r#"SELECT COUNT(*) {scope} WHERE "has_cover" = 0 OR "title" IS NULL OR "album" IS NULL"#
        ))
    );
    assert_eq!(counts.recently_added, 20);
    assert_eq!(
        overview.total_duration_ms,
        direct(&format!(r#"SELECT SUM("duration_ms") {scope}"#))
    );
    assert_eq!(
        overview.missing.year,
        direct(&format!(r#"SELECT COUNT(*) {scope} WHERE "year" IS NULL"#))
    );
    assert_eq!(
        overview
            .by_format
            .iter()
            .map(|value| value.count)
            .sum::<i64>(),
        20
    );
    assert!(
        overview
            .by_format
            .windows(2)
            .all(|pair| pair[0].value < pair[1].value)
    );

    // A write invalidates, and the whole-library scope is cached separately.
    repo.add_tracks_to_worklist(list, &ids[20..]).unwrap();
    assert_eq!(repo.view_counts(Some(list)).unwrap().all, 30);
    assert_eq!(repo.overview(Some(list)).unwrap().total_tracks, 30);
    assert_eq!(repo.library_stats_misses(), misses + 2);
    assert_eq!(repo.view_counts(None).unwrap().all, 30);
    assert_eq!(repo.library_stats_misses(), misses + 3);
    db.with_conn(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "missing" = 1 WHERE "id" = ?1"#,
            [ids[0]],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(repo.view_counts(Some(list)).unwrap().missing, 1);
}

#[test]
fn v3_databases_migrate_to_v4_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v3.db");
    {
        let db = LibraryDatabase::open(&path).unwrap();
        let (repo, ids) = seeded(&db, 10);
        repo.add_tracks_to_worklist(db.default_worklist_id(), &ids)
            .unwrap();
        // Rewind to the v3 index set.
        db.with_conn(|conn| {
            conn.execute_batch(
                r#"CREATE INDEX "tracks_album_idx" ON "tracks" ("album");
                   CREATE INDEX "worklist_tracks_track_id_idx" ON "worklist_tracks" ("track_id");
                   DROP INDEX "worklist_tracks_track_worklist";
                   DROP INDEX "tracks_container_id";
                   DROP INDEX "tracks_disc_no_id";
                   DROP INDEX "tracks_disc_no_desc_id";
                   DROP INDEX "tracks_track_no_id";
                   DROP INDEX "tracks_track_no_desc_id";
                   PRAGMA user_version = 3;"#,
            )?;
            Ok(())
        })
        .unwrap();
    }
    let db = LibraryDatabase::open(&path).unwrap();
    let (version, indexes): (i32, Vec<String>) = db
        .with_conn(|conn| {
            let version = conn.query_row("PRAGMA user_version", (), |row| row.get(0))?;
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'",
            )?;
            let names = stmt
                .query_map((), |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((version, names))
        })
        .unwrap();
    assert_eq!(version, CURRENT_SCHEMA_VERSION);
    assert!(version >= 4);
    for dropped in DROPPED_INDEXES {
        assert!(!indexes.iter().any(|name| name == dropped), "{dropped}");
    }
    for added in [
        "worklist_tracks_track_worklist",
        "tracks_container_id",
        "tracks_disc_no_id",
        "tracks_disc_no_desc_id",
        "tracks_track_no_id",
        "tracks_track_no_desc_id",
    ] {
        assert!(indexes.iter().any(|name| name == added), "{added}");
    }
    let repo = LibraryRepository::new(db.clone());
    assert_eq!(
        repo.worklist_track_ids(db.default_worklist_id())
            .unwrap()
            .len(),
        10
    );
}

#[test]
fn v4_databases_migrate_to_v5_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v4.db");
    {
        let db = LibraryDatabase::open(&path).unwrap();
        let (repo, ids) = seeded(&db, 12);
        repo.add_tracks_to_worklist(db.default_worklist_id(), &ids)
            .unwrap();
        // Rewind to the v4 index set by recreating the five indexes dropped in v5.
        db.with_conn(|conn| {
            conn.execute_batch(
                r#"CREATE INDEX "tracks_artist_key_idx" ON "tracks" ("artist_key");
                   CREATE INDEX "tracks_artist_id" ON "tracks" ("artist_id");
                   CREATE INDEX "tracks_artist_fields" ON "tracks" ("artist", "album", "album_artist");
                   CREATE INDEX "tracks_album_key_page" ON "tracks" (
                     "album_key", "album", "album_artist", "artist", "album_fold",
                     "group_artist_fold", "year", "has_cover", "duration_ms", "added_at"
                   ) WHERE "album_key" IS NOT NULL AND "album_key" != '';
                   CREATE INDEX "tracks_summary_cover" ON "tracks" (
                     "missing", "scan_error", "has_cover", "added_at", "duration_ms", "size",
                     "title", "artist", "album", "album_artist", "genre", "year", "track_no"
                   );
                   PRAGMA user_version = 4;"#,
            )?;
            Ok(())
        })
        .unwrap();
    }
    let db = LibraryDatabase::open(&path).unwrap();
    let (version, indexes): (i32, Vec<String>) = db
        .with_conn(|conn| {
            let version = conn.query_row("PRAGMA user_version", (), |row| row.get(0))?;
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'",
            )?;
            let names = stmt
                .query_map((), |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((version, names))
        })
        .unwrap();
    assert_eq!(version, CURRENT_SCHEMA_VERSION);
    assert_eq!(CURRENT_SCHEMA_VERSION, 5);
    for dropped in DROPPED_INDEXES {
        assert!(!indexes.iter().any(|name| name == dropped), "{dropped}");
    }
    for kept in [
        "tracks_artist_idx",
        "tracks_added_at_idx",
        "tracks_container_id",
        "tracks_container_path_id",
        "tracks_id_facet_cover",
    ] {
        assert!(indexes.iter().any(|name| name == kept), "{kept}");
    }
    let repo = LibraryRepository::new(db);
    assert_eq!(repo.view_counts(None).unwrap().all, 12);
    assert_eq!(repo.overview(None).unwrap().total_tracks, 12);
}
