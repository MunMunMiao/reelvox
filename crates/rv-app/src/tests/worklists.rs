//! Service-level tests for the worklist id, membership, paste and reorder APIs, the blocking
//! bridge and event coalescing.

use std::collections::BTreeMap;

use rv_core::{
    BackendEvent, LibraryChangeReason, LibraryQuery, PasteMode, PasteTracksParams,
    ReorderWorklistParams, RpcErrorCode, SettingsChangedPayload, SettingsKey, SortDir, SortField,
    SortSpec, WorklistMembershipCount, WorklistReorder, WorkspaceState,
};
use rv_db::NewTrack;
use tokio::sync::broadcast;

use super::support::open_app;
use crate::AppService;

pub(super) fn track(index: usize) -> NewTrack {
    let path = format!("/library/{index:06}.flac");
    NewTrack {
        track_key: format!("file:{path}"),
        path,
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 1_000,
        mtime: 1,
        container: if index.is_multiple_of(3) {
            "mp3"
        } else {
            "flac"
        }
        .to_owned(),
        codec: "flac".to_owned(),
        duration_ms: 1_000,
        bitrate: None,
        sample_rate: None,
        channels: None,
        bit_depth: None,
        title: Some(format!("Track {index:06}")),
        artist: Some(format!("Artist {}", index % 7)),
        album: Some(format!("Album {}", index % 11)),
        album_artist: None,
        genre: None,
        year: None,
        track_no: Some((index % 12) as i64 + 1),
        track_total: None,
        disc_no: Some(1),
        disc_total: None,
        comment: None,
        has_cover: false,
        cover_hash: None,
        tags: BTreeMap::new(),
        writable: true,
        scan_error: None,
    }
}

/// `count` tracks, all in the default worklist in id order.
pub(super) fn seed(app: &AppService, count: usize) -> Vec<i64> {
    let tracks: Vec<NewTrack> = (0..count).map(track).collect();
    let report = app.repo().upsert_tracks(&tracks).expect("seed tracks");
    let ids: Vec<i64> = tracks
        .iter()
        .map(|track| report.track_ids_by_key[&track.track_key])
        .collect();
    app.repo()
        .add_tracks_to_worklist(app.db().default_worklist_id(), &ids)
        .expect("fill default worklist");
    ids
}

fn library_events(
    rx: &mut broadcast::Receiver<BackendEvent>,
) -> Vec<(LibraryChangeReason, Vec<i64>)> {
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let BackendEvent::LibraryChanged(payload) = event {
            events.push((payload.reason, payload.track_ids));
        }
    }
    events
}

#[test]
fn id_lists_and_membership_counts_come_from_the_service() {
    let test = open_app();
    let app = &test.app;
    let ids = seed(app, 30);
    let home = app.db().default_worklist_id();
    let other = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Other".to_owned(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap()
        .id;
    app.add_tracks(&rv_core::WorklistTracksParams {
        worklist_id: other,
        track_ids: ids[..5].to_vec(),
    })
    .unwrap();

    assert_eq!(app.worklist_track_ids_blocking(home).unwrap(), ids);
    assert_eq!(
        app.worklist_track_ids_blocking(999_999).unwrap_err().code,
        RpcErrorCode::NotFound
    );
    let query = LibraryQuery {
        worklist_id: Some(home),
        sort: Some(SortSpec {
            field: SortField::Title,
            dir: SortDir::Desc,
        }),
        ..LibraryQuery::default()
    };
    let mut descending = ids.clone();
    descending.reverse();
    assert_eq!(app.query_track_ids_blocking(&query).unwrap(), descending);
    let invalid = LibraryQuery {
        filters: Some(rv_core::LibraryFilters {
            min_bitrate: Some(-1.0),
            ..Default::default()
        }),
        ..LibraryQuery::default()
    };
    assert_eq!(
        app.query_track_ids_blocking(&invalid).unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        app.worklist_membership_counts_blocking(&ids[..10]).unwrap(),
        [
            WorklistMembershipCount {
                worklist_id: home,
                track_count: 10
            },
            WorklistMembershipCount {
                worklist_id: other,
                track_count: 5
            },
        ]
    );
}

#[tokio::test]
async fn async_forms_run_the_database_work_on_the_blocking_pool() {
    let test = open_app();
    let app = test.app.clone();
    let ids = seed(&app, 12);
    let home = app.db().default_worklist_id();

    let caller = std::thread::current().id();
    let worker = app
        .run_blocking(|_| Ok(std::thread::current().id()))
        .await
        .unwrap();
    assert_ne!(
        caller, worker,
        "#[tokio::test] runs on one thread; the work must not"
    );

    assert_eq!(app.worklist_track_ids(home).await.unwrap(), ids);
    let by_position = LibraryQuery {
        worklist_id: Some(home),
        sort: Some(SortSpec {
            field: SortField::WorklistPosition,
            dir: SortDir::Asc,
        }),
        ..LibraryQuery::default()
    };
    assert_eq!(app.query_track_ids(by_position).await.unwrap(), ids);
    assert_eq!(
        app.worklist_membership_counts(ids.clone()).await.unwrap(),
        [WorklistMembershipCount {
            worklist_id: home,
            track_count: 12
        }]
    );
    let mut next = ids.clone();
    next.swap(0, 11);
    let reordered = app
        .reorder_worklist(ReorderWorklistParams {
            worklist_id: home,
            reorder: WorklistReorder::Exact {
                ordered_track_ids: next.clone(),
            },
        })
        .await
        .unwrap();
    assert_eq!(reordered.previous_order, ids);
    assert_eq!(reordered.order, next);

    let target = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Target".to_owned(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap()
        .id;
    let pasted = app
        .paste_worklist_tracks(PasteTracksParams {
            target_worklist_id: target,
            source_worklist_id: home,
            mode: PasteMode::Copy,
            track_ids: ids[..3].to_vec(),
            insert_after_track_id: None,
            view_order: None,
        })
        .await
        .unwrap();
    assert_eq!(pasted.order, ids[..3]);
}

#[test]
fn run_blocking_runs_inline_without_a_runtime() {
    let test = open_app();
    let caller = std::thread::current().id();
    let worker =
        futures::executor::block_on(test.app.run_blocking(|_| Ok(std::thread::current().id())))
            .unwrap();
    assert_eq!(caller, worker);
}

#[test]
fn paste_emits_one_event_and_rolls_back_completely_on_failure() {
    let test = open_app();
    let app = &test.app;
    let ids = seed(app, 20);
    let home = app.db().default_worklist_id();
    let target = app
        .create_worklist(&rv_core::CreateWorklistParams {
            name: "Target".to_owned(),
            insert_at: None,
            watched_root_path: None,
            column_preset_id: None,
        })
        .unwrap()
        .id;
    app.add_tracks(&rv_core::WorklistTracksParams {
        worklist_id: target,
        track_ids: ids[..4].to_vec(),
    })
    .unwrap();
    let mut rx = app.subscribe_events();

    let cut = PasteTracksParams {
        target_worklist_id: target,
        source_worklist_id: home,
        mode: PasteMode::Cut,
        track_ids: vec![ids[10], ids[2], ids[11]],
        insert_after_track_id: Some(ids[1]),
        view_order: None,
    };
    app.db()
        .with_conn(|conn| {
            conn.execute_batch(&format!(
                "CREATE TRIGGER fail_cut BEFORE DELETE ON worklist_tracks
                 WHEN old.worklist_id = {home}
                 BEGIN SELECT RAISE(ABORT, 'cut failed for test'); END;"
            ))?;
            Ok(())
        })
        .unwrap();
    let error = app.paste_worklist_tracks_blocking(&cut).unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert!(library_events(&mut rx).is_empty());
    assert_eq!(app.worklist_track_ids_blocking(target).unwrap(), ids[..4]);
    assert_eq!(app.worklist_track_ids_blocking(home).unwrap(), ids);

    app.db()
        .with_conn(|conn| {
            conn.execute_batch("DROP TRIGGER fail_cut")?;
            Ok(())
        })
        .unwrap();
    let result = app.paste_worklist_tracks_blocking(&cut).unwrap();
    assert_eq!(result.inserted_track_ids, [ids[10], ids[11]]);
    assert_eq!(result.removed_from_source, 3);
    assert_eq!(
        result.order,
        [ids[0], ids[1], ids[10], ids[11], ids[2], ids[3]]
    );
    assert_eq!(
        library_events(&mut rx),
        [(LibraryChangeReason::Worklists, cut.track_ids.clone())]
    );

    // Nothing to do, nothing announced.
    let copy_again = PasteTracksParams {
        mode: PasteMode::Copy,
        ..cut
    };
    app.paste_worklist_tracks_blocking(&copy_again).unwrap();
    assert!(library_events(&mut rx).is_empty());
}

#[test]
fn reorder_announces_only_repositioned_tracks_and_rejects_stale_orders() {
    let test = open_app();
    let app = &test.app;
    let ids = seed(app, 50);
    let home = app.db().default_worklist_id();
    let mut rx = app.subscribe_events();

    let mut next = ids.clone();
    let first = next.remove(0);
    next.push(first);
    let moved = app
        .reorder_worklist_blocking(&ReorderWorklistParams {
            worklist_id: home,
            reorder: WorklistReorder::Exact {
                ordered_track_ids: next.clone(),
            },
        })
        .unwrap();
    assert_eq!(moved.repositioned_track_ids, [first]);
    assert_eq!(
        library_events(&mut rx),
        [(LibraryChangeReason::Worklists, vec![first])]
    );
    assert_eq!(app.worklist_track_ids_blocking(home).unwrap(), next);

    let stale = app
        .reorder_worklist_blocking(&ReorderWorklistParams {
            worklist_id: home,
            reorder: WorklistReorder::Exact {
                ordered_track_ids: ids[1..].to_vec(),
            },
        })
        .unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::Conflict);
    assert!(library_events(&mut rx).is_empty());
    assert_eq!(app.worklist_track_ids_blocking(home).unwrap(), next);
}

#[test]
fn batched_library_events_merge_ids_in_order_without_rescanning() {
    let test = open_app();
    let app = &test.app;
    let mut rx = app.subscribe_events();
    app.reset_telemetry();
    app.with_batched_events(|| {
        app.library_changed(LibraryChangeReason::Worklists, vec![1, 2]);
        app.emit_workspace(WorkspaceState::default(), "win1");
        app.library_changed(LibraryChangeReason::Worklists, vec![2, 3]);
        app.library_changed(LibraryChangeReason::Edit, vec![9]);
        app.emit(BackendEvent::SettingsChanged(SettingsChangedPayload {
            keys: vec![SettingsKey::Theme],
            revision: 5,
        }));
        app.emit_workspace(WorkspaceState::default(), "win1");
        app.library_changed(LibraryChangeReason::Worklists, vec![3, 4, 1]);
        app.emit(BackendEvent::SettingsChanged(SettingsChangedPayload {
            keys: vec![SettingsKey::Theme, SettingsKey::Locale],
            revision: 4,
        }));
        // 10 000 events of 10 ids each: linear in the ids with the running set.
        for chunk in (100..100_100).collect::<Vec<i64>>().chunks(10) {
            app.library_changed(LibraryChangeReason::Import, chunk.to_vec());
        }
    });
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(events.len(), 5, "{events:#?}");
    match &events[0] {
        BackendEvent::LibraryChanged(payload) => {
            assert_eq!(payload.reason, LibraryChangeReason::Worklists);
            assert_eq!(payload.track_ids, [1, 2, 3, 4]);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(
        matches!(&events[1], BackendEvent::LibraryChanged(payload) if payload.track_ids == [9])
    );
    match &events[2] {
        BackendEvent::SettingsChanged(payload) => {
            assert_eq!(payload.keys, [SettingsKey::Theme, SettingsKey::Locale]);
            assert_eq!(
                payload.revision, 5,
                "a merged event carries the newest revision"
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    // The superseded workspace update left no gap and the newest one moved to its place.
    assert!(matches!(&events[3], BackendEvent::WorkspaceChanged(_)));
    match &events[4] {
        BackendEvent::LibraryChanged(payload) => {
            assert_eq!(payload.reason, LibraryChangeReason::Import);
            assert_eq!(payload.track_ids.len(), 100_000);
            assert_eq!(payload.track_ids.first(), Some(&100));
            assert_eq!(payload.track_ids.last(), Some(&100_099));
        }
        other => panic!("unexpected {other:?}"),
    }
    let snapshot = app.telemetry_snapshot();
    assert_eq!(snapshot.events.emitted_count, 5);
    assert_eq!(snapshot.events.coalesced_count, 2 + 1 + 1 + 9_999);
}
