use std::sync::{Arc, mpsc};
use std::time::Duration;

use rv_core::{
    LibraryQuery, PasteMode, PasteTracksParams, ReorderWorklistParams, RpcErrorCode,
    WorklistReorder,
};

use super::support::open_app;
use super::worklists::seed;

#[tokio::test]
async fn library_session_drops_stale_loads_and_loads_with_optional_counts() {
    let test = open_app();
    let app = &test.app;
    let ids = seed(app, 6);
    let session = app.library_session();

    // Validation rejects bad worklistId / limit / offset / secondary sorts without bumping seq.
    assert_eq!(
        session
            .load_page(
                LibraryQuery {
                    worklist_id: Some(0),
                    ..LibraryQuery::default()
                },
                false,
            )
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        session
            .load_page(
                LibraryQuery {
                    offset: Some(-1),
                    ..LibraryQuery::default()
                },
                false,
            )
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(session.current_load_sequence(), 0);

    // `fetch_counts = false` omits counts and overview; `true` includes them.
    let without_counts = session
        .load_page(LibraryQuery::default(), false)
        .await
        .unwrap();
    assert_eq!(without_counts.page.rows.len(), ids.len());
    assert!(without_counts.counts.is_none());
    assert!(without_counts.overview.is_none());

    let with_counts = session
        .load_page(LibraryQuery::default(), true)
        .await
        .unwrap();
    assert_eq!(with_counts.counts.unwrap().all, 6);
    assert_eq!(with_counts.overview.unwrap().total_tracks, 6);

    // Deterministic stale-response drop: pause load #1 while load #2 supersedes it.
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let entered_tx = std::sync::Mutex::new(Some(entered_tx));
    let release_rx = std::sync::Mutex::new(Some(release_rx));
    let first_seq = session.current_load_sequence() + 1;
    session.set_load_test_hook(Some(Arc::new(move |seq| {
        if seq == first_seq {
            if let Some(tx) = entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = release_rx.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
        }
    })));

    let session_app = app.clone();
    let first_task = tokio::spawn(async move {
        session_app
            .library_session()
            .load_page(LibraryQuery::default(), true)
            .await
    });
    tokio::task::spawn_blocking(move || {
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    })
    .await
    .unwrap();

    let second = session
        .load_page(LibraryQuery::default(), false)
        .await
        .unwrap();
    assert_eq!(second.sequence, first_seq + 1);
    release_tx.send(()).unwrap();
    session.set_load_test_hook(None);

    let first_err = first_task.await.unwrap().unwrap_err();
    assert_eq!(first_err.code, RpcErrorCode::Cancelled);
}

#[tokio::test]
async fn library_session_atomic_paste_and_reorder_return_revisions_and_reject_conflicts() {
    let test = open_app();
    let app = &test.app;
    let ids = seed(app, 6);
    let home = app.db().default_worklist_id();
    let target = app.repo().create_worklist("Target", None).unwrap().id;
    let session = app.library_session();

    let before_rev = session.current_write_revision();
    let paste_out = session
        .paste_tracks(PasteTracksParams {
            target_worklist_id: target,
            source_worklist_id: home,
            mode: PasteMode::Copy,
            track_ids: vec![ids[0], ids[2], ids[4]],
            insert_after_track_id: None,
            view_order: None,
        })
        .await
        .unwrap();
    assert_eq!(
        paste_out.result.inserted_track_ids,
        [ids[0], ids[2], ids[4]]
    );
    assert!(paste_out.revision > before_rev);
    assert_eq!(session.current_write_revision(), paste_out.revision);

    // Reload started after paste carries matching committed revision for echo drain.
    let bundle = session
        .load_page(
            LibraryQuery {
                worklist_id: Some(target),
                ..LibraryQuery::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(bundle.write_revision, paste_out.revision);
    assert_eq!(
        bundle.page.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![ids[0], ids[2], ids[4]]
    );

    // Visible reorder validates mismatched lengths & commits revision.
    let mismatch = session
        .reorder_tracks_checked(ReorderWorklistParams {
            worklist_id: target,
            reorder: WorklistReorder::Visible {
                visible: vec![ids[0], ids[2]],
                next_visible: vec![ids[2]],
            },
        })
        .await
        .unwrap_err();
    assert_eq!(mismatch.code, RpcErrorCode::InvalidArgument);

    let reorder_out = session
        .reorder_tracks_checked(ReorderWorklistParams {
            worklist_id: target,
            reorder: WorklistReorder::Visible {
                visible: vec![ids[0], ids[4]],
                next_visible: vec![ids[4], ids[0]],
            },
        })
        .await
        .unwrap();
    assert_eq!(reorder_out.result.order, vec![ids[4], ids[2], ids[0]]);
    assert!(reorder_out.revision > paste_out.revision);

    // Overlapping reorder on the same `worklist_id` rejects with Conflict.
    let (paused_tx, paused_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let paused_tx = std::sync::Mutex::new(Some(paused_tx));
    let resume_rx = std::sync::Mutex::new(Some(resume_rx));
    app.db()
        .with_conn(|conn| {
            conn.create_scalar_function(
                "rv_pause_reorder_once",
                0,
                rusqlite::functions::FunctionFlags::empty(),
                move |_| {
                    if let Some(tx) = paused_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    if let Some(rx) = resume_rx.lock().unwrap().take() {
                        let _ = rx.recv_timeout(Duration::from_secs(5));
                    }
                    Ok(1_i64)
                },
            )?;
            conn.execute_batch(
                "CREATE TEMP TRIGGER pause_reorder BEFORE UPDATE ON worklist_tracks
                 BEGIN SELECT rv_pause_reorder_once(); END;",
            )?;
            Ok(())
        })
        .unwrap();

    let first_app = app.clone();
    let first_order = vec![ids[0], ids[4], ids[2]];
    let first_reorder = tokio::spawn(async move {
        first_app
            .library_session()
            .reorder_tracks_checked(ReorderWorklistParams {
                worklist_id: target,
                reorder: WorklistReorder::Exact {
                    ordered_track_ids: first_order,
                },
            })
            .await
    });
    tokio::task::spawn_blocking(move || {
        paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    })
    .await
    .unwrap();
    assert!(session.is_reorder_in_flight(target));

    let overlap_err = session
        .reorder_tracks_checked(ReorderWorklistParams {
            worklist_id: target,
            reorder: WorklistReorder::Exact {
                ordered_track_ids: vec![ids[2], ids[0], ids[4]],
            },
        })
        .await
        .unwrap_err();
    assert_eq!(overlap_err.code, RpcErrorCode::Conflict);

    resume_tx.send(()).unwrap();
    let completed = first_reorder.await.unwrap().unwrap();
    assert_eq!(completed.result.order, vec![ids[0], ids[4], ids[2]]);
    assert!(!session.is_reorder_in_flight(target));

    app.db()
        .with_conn(|conn| {
            conn.execute_batch("DROP TRIGGER pause_reorder")?;
            Ok(())
        })
        .unwrap();
}
