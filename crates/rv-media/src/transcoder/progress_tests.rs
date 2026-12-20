use super::*;

fn batch_fixture() -> (tempfile::TempDir, LibraryDatabase, TranscodeTracksRequest) {
    let dir = tempfile::tempdir().unwrap();
    let db = LibraryDatabase::open_in_memory().unwrap();
    let worklist_id = db.default_worklist_id();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = crate::taglib_worktree::taglib_source(
        &repo_root,
        std::env::var_os("RV_TAGLIB_SOURCE_DIR").as_deref(),
    )
    .expect("complete and pinned TagLib source")
    .join("tests/data/sinewave.flac");
    let mut ids = Vec::new();
    for index in 0..5 {
        let parent = dir.path().join(index.to_string());
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("same.flac");
        std::fs::copy(&source, &path).unwrap();
        let id = db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO tracks (path, track_key, size, mtime, container, codec, duration_ms, added_at, updated_at)
                 VALUES (?1, ?2, 0, 0, 'flac', 'flac', 0, '', '')",
                (path.to_str().unwrap(), index.to_string()),
            )?;
            Ok(conn.last_insert_rowid())
        }).unwrap();
        ids.push(id);
    }
    rv_db::LibraryRepository::new(db.clone())
        .add_tracks_to_worklist(worklist_id, &ids)
        .unwrap();
    let request = TranscodeTracksRequest {
        taglib: None,
        worklist_id,
        track_ids: ids,
        dest_dir: Some(dir.path().join("out")),
        preset_id: TranscodePresetId::Wav,
        cancel: Some(Arc::new(AtomicBool::new(false))),
        ..Default::default()
    };
    (dir, db, request)
}

#[tokio::test]
async fn progress_batch_preserves_pre_cancel_and_published_outcomes() {
    let (_dir, db, request) = batch_fixture();
    let cancel = request.cancel.as_ref().unwrap();
    cancel.store(true, Ordering::Relaxed);
    let (report, cancelled) =
        transcode_tracks_with_progress(&db, &request, |_, _| panic!("pre-cancelled batch started"))
            .await
            .unwrap();
    assert!(cancelled);
    assert!(report.outcomes.is_empty());
    assert!(!request.dest_dir.as_ref().unwrap().exists());
    assert_eq!(
        transcode_tracks(&db, &request).await.unwrap_err().code,
        TranscodeErrorCode::Cancelled
    );
    cancel.store(false, Ordering::Relaxed);
    let (report, cancelled) = transcode_tracks_with_progress(&db, &request, |processed, _| {
        if processed > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .await
    .unwrap();
    assert!(cancelled);
    assert!(report.completed > 0);
    assert_eq!(report.failed, 0);
    assert_eq!(report.outcomes.len(), report.completed as usize);
    assert_eq!(
        std::fs::read_dir(request.dest_dir.as_ref().unwrap())
            .unwrap()
            .count(),
        report.outcomes.len()
    );
    assert!(
        report
            .outcomes
            .iter()
            .all(|item| Path::new(item.output_path.as_ref().unwrap()).is_file())
    );
}

#[tokio::test]
async fn progress_batch_uses_four_workers_and_collision_safe_outputs() {
    let (_dir, db, request) = batch_fixture();
    let mut events = Vec::new();
    let (report, cancelled) = transcode_tracks_with_progress(&db, &request, |processed, path| {
        events.push((processed, path))
    })
    .await
    .unwrap();
    assert!(!cancelled);
    assert_eq!((report.completed, report.failed, report.skipped), (5, 0, 0));
    assert!(events.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    assert_eq!(events.last().unwrap().0, 5);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2);
    assert_eq!(
        events
            .iter()
            .take_while(|(count, _)| *count == 0)
            .filter(|(_, path)| path.is_some())
            .count(),
        workers
    );
    let outputs: std::collections::BTreeSet<_> = report
        .outcomes
        .iter()
        .map(|outcome| outcome.output_path.as_ref().unwrap())
        .collect();
    assert_eq!(outputs.len(), 5);
    assert_eq!(
        std::fs::read_dir(request.dest_dir.as_ref().unwrap())
            .unwrap()
            .count(),
        5
    );
    assert_eq!(
        report
            .outcomes
            .iter()
            .map(|item| item.track_id)
            .collect::<Vec<_>>(),
        request.track_ids
    );
}

#[tokio::test]
async fn skipped_tail_keeps_the_active_worker_path_visible() {
    let (_dir, db, request) = batch_fixture();
    let tracks = load_tracks_in_worklist(&db, request.worklist_id, &request.track_ids).unwrap();
    std::fs::remove_file(&tracks[4].row.path).unwrap();
    let mut events = Vec::new();
    let (report, cancelled) = transcode_tracks_with_progress(&db, &request, |processed, path| {
        events.push((processed, path))
    })
    .await
    .unwrap();
    assert!(!cancelled);
    assert_eq!((report.completed, report.failed, report.skipped), (4, 0, 1));
    let last_start = events
        .iter()
        .position(|(_, path)| path.as_deref() == Some(tracks[3].row.path.as_str()))
        .unwrap();
    assert!(
        events[last_start + 1].1.is_some(),
        "skipping a file must not hide another worker's live path"
    );
}
