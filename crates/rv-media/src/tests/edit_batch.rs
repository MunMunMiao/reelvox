use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use rv_core::{
    BatchEditRequest, BatchEditWarningKind, BatchRule, CaseMode, CoverEdit, EditSource,
    FieldAction, TrackEditPlan,
};
use rv_db::LibraryRepository;
use rv_taglib::{
    TaglibPictureInput, TaglibWriteOptions, read_audio_metadata, write_audio_metadata,
};

#[cfg(unix)]
use super::common::{ModeGuard, write_denied};
use super::common::{
    Scratch, b64, dummy_track, ffmpeg_supports_encoder, jpeg_bytes, open_db, png_bytes,
    synth_library, write_sine_wav,
};
use crate::batch_rules::{apply_batch_edit, preview_batch_edit};
use crate::metadata_edit::{
    ApplyEditsRequest, EditError, EditErrorCode, PartialEditCommit, WriteGate, apply_track_edits,
    detect_id3v2_major_version, detect_image_mime, edit_lock_path, get_edit_batch_diff,
    normalize_tag_key, target_lock_path, undo_edit_batch,
};
use crate::scanner::{ScanOptions, scan_library_root};

fn field_set(values: &[&str]) -> FieldAction {
    FieldAction::Set {
        values: values.iter().map(|value| (*value).to_owned()).collect(),
    }
}

fn plan(id: i64, fields: BTreeMap<String, FieldAction>, cover: Option<CoverEdit>) -> TrackEditPlan {
    TrackEditPlan {
        track_id: id,
        fields,
        cover,
    }
}

fn find_id(repo: &LibraryRepository, needle: &str) -> i64 {
    repo.handle()
        .with_conn(|conn| {
            conn.query_row(
                r#"SELECT "id" FROM "tracks" WHERE "path" LIKE ?1 OR "title" = ?2 ORDER BY "id" LIMIT 1"#,
                rusqlite::params![format!("%{needle}"), needle],
                |row| row.get(0),
            )
            .map_err(rv_db::DatabaseError::from)
        })
        .unwrap_or(0)
}

#[test]
fn normalizes_keys_and_detects_images_and_id3() {
    assert_eq!(
        normalize_tag_key("\u{feff}album artist\u{feff}"),
        "ALBUMARTIST"
    );
    assert_eq!(normalize_tag_key(" year "), "DATE");
    assert_eq!(normalize_tag_key("album artist"), "ALBUMARTIST");
    assert_eq!(normalize_tag_key("totaltracks"), "TRACKTOTAL");
    assert_eq!(normalize_tag_key("TITLE"), "TITLE");
    let png = png_bytes();
    assert_eq!(detect_image_mime(&png), Some("image/png"));
    assert_eq!(
        detect_image_mime(&[0xff, 0xd8, 0xff, 0xe0]),
        Some("image/jpeg")
    );
    assert_eq!(
        detect_image_mime(&[0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]),
        Some("image/webp")
    );
    assert_eq!(detect_image_mime(&[]), None);
    assert_eq!(detect_image_mime(&[1, 2, 3, 4]), None);
    assert_eq!(detect_image_mime(&vec![0; 16 * 1024 * 1024 + 1]), None);

    let scratch = Scratch::new();
    synth_library(scratch.dir.path());
    fs::write(scratch.path("tiny.mp3"), b"ID3").unwrap();
    write_audio_metadata(
        &scratch.path("track.mp3"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([("TITLE".into(), vec!["V3".into()])])),
            pictures: None,
            id3v2_version: Some(3),
        },
    )
    .unwrap();
    assert_eq!(detect_id3v2_major_version(&scratch.path("track.mp3")), 3);
    assert_eq!(detect_id3v2_major_version(&scratch.path("tiny.mp3")), 4);
    assert_eq!(detect_id3v2_major_version(&scratch.path("track.flac")), 4);
    assert_eq!(detect_id3v2_major_version(&scratch.path("missing.mp3")), 4);
}

#[tokio::test]
async fn cover_keep_and_replacement_undo_with_and_without_a_backup() {
    let scratch = Scratch::new();
    let original = scratch.path("sound.wav");
    write_sine_wav(&original, 44_100, 300);
    let file = scratch.path("song.flac");
    super::common::convert(&original, &file, &["-c:a", "flac"]);
    let initial = ["Front Cover", "Back Cover"]
        .map(|kind| TaglibPictureInput {
            data: png_bytes(),
            mime_type: Some("image/png".into()),
            description: Some(kind.into()),
            picture_type: Some(kind.into()),
        })
        .to_vec();
    write_audio_metadata(
        &file,
        &TaglibWriteOptions {
            pictures: Some(initial),
            ..Default::default()
        },
    )
    .unwrap();
    let pictures = read_audio_metadata(&file).unwrap().pictures;
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(file.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    let mut request = ApplyEditsRequest {
        taglib: None,
        source: EditSource::UiSingle,
        data_dir: scratch.path("data"),
        summary: "\u{feff}".into(),
        edits: vec![plan(
            id,
            BTreeMap::from([("TITLE".into(), field_set(&["edited"]))]),
            Some(CoverEdit::Keep),
        )],
    };
    // An agent edit must say what it did; a BOM-only summary is empty.
    request.source = EditSource::Agent;
    assert_eq!(
        apply_track_edits(&db, &request).await.unwrap_err().code,
        EditErrorCode::InvalidInput
    );
    request.source = EditSource::UiSingle;
    request.summary = "Edit title".into();
    let edit = apply_track_edits(&db, &request).await.unwrap();
    assert_eq!(read_audio_metadata(&file).unwrap().pictures, pictures);
    undo_edit_batch(&db, edit.batch_id).await.unwrap();
    assert_eq!(read_audio_metadata(&file).unwrap().pictures, pictures);

    let jpeg = jpeg_bytes();
    let node_base64 = b64(&jpeg)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_");
    request.edits = vec![plan(
        id,
        BTreeMap::new(),
        Some(CoverEdit::SetBase64 {
            base64: format!(" \n{node_base64}\n "),
        }),
    )];
    let edit = apply_track_edits(&db, &request).await.unwrap();
    let replacement = read_audio_metadata(&file).unwrap().pictures;
    assert_eq!(replacement.len(), 1);
    assert_eq!(replacement[0].data, jpeg);
    let backup_path = |batch_id| -> String {
        db.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT before_cover_file FROM edit_items WHERE batch_id = ?1",
                [batch_id],
                |row| row.get(0),
            )?)
        })
        .unwrap()
    };
    let backup = backup_path(edit.batch_id);
    assert_eq!(fs::read(&backup).unwrap(), pictures[0].data);
    assert_eq!(
        undo_edit_batch(&db, edit.batch_id)
            .await
            .unwrap()
            .restored_track_ids,
        [id]
    );
    let restored = read_audio_metadata(&file).unwrap().pictures;
    assert_eq!(restored, pictures);
    assert!(
        get_edit_batch_diff(&db, edit.batch_id)
            .unwrap()
            .undone_at
            .is_some()
    );
    assert!(!std::path::Path::new(&backup).exists());

    let edit = apply_track_edits(&db, &request).await.unwrap();
    assert_eq!(read_audio_metadata(&file).unwrap().pictures, replacement);
    fs::remove_file(backup_path(edit.batch_id)).unwrap();
    assert_eq!(
        undo_edit_batch(&db, edit.batch_id).await.unwrap_err().code,
        EditErrorCode::Io
    );
    assert_eq!(read_audio_metadata(&file).unwrap().pictures, replacement);
    assert!(
        get_edit_batch_diff(&db, edit.batch_id)
            .unwrap()
            .undone_at
            .is_none()
    );
}

#[tokio::test]
async fn concurrent_undo_restores_cover_replacement_once() {
    let scratch = Scratch::new();
    let file = scratch.path("song.wav");
    write_sine_wav(&file, 44_100, 300);
    let original_cover = png_bytes();
    write_audio_metadata(
        &file,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: original_cover.clone(),
                mime_type: Some("image/png".into()),
                description: None,
                picture_type: Some("Front Cover".into()),
            }]),
            ..Default::default()
        },
    )
    .unwrap();
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(file.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    let replacement = jpeg_bytes();
    let edit = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Replace cover".into(),
            data_dir: scratch.path("data"),
            edits: vec![plan(
                id,
                BTreeMap::new(),
                Some(CoverEdit::SetBase64 {
                    base64: b64(&replacement),
                }),
            )],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        read_audio_metadata(&file).unwrap().pictures[0].data,
        replacement
    );

    // Hold the path lock until both calls wait on it: each has then read the batch as not yet
    // undone, so only the check under the lock stops a second restore. A call reaches the lock
    // when its own database read returns, so either one may win.
    let detail = repo.get_tracks(&[id]).unwrap().pop().unwrap();
    let lock_path = target_lock_path(&detail);
    let guards = crate::GLOBAL_WRITE_GATE
        .acquire_paths([lock_path.clone()])
        .await;
    let mut first = std::pin::pin!(undo_edit_batch(&db, edit.batch_id));
    let mut second = std::pin::pin!(undo_edit_batch(&db, edit.batch_id));
    tokio::select! {
        outcome = &mut first => panic!("undo finished under a held path lock: {outcome:?}"),
        outcome = &mut second => panic!("undo finished under a held path lock: {outcome:?}"),
        () = async {
            // This test's guard and both calls.
            while crate::GLOBAL_WRITE_GATE.lock_users(&lock_path).await < 3 {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    drop(guards);

    let (winner, loser) = match tokio::join!(first, second) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        outcomes => panic!("exactly one undo must succeed: {outcomes:?}"),
    };
    assert_eq!(winner.restored_track_ids, [id]);
    assert_eq!(loser.code, EditErrorCode::AlreadyUndone, "{loser}");
    assert_eq!(
        read_audio_metadata(&file).unwrap().pictures[0].data,
        original_cover
    );
    assert_eq!(
        fs::read_dir(scratch.path("data/undo-covers"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn cue_undo_verifies_backup_before_replacing_sheet_and_keeps_permissions() {
    let scratch = Scratch::new();
    write_sine_wav(&scratch.path("song.wav"), 44_100, 400);
    let cue = scratch.path("song.cue");
    let original = b"FILE \"song.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n";
    fs::write(&cue, original).unwrap();
    #[cfg(unix)]
    super::common::set_mode(&cue, 0o640);
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let sheet = crate::parse_cue_sheet(&cue).await.unwrap();
    let tracks = crate::cue_sheet_to_new_tracks(&sheet);
    let track_id = repo.upsert_tracks(&tracks).unwrap().track_ids_by_key[&tracks[0].track_key];
    let edit = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "rename".into(),
            data_dir: scratch.path("data"),
            edits: vec![plan(
                track_id,
                BTreeMap::from([("TITLE".into(), field_set(&["New title"]))]),
                None,
            )],
        },
    )
    .await
    .unwrap();
    let edited = fs::read(&cue).unwrap();
    assert_ne!(edited, original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&cue).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    db.with_conn(|conn| {
        conn.execute("UPDATE edit_items SET before = json_set(before, '$.rawBase64', ?1) WHERE batch_id = ?2",
            rusqlite::params![b64(b"invalid cue contents"), edit.batch_id])?;
        Ok(())
    }).unwrap();
    assert!(undo_edit_batch(&db, edit.batch_id).await.is_err());
    assert_eq!(fs::read(&cue).unwrap(), edited);
    assert!(
        get_edit_batch_diff(&db, edit.batch_id)
            .unwrap()
            .undone_at
            .is_none()
    );
    db.with_conn(|conn| {
        conn.execute("UPDATE edit_items SET before = json_set(before, '$.rawBase64', ?1) WHERE batch_id = ?2",
            rusqlite::params![b64(original), edit.batch_id])?;
        Ok(())
    }).unwrap();
    fs::remove_file(&cue).unwrap();
    assert_eq!(
        undo_edit_batch(&db, edit.batch_id)
            .await
            .unwrap()
            .restored_track_ids,
        [track_id]
    );
    assert_eq!(fs::read(&cue).unwrap(), original);
    assert_eq!(
        repo.get_tracks(&[track_id]).unwrap()[0].row.title,
        tracks[0].title
    );
}

#[tokio::test]
async fn tag_aliases_follow_json_order_at_the_edit_entrypoint() {
    let scratch = Scratch::new();
    let file = scratch.path("song.wav");
    write_sine_wav(&file, 44_100, 300);
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(file.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    for (fields, expected) in [
        (
            r#""YEAR":{"kind":"set","values":["1999"]},"DATE":{"kind":"set","values":["2001"]}"#,
            "2001",
        ),
        (
            r#""DATE":{"kind":"set","values":["2001"]},"YEAR":{"kind":"set","values":["1999"]}"#,
            "1999",
        ),
        (
            r#""DATE":{"kind":"set","values":["2005"]},"YEAR":{"kind":"keep"}"#,
            "2005",
        ),
    ] {
        let value: serde_json::Value =
            serde_json::from_str(&format!(r#"{{"trackId":{id},"fields":{{{fields}}}}}"#)).unwrap();
        let edit = serde_json::from_value::<TrackEditPlan>(value).unwrap();
        apply_track_edits(
            &db,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::UiSingle,
                summary: "change date".into(),
                data_dir: scratch.path("data"),
                edits: vec![edit],
            },
        )
        .await
        .unwrap();
        assert_eq!(
            read_audio_metadata(&file).unwrap().properties["DATE"],
            [expected]
        );
        assert_eq!(
            repo.get_tracks(&[id]).unwrap()[0].row.year,
            Some(expected.parse().unwrap())
        );
    }
}

#[tokio::test]
async fn ui_edits_store_no_prose_and_the_diff_names_the_edited_title() {
    let scratch = Scratch::new();
    let file = scratch.path("song.wav");
    write_sine_wav(&file, 44_100, 300);
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(file.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    let request = |source, summary: &str, title: &str| ApplyEditsRequest {
        taglib: None,
        source,
        summary: summary.into(),
        data_dir: scratch.path("data"),
        edits: vec![plan(
            id,
            BTreeMap::from([("TITLE".into(), field_set(&[title]))]),
            None,
        )],
    };

    // A UI single-track edit may store no summary: history localizes it when shown.
    let applied = apply_track_edits(&db, &request(EditSource::UiSingle, "", "Morning"))
        .await
        .unwrap();
    let diff = get_edit_batch_diff(&db, applied.batch_id).unwrap();
    assert_eq!(diff.source, EditSource::UiSingle);
    assert_eq!(diff.summary, "");
    assert_eq!(diff.items[0].title.as_deref(), Some("Morning"));

    // Clearing the title still names the edit by the title it removed.
    let cleared = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            edits: vec![plan(
                id,
                BTreeMap::from([("TITLE".into(), FieldAction::Clear)]),
                None,
            )],
            ..request(EditSource::UiSingle, "", "")
        },
    )
    .await
    .unwrap();
    let diff = get_edit_batch_diff(&db, cleared.batch_id).unwrap();
    assert_eq!(diff.items[0].title.as_deref(), Some("Morning"));

    // An agent must still say what it did.
    let error = apply_track_edits(&db, &request(EditSource::Agent, " ", "Evening"))
        .await
        .unwrap_err();
    assert_eq!(error.code, EditErrorCode::InvalidInput, "{error}");
}

#[tokio::test]
async fn file_undo_indexes_completed_restores_before_rejecting_unsaved_snapshot_fields() {
    let scratch = Scratch::new();
    let failing = scratch.path("failing.wav");
    let restored = scratch.path("restored.wav");
    for path in [&failing, &restored] {
        write_sine_wav(path, 44_100, 300);
    }
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let tracks = [&failing, &restored].map(|path| dummy_track(path.to_str().unwrap()));
    let ids = repo.upsert_tracks(&tracks).unwrap();
    let [failing_id, restored_id] = tracks.map(|track| ids.track_ids_by_key[&track.track_key]);
    let edit = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "change title".into(),
            data_dir: scratch.path("data"),
            edits: [failing_id, restored_id]
                .map(|id| {
                    plan(
                        id,
                        BTreeMap::from([("TITLE".into(), field_set(&["current"]))]),
                        None,
                    )
                })
                .into(),
        },
    )
    .await
    .unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE edit_items SET before = json_set(before, '$.properties.EMPTY_UNSAVED', json('[]')) WHERE batch_id = ?1 AND track_id = ?2",
            [edit.batch_id, failing_id],
        )?;
        Ok(())
    }).unwrap();
    let edited = fs::read(&failing).unwrap();
    assert_eq!(
        repo.get_tracks(&[restored_id]).unwrap()[0]
            .row
            .title
            .as_deref(),
        Some("current")
    );
    let error = undo_edit_batch(&db, edit.batch_id).await.unwrap_err();
    assert_eq!(error.code, EditErrorCode::Io);
    assert!(error.message.contains("EMPTY_UNSAVED"));
    assert_eq!(fs::read(&failing).unwrap(), edited);
    assert_eq!(
        repo.get_tracks(&[failing_id]).unwrap()[0]
            .row
            .title
            .as_deref(),
        Some("current")
    );
    assert!(
        !read_audio_metadata(&restored)
            .unwrap()
            .properties
            .contains_key("TITLE")
    );
    assert!(
        repo.get_tracks(&[restored_id]).unwrap()[0]
            .row
            .title
            .is_none()
    );
    assert!(
        get_edit_batch_diff(&db, edit.batch_id)
            .unwrap()
            .undone_at
            .is_none()
    );
}

#[cfg(unix)]
#[test]
fn cue_parsing_and_indexed_edits_reject_a_fifo_without_blocking() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;
    use std::{sync::mpsc, thread, time::Duration};

    let scratch = Scratch::new();
    let cue = scratch.path("indexed.cue");
    fs::write(&cue, b"regular file before validation").unwrap();
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let mut row = dummy_track(scratch.path("song.wav").to_str().unwrap());
    row.cue_path = Some(cue.to_str().unwrap().to_owned());
    row.cue_track_no = Some(1);
    row.track_key = format!("cue:{}#1", cue.display());
    let track_id = repo.upsert_tracks(&[row.clone()]).unwrap().track_ids_by_key[&row.track_key];
    let (send, receive) = mpsc::sync_channel(1);
    let data_dir = scratch.path("data");
    let reader = thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let guards = crate::GLOBAL_WRITE_GATE.acquire_paths([cue.clone()]).await;
            let request = ApplyEditsRequest {
                taglib: None,
                source: EditSource::UiSingle,
                summary: "Edit indexed CUE".into(),
                data_dir,
                edits: vec![plan(
                    track_id,
                    BTreeMap::from([("TITLE".into(), field_set(&["new"]))]),
                    None,
                )],
            };
            let mut edit = std::pin::pin!(apply_track_edits(&db, &request));
            // Drive the off-thread validation to completion so the edit is genuinely queued on
            // the write gate before replacing `&cue` with a FIFO.
            loop {
                poll_fn(|cx| {
                    assert!(edit.as_mut().poll(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                if crate::GLOBAL_WRITE_GATE.lock_users(&cue).await >= 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            // Replace the file after edit validation, while the write gate holds the edit.
            fs::remove_file(&cue).unwrap();
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&cue)
                    .status()
                    .unwrap()
                    .success()
            );
            drop(guards);
            let parse_error = crate::parse_cue_sheet(&cue).await.unwrap_err();
            assert_eq!(parse_error.code, crate::CueErrorCode::Io);
            let edit_error = edit.await.unwrap_err();
            assert_eq!(edit_error.code, EditErrorCode::Io);
            assert!(edit_error.message.contains("regular file"));
        });
        send.send(()).unwrap();
    });
    // Hang guard: a read that blocked on the FIFO would never return.
    receive
        .recv_timeout(Duration::from_secs(30))
        .expect("CUE reads must not block on a FIFO");
    reader.join().unwrap();
}

#[tokio::test]
async fn undo_legacy_windows_snapshots_wait_for_the_apply_edit_lock() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    for (ordinary, legacy, cue) in [
        (r"C:\Music\track.wav", r"\\?\C:\Music\track.wav", false),
        (
            r"\\server\share\album.cue",
            r"\\?\UNC\server\share\album.cue",
            true,
        ),
    ] {
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let mut track = dummy_track(if cue {
            r"\\server\share\disc.wav"
        } else {
            ordinary
        });
        let before = if cue {
            track.cue_path = Some(ordinary.into());
            track.cue_track_no = Some(1);
            track.track_key = format!("cue:{ordinary}#1");
            serde_json::json!({
                "kind": "cue", "cuePath": legacy, "cueTrackNo": 1,
                "rawBase64": "", "properties": {},
            })
        } else {
            serde_json::json!({
                "kind": "file", "path": legacy, "properties": {}, "hadCover": false,
            })
        };
        let id = repo
            .upsert_tracks(std::slice::from_ref(&track))
            .unwrap()
            .track_ids_by_key[&track.track_key];
        let detail = repo.get_tracks(&[id]).unwrap().pop().unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO edit_batches (id, source, summary, created_at) VALUES (1, 'ui-single', 'Edit', '')",
                [],
            )?;
            // A malformed after snapshot stops the undo after it acquires the lock.
            conn.execute(
                r#"INSERT INTO edit_items (batch_id, track_id, "before", "after") VALUES (1, ?1, ?2, '{}')"#,
                rusqlite::params![id, before.to_string()],
            )?;
            Ok(())
        }).unwrap();
        let apply_lock = target_lock_path(&detail);
        assert_eq!(apply_lock, PathBuf::from(ordinary));
        let guards = crate::GLOBAL_WRITE_GATE.acquire_paths([apply_lock]).await;
        let mut undo = std::pin::pin!(undo_edit_batch(&db, 1));
        poll_fn(|cx| {
            assert!(undo.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(guards);
        assert!(
            undo.await
                .unwrap_err()
                .message
                .contains("Invalid edit snapshot")
        );
    }
}

#[test]
fn windows_edit_lock_keys_are_case_insensitive() {
    let key = |path: &str| edit_lock_path(PathBuf::from(path), true);
    assert_eq!(key(r"C:\Music\track.wav"), key(r"c:\music\track.wav"));
    assert_eq!(
        key(r"\\?\UNC\Server\Share\Album.cue"),
        key(r"\\server\share\album.cue")
    );
}

#[tokio::test]
async fn auto_number_checks_global_and_per_disc_ranges_at_i64_max() {
    let scratch = Scratch::new();
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let tracks =
        ["one.flac", "two.flac"].map(|name| dummy_track(scratch.path(name).to_str().unwrap()));
    let inserted = repo.upsert_tracks(&tracks).unwrap();
    let ids = tracks.map(|track| inserted.track_ids_by_key[&track.track_key]);
    let worklist_id = db.default_worklist_id();
    repo.add_tracks_to_worklist(worklist_id, &ids).unwrap();
    for reset_per_disc in [false, true] {
        let mut request = BatchEditRequest {
            worklist_id,
            track_ids: ids.to_vec(),
            fields: BTreeMap::new(),
            rules: vec![BatchRule::AutoNumber {
                start: i64::MAX,
                pad_width: 0,
                write_total: true,
                reset_per_disc,
            }],
            cover: None,
            summary: None,
        };
        assert_eq!(
            preview_batch_edit(&db, &request).await.unwrap_err().code,
            EditErrorCode::InvalidInput
        );
        assert_eq!(
            apply_batch_edit(&db, scratch.dir.path(), &request)
                .await
                .unwrap_err()
                .code,
            EditErrorCode::InvalidInput
        );
        request.track_ids.truncate(1);
        let preview = preview_batch_edit(&db, &request).await.unwrap();
        let number = preview.items[0]
            .diffs
            .iter()
            .find(|diff| diff.key == "TRACKNUMBER")
            .unwrap();
        assert_eq!(number.after, [format!("{0}/{0}", i64::MAX)]);
    }
}

#[tokio::test]
async fn edits_formats_covers_cue_and_undo() {
    let scratch = Scratch::new();
    let root = scratch.path("lib");
    let data = scratch.path("data");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&data).unwrap();
    synth_library(&root);
    let png = png_bytes();
    fs::write(data.join("cover.png"), &png).unwrap();
    write_audio_metadata(
        &root.join("track.mp3"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([
                ("TITLE".into(), vec!["Original MP3".into()]),
                ("DATE".into(), vec!["2001".into()]),
            ])),
            pictures: None,
            id3v2_version: Some(3),
        },
    )
    .unwrap();
    write_audio_metadata(
        &root.join("track.flac"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([
                ("TITLE".into(), vec!["Original FLAC".into()]),
                ("ARTIST".into(), vec!["Old Artist".into()]),
            ])),
            pictures: Some(vec![rv_taglib::TaglibPictureInput {
                data: png.clone(),
                mime_type: Some("image/png".into()),
                description: Some("old".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: None,
        },
    )
    .unwrap();
    fs::create_dir_all(root.join("cue-set")).unwrap();
    fs::copy(root.join("track.flac"), root.join("cue-set/disc.flac")).unwrap();
    let cue_path = root.join("cue-set/album.cue");
    let original_cue = "\u{feff}REM GENRE Classical\r\nREM DATE 1995\r\nTITLE \"Cue Album\"\r\nFILE \"disc.flac\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"Prelude\"\r\n    INDEX 01 00:00:00\r\n";
    fs::write(&cue_path, original_cue).unwrap();

    let handle = open_db();
    scan_library_root(
        &handle,
        &root,
        &ScanOptions {
            worklist_id: Some(handle.default_worklist_id()),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    let repo = LibraryRepository::new(handle.clone());
    let id_mp3 = find_id(&repo, "track.mp3");
    let id_flac = find_id(&repo, "track.flac");
    let id_m4a = find_id(&repo, "track-aac.m4a");
    let id_opus = find_id(&repo, "track.opus");
    let id_aiff = find_id(&repo, "track.aiff");
    let id_wav24 = find_id(&repo, "track-24.wav");
    let include_wma = root.join("track.wma").is_file();
    let id_wma = if include_wma {
        let id = find_id(&repo, "track.wma");
        assert!(id > 0, "track.wma should scan when the file exists");
        id
    } else {
        0
    };
    let id_cue = find_id(&repo, "Prelude");
    assert!(id_mp3 > 0 && id_flac > 0 && id_m4a > 0 && id_opus > 0);
    assert!(id_aiff > 0 && id_wav24 > 0 && id_cue > 0);

    let mut edits = vec![
        plan(
            id_mp3,
            BTreeMap::from([
                ("TITLE".into(), field_set(&["夜曲 MP3"])),
                ("YEAR".into(), field_set(&["2005"])),
            ]),
            Some(CoverEdit::SetBase64 { base64: b64(&png) }),
        ),
        plan(
            id_flac,
            BTreeMap::from([
                ("TITLE".into(), field_set(&["Edited FLAC"])),
                ("ARTIST".into(), FieldAction::Clear),
                ("TRACKNUMBER".into(), field_set(&["3/12"])),
            ]),
            Some(CoverEdit::Clear),
        ),
        plan(
            id_m4a,
            BTreeMap::from([("TITLE".into(), field_set(&["Edited M4A"]))]),
            Some(CoverEdit::SetFile {
                path: data.join("cover.png").display().to_string(),
            }),
        ),
        plan(
            id_opus,
            BTreeMap::from([("TITLE".into(), field_set(&["Edited Opus"]))]),
            Some(CoverEdit::CopyFromTrack {
                source_track_id: id_m4a,
            }),
        ),
        plan(
            id_aiff,
            BTreeMap::from([("TITLE".into(), field_set(&["Edited AIFF"]))]),
            None,
        ),
        plan(
            id_wav24,
            BTreeMap::from([("TITLE".into(), field_set(&["Edited WAV24"]))]),
            None,
        ),
    ];
    if include_wma {
        edits.push(plan(
            id_wma,
            BTreeMap::from([
                ("TITLE".into(), field_set(&["WMA Edited"])),
                ("ARTIST".into(), field_set(&["A1", "A2"])),
                ("WM/Invalid".into(), field_set(&["x"])),
            ]),
            None,
        ));
    }
    let expected_updates = edits.len();
    let edited = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Multi-format metadata update".into(),
            data_dir: data.clone(),
            edits,
        },
    )
    .await
    .unwrap();
    assert_eq!(edited.updated_track_ids.len(), expected_updates);
    let mp3_bytes = fs::read(root.join("track.mp3")).unwrap();
    assert_eq!(mp3_bytes[3], 3);
    let flac_meta = read_audio_metadata(&root.join("track.flac")).unwrap();
    assert_eq!(
        flac_meta.properties.get("TITLE").map(Vec::as_slice),
        Some(["Edited FLAC".to_owned()].as_slice())
    );
    assert!(!flac_meta.properties.contains_key("ARTIST"));
    assert!(flac_meta.pictures.is_empty());
    assert_eq!(
        read_audio_metadata(&root.join("track.aiff"))
            .unwrap()
            .properties
            .get("TITLE")
            .map(Vec::as_slice),
        Some(["Edited AIFF".to_owned()].as_slice())
    );
    assert_eq!(
        read_audio_metadata(&root.join("track-24.wav"))
            .unwrap()
            .properties
            .get("TITLE")
            .map(Vec::as_slice),
        Some(["Edited WAV24".to_owned()].as_slice())
    );
    let diff = get_edit_batch_diff(&handle, edited.batch_id).unwrap();
    assert!(diff.undone_at.is_none());
    assert!(
        diff.items
            .iter()
            .any(|item| item.track_id == id_flac && item.cover_changed)
    );

    let undone = undo_edit_batch(&handle, edited.batch_id).await.unwrap();
    assert_eq!(undone.restored_track_ids.len(), expected_updates);
    let restored = read_audio_metadata(&root.join("track.flac")).unwrap();
    assert_eq!(
        restored
            .properties
            .get("TITLE")
            .and_then(|values| values.first())
            .map(String::as_str),
        Some("Original FLAC")
    );
    assert!(!restored.pictures.is_empty());
    assert_eq!(
        undo_edit_batch(&handle, edited.batch_id)
            .await
            .unwrap_err()
            .code,
        EditErrorCode::AlreadyUndone
    );
    assert_eq!(
        undo_edit_batch(&handle, 999_999).await.unwrap_err().code,
        EditErrorCode::NotFound
    );
    assert_eq!(
        get_edit_batch_diff(&handle, 999_999).unwrap_err().code,
        EditErrorCode::NotFound
    );

    let cue_edit = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Edit CUE track full fields".into(),
            data_dir: data.clone(),
            edits: vec![plan(
                id_cue,
                BTreeMap::from([
                    ("TITLE".into(), field_set(&["Prelude v2"])),
                    ("ARTIST".into(), field_set(&["Soloist"])),
                    ("ALBUM".into(), field_set(&["Cue Album v2"])),
                    ("ALBUMARTIST".into(), field_set(&["Maestro"])),
                    ("GENRE".into(), FieldAction::Clear),
                    ("DATE".into(), field_set(&["2024"])),
                ]),
                None,
            )],
        },
    )
    .await
    .unwrap();
    assert!(
        fs::read_to_string(&cue_path)
            .unwrap()
            .contains("TITLE \"Prelude v2\"")
    );
    assert!(
        !get_edit_batch_diff(&handle, cue_edit.batch_id)
            .unwrap()
            .items[0]
            .cover_changed
    );
    undo_edit_batch(&handle, cue_edit.batch_id).await.unwrap();
    assert_eq!(fs::read_to_string(&cue_path).unwrap(), original_cue);

    let jpg = jpeg_bytes();
    let replaced = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Replace cover".into(),
            data_dir: data.clone(),
            edits: vec![plan(
                id_flac,
                BTreeMap::from([("DATE".into(), field_set(&["nodigits"]))]),
                Some(CoverEdit::SetBase64 { base64: b64(&jpg) }),
            )],
        },
    )
    .await
    .unwrap();
    assert!(
        get_edit_batch_diff(&handle, replaced.batch_id)
            .unwrap()
            .items[0]
            .cover_changed
    );
    undo_edit_batch(&handle, replaced.batch_id).await.unwrap();

    // The write path enforces `rv_core::validate_tag_value` (raw policy: free text such as
    // `nodigits` above is kept, NUL is not), so RPC and agent callers cannot store what the
    // tag editors reject. Aliases are normalized first (`year` → DATE).
    for (key, value) in [
        ("DATE", "19\099"),
        ("year", "1999\0"),
        ("TRACKNUMBER", "1\0"),
        ("TITLE", "a\0b"),
    ] {
        let rejected = apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "invalid value".into(),
                data_dir: data.clone(),
                edits: vec![plan(
                    id_flac,
                    BTreeMap::from([(key.into(), field_set(&[value]))]),
                    None,
                )],
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            rejected.code,
            EditErrorCode::InvalidInput,
            "{key}={value:?}"
        );
    }

    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "empty".into(),
                data_dir: data.clone(),
                edits: vec![]
            }
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::InvalidInput
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "bad-cover".into(),
                data_dir: data.clone(),
                edits: vec![plan(
                    id_m4a,
                    BTreeMap::new(),
                    Some(CoverEdit::SetBase64 {
                        base64: b64(b"bad")
                    })
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::InvalidInput
    );
    assert!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "bad-cover".into(),
                data_dir: data,
                edits: vec![plan(
                    id_m4a,
                    BTreeMap::new(),
                    Some(CoverEdit::SetBase64 {
                        base64: b64(b"bad")
                    })
                )],
            },
        )
        .await
        .unwrap_err()
        .to_rpc_code()
            == rv_core::RpcErrorCode::CoverInvalid
    );

    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: " ".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(id_flac, BTreeMap::new(), None)],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::InvalidInput
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "missing".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(999_999, BTreeMap::new(), None)],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::NotFound
    );

    fs::copy(root.join("seed.wav"), root.join("readonly.shn")).unwrap();
    fs::copy(root.join("track.flac"), root.join("vanish-edit.flac")).unwrap();
    scan_library_root(
        &handle,
        &root,
        &ScanOptions {
            worklist_id: Some(handle.default_worklist_id()),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    let id_shn = find_id(&repo, "readonly.shn");
    let id_vanished = find_id(&repo, "vanish-edit.flac");
    assert!(
        id_shn > 0 && id_vanished > 0,
        "shn {id_shn} vanished {id_vanished}"
    );
    handle
        .with_conn_mut(|conn| {
            conn.execute(
                r#"UPDATE "tracks" SET "container" = 'shorten', "writable" = 0 WHERE "id" = ?1"#,
                [id_shn],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "shn".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_shn,
                    BTreeMap::from([("TITLE".into(), field_set(&["x"]))]),
                    None,
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::Unsupported
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "cue-cover".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(id_cue, BTreeMap::new(), Some(CoverEdit::Clear))],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::Unsupported
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "bad-cover-file".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_m4a,
                    BTreeMap::new(),
                    Some(CoverEdit::SetFile {
                        path: scratch.path("data").join("no.png").display().to_string(),
                    }),
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::Io
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "missing-copy-src".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_m4a,
                    BTreeMap::new(),
                    Some(CoverEdit::CopyFromTrack {
                        source_track_id: 999_999,
                    }),
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::NotFound
    );
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::Agent,
                summary: "coverless-copy".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_m4a,
                    BTreeMap::new(),
                    Some(CoverEdit::CopyFromTrack {
                        source_track_id: id_aiff,
                    }),
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::InvalidInput
    );

    fs::remove_file(root.join("vanish-edit.flac")).unwrap();
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::UiSingle,
                summary: "missing-file".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_vanished,
                    BTreeMap::from([("TITLE".into(), field_set(&["X"]))]),
                    None,
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::Io
    );
    fs::remove_file(&cue_path).unwrap();
    assert_eq!(
        apply_track_edits(
            &handle,
            &ApplyEditsRequest {
                taglib: None,
                source: EditSource::UiSingle,
                summary: "missing-cue".into(),
                data_dir: scratch.path("data"),
                edits: vec![plan(
                    id_cue,
                    BTreeMap::from([("TITLE".into(), field_set(&["X"]))]),
                    None,
                )],
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::Io
    );
    fs::write(&cue_path, original_cue).unwrap();

    #[cfg(unix)]
    {
        let locked = root.join("track-alac.m4a");
        let id_locked = find_id(&repo, "track-alac.m4a");
        let _guard = ModeGuard {
            path: locked.clone(),
            mode: 0o644,
        };
        super::common::set_mode(&locked, 0o444);
        if write_denied(&locked) {
            assert_eq!(
                apply_track_edits(
                    &handle,
                    &ApplyEditsRequest {
                        taglib: None,
                        source: EditSource::UiSingle,
                        summary: "locked".into(),
                        data_dir: scratch.path("data"),
                        edits: vec![plan(
                            id_locked,
                            BTreeMap::from([("TITLE".into(), field_set(&["Nope"]))]),
                            None
                        )],
                    },
                )
                .await
                .unwrap_err()
                .code,
                EditErrorCode::Permission
            );
        }

        let _cue_guard = ModeGuard {
            path: cue_path.clone(),
            mode: 0o644,
        };
        super::common::set_mode(&cue_path, 0o444);
        if write_denied(&cue_path) {
            assert_eq!(
                apply_track_edits(
                    &handle,
                    &ApplyEditsRequest {
                        taglib: None,
                        source: EditSource::UiSingle,
                        summary: "locked-cue".into(),
                        data_dir: scratch.path("data"),
                        edits: vec![plan(
                            id_cue,
                            BTreeMap::from([("TITLE".into(), field_set(&["Nope"]))]),
                            None,
                        )],
                    },
                )
                .await
                .unwrap_err()
                .code,
                EditErrorCode::Permission
            );
        }
    }
}

#[tokio::test]
async fn write_gate_serializes_overlapping_paths() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    let gate = Arc::new(WriteGate::new());
    let path = PathBuf::from("/tmp/rv-media-gate-a");
    let entered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Notify::new());
    let first = {
        let gate = Arc::clone(&gate);
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        let path = path.clone();
        tokio::spawn(async move {
            let _guards = gate.acquire_paths([path]).await;
            entered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            release.notified().await;
        })
    };
    while entered.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // Poll the overlapping acquisition directly instead of sleeping and hoping it ran: it must
    // stay pending for as long as the first holder keeps the shared path.
    let mut second = std::pin::pin!(async {
        let _guards = gate
            .acquire_paths([path, PathBuf::from("/tmp/rv-media-gate-b")])
            .await;
        entered.fetch_add(10, std::sync::atomic::Ordering::SeqCst);
    });
    for _ in 0..3 {
        poll_fn(|cx| {
            assert!(second.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        tokio::task::yield_now().await;
    }
    assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst), 1);
    release.notify_waiters();
    first.await.unwrap();
    second.await;
    assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst), 11);
}

#[tokio::test]
async fn batch_rules_preview_apply_and_large_worklist() {
    let scratch = Scratch::new();
    let root = scratch.path("batch");
    fs::create_dir_all(&root).unwrap();
    super::common::write_sine_wav(&root.join("seed.wav"), 44_100, 300);
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("01 - jay chou - moon song.flac"),
        &["-c:a", "flac"],
    );
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("02 - jay chou - star song.flac"),
        &["-c:a", "flac"],
    );
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("01 - disc two - bonus track.flac"),
        &["-c:a", "flac"],
    );
    let wma_encoded = ffmpeg_supports_encoder("wmav2");
    if wma_encoded {
        super::common::convert(
            &root.join("seed.wav"),
            &root.join("wma-track.wma"),
            &["-c:a", "wmav2"],
        );
    } else {
        fs::copy(root.join("seed.wav"), root.join("wma-track.wma")).unwrap();
    }
    fs::copy(root.join("seed.wav"), root.join("ro.shn")).unwrap();
    write_audio_metadata(
        &root.join("01 - jay chou - moon song.flac"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([("DISCNUMBER".into(), vec!["1".into()])])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    write_audio_metadata(
        &root.join("02 - jay chou - star song.flac"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([("DISCNUMBER".into(), vec!["1".into()])])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    write_audio_metadata(
        &root.join("01 - disc two - bonus track.flac"),
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([("DISCNUMBER".into(), vec!["2".into()])])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    fs::copy(
        root.join("01 - jay chou - moon song.flac"),
        root.join("disc.flac"),
    )
    .unwrap();
    fs::write(root.join("batch.cue"), "TITLE \"Batch CUE\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"   cue   song   \"\n    INDEX 01 00:00:00\n").unwrap();

    let handle = open_db();
    let repo = LibraryRepository::new(handle.clone());
    let worklist = repo.create_worklist("Batch WL", None).unwrap();
    scan_library_root(
        &handle,
        &root,
        &ScanOptions {
            worklist_id: Some(worklist.id),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    let id_f1 = find_id(&repo, "moon song.flac");
    let id_f2 = find_id(&repo, "star song.flac");
    let id_f3 = find_id(&repo, "bonus track.flac");
    let id_wma = find_id(&repo, "wma-track.wma");
    let id_shn = find_id(&repo, "ro.shn");
    assert!(id_wma > 0, "wma-track.wma was not scanned");
    if !wma_encoded {
        handle
            .with_conn_mut(|conn| {
                conn.execute(
                    r#"UPDATE "tracks" SET "container" = 'asf' WHERE "id" = ?1"#,
                    [id_wma],
                )?;
                Ok(())
            })
            .unwrap();
    }
    if id_shn > 0 {
        handle
            .with_conn_mut(|conn| {
                conn.execute(r#"UPDATE "tracks" SET "container" = 'shorten', "writable" = 0 WHERE "id" = ?1"#, [id_shn])?;
                Ok(())
            })
            .unwrap();
    }
    let id_cue = repo
        .handle()
        .with_conn(|conn| {
            conn.query_row(
                r#"SELECT "id" FROM "tracks" WHERE "title" LIKE '%cue%song%' LIMIT 1"#,
                [],
                |row| row.get(0),
            )
            .map_err(rv_db::DatabaseError::from)
        })
        .unwrap_or(0);
    assert!(id_f1 > 0 && id_cue > 0, "ids {id_f1} {id_cue}");

    let png = png_bytes();
    let warn = preview_batch_edit(
        &handle,
        &BatchEditRequest {
            worklist_id: worklist.id,
            track_ids: vec![id_wma, id_shn, id_cue],
            fields: BTreeMap::from([
                ("ARTIST".into(), field_set(&["Artist One", "Artist Two"])),
                ("CUSTOM".into(), field_set(&["Ignored On CUE"])),
            ]),
            rules: vec![
                BatchRule::TextCleanup {
                    fields: vec!["title".into()],
                    trim: true,
                    collapse_spaces: true,
                    case_mode: CaseMode::Sentence,
                },
                BatchRule::AutoNumber {
                    start: 1,
                    pad_width: 2,
                    write_total: false,
                    reset_per_disc: false,
                },
            ],
            cover: Some(CoverEdit::SetBase64 { base64: b64(&png) }),
            summary: None,
        },
    )
    .await
    .unwrap();
    assert!(
        warn.warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::ShortenReadonly)
    );
    assert!(
        warn.warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::WmaMultiValue)
    );
    assert!(
        warn.warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::CueCoverUnsupported)
    );
    assert!(
        warn.warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::CueFieldIgnored)
    );

    let applied = apply_batch_edit(
        &handle,
        &scratch.path("data"),
        &BatchEditRequest {
            worklist_id: worklist.id,
            track_ids: vec![id_f1, id_f2, id_f3, id_cue],
            fields: BTreeMap::from([("COMMENT".into(), field_set(&["Batch Applied"]))]),
            rules: vec![
                BatchRule::FilenameExtract {
                    pattern: "%track% - %artist% - %title%".into(),
                },
                BatchRule::FindReplace {
                    fields: vec!["title".into()],
                    pattern: "song".into(),
                    replacement: "ballad".into(),
                    regex: false,
                    case_sensitive: false,
                },
                BatchRule::TextCleanup {
                    fields: vec!["artist".into(), "title".into()],
                    trim: true,
                    collapse_spaces: true,
                    case_mode: CaseMode::Title,
                },
                BatchRule::AutoNumber {
                    start: 1,
                    pad_width: 2,
                    write_total: true,
                    reset_per_disc: true,
                },
            ],
            cover: Some(CoverEdit::SetBase64 { base64: b64(&png) }),
            summary: Some("rules".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.updated_track_ids.len(), 4);
    let meta = read_audio_metadata(&root.join("01 - jay chou - moon song.flac")).unwrap();
    assert_eq!(
        meta.properties.get("ARTIST").map(Vec::as_slice),
        Some(["Jay Chou".into()].as_slice())
    );
    assert_eq!(
        meta.properties.get("TITLE").map(Vec::as_slice),
        Some(["Moon Ballad".into()].as_slice())
    );
    assert_eq!(
        meta.properties.get("TRACKNUMBER").map(Vec::as_slice),
        Some(["01/02".into()].as_slice())
    );
    let bonus = read_audio_metadata(&root.join("01 - disc two - bonus track.flac")).unwrap();
    assert_eq!(
        bonus.properties.get("TRACKNUMBER").map(Vec::as_slice),
        Some(["01/01".into()].as_slice())
    );
    assert!(!meta.pictures.is_empty());
    undo_edit_batch(&handle, applied.batch_id).await.unwrap();
    assert!(
        read_audio_metadata(&root.join("01 - jay chou - moon song.flac"))
            .unwrap()
            .pictures
            .is_empty()
    );
    assert_eq!(
        get_edit_batch_diff(&handle, applied.batch_id)
            .unwrap()
            .summary,
        "rules",
        "a caller-supplied summary is kept"
    );

    // Without one, a UI batch stores no prose: readers localize it from source and count.
    let unsummarised = apply_batch_edit(
        &handle,
        &scratch.path("data"),
        &BatchEditRequest {
            worklist_id: worklist.id,
            track_ids: vec![id_f1, id_f2],
            fields: BTreeMap::from([("COMMENT".into(), field_set(&["Plain"]))]),
            rules: vec![],
            cover: None,
            summary: None,
        },
    )
    .await
    .unwrap();
    let diff = get_edit_batch_diff(&handle, unsummarised.batch_id).unwrap();
    assert_eq!(diff.source, EditSource::UiBatch);
    assert_eq!(diff.summary, "");
    assert_eq!(diff.items.len(), 2);
    undo_edit_batch(&handle, unsummarised.batch_id)
        .await
        .unwrap();

    let empty_rules = preview_batch_edit(
        &handle,
        &BatchEditRequest {
            worklist_id: worklist.id,
            track_ids: vec![],
            fields: BTreeMap::new(),
            rules: vec![],
            cover: None,
            summary: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(empty_rules.code, EditErrorCode::InvalidInput);
    let bad_regex = preview_batch_edit(
        &handle,
        &BatchEditRequest {
            worklist_id: worklist.id,
            track_ids: vec![id_f1],
            fields: BTreeMap::new(),
            rules: vec![BatchRule::FindReplace {
                fields: vec!["title".into()],
                pattern: "[".into(),
                replacement: "x".into(),
                regex: true,
                case_sensitive: true,
            }],
            cover: None,
            summary: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(bad_regex.code, EditErrorCode::InvalidInput);
    assert_eq!(
        apply_batch_edit(
            &handle,
            scratch.dir.path(),
            &BatchEditRequest {
                worklist_id: worklist.id,
                track_ids: vec![id_f1],
                fields: BTreeMap::new(),
                rules: vec![],
                cover: Some(CoverEdit::Keep),
                summary: None
            },
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::InvalidInput
    );

    let other = repo.create_worklist("Empty WL", None).unwrap();
    assert_eq!(
        preview_batch_edit(
            &handle,
            &BatchEditRequest {
                worklist_id: other.id,
                track_ids: vec![id_f1],
                fields: BTreeMap::new(),
                rules: vec![],
                cover: None,
                summary: None
            }
        )
        .await
        .unwrap_err()
        .code,
        EditErrorCode::NotFound
    );

    let mut dummies = Vec::new();
    for index in 0..501 {
        dummies.push(dummy_track(&format!("/tmp/rv-dummy-{index}.flac")));
    }
    let report = repo.upsert_tracks(&dummies).unwrap();
    let ids = report
        .track_ids_by_key
        .values()
        .copied()
        .collect::<Vec<_>>();
    repo.add_tracks_to_worklist(other.id, &ids).unwrap();
    let last = *ids.last().unwrap();
    preview_batch_edit(
        &handle,
        &BatchEditRequest {
            worklist_id: other.id,
            track_ids: vec![last],
            fields: BTreeMap::from([("TITLE".into(), FieldAction::Keep)]),
            rules: vec![],
            cover: None,
            summary: None,
        },
    )
    .await
    .expect("membership past 500 rows");
    let readonly_id = ids[0];
    handle
        .with_conn_mut(|conn| {
            conn.execute(
                r#"UPDATE "tracks" SET "missing" = 1 WHERE "id" = ?1"#,
                [last],
            )?;
            conn.execute(
                r#"UPDATE "tracks" SET "writable" = 0 WHERE "id" = ?1"#,
                [readonly_id],
            )?;
            Ok(())
        })
        .unwrap();
    let flagged = preview_batch_edit(
        &handle,
        &BatchEditRequest {
            worklist_id: other.id,
            track_ids: vec![last, readonly_id],
            fields: BTreeMap::from([("TITLE".into(), field_set(&["Flagged"]))]),
            rules: vec![],
            cover: None,
            summary: None,
        },
    )
    .await
    .unwrap();
    assert!(
        flagged
            .warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::Missing)
    );
    assert!(
        flagged
            .warnings
            .iter()
            .any(|warning| warning.kind == BatchEditWarningKind::Readonly)
    );
}

#[tokio::test]
async fn cue_invalid_patch_maps_to_invalid_input() {
    let scratch = Scratch::new();
    let cue_path = scratch.path("album.cue");
    let original = "TITLE \"Album\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Prelude\"\n    INDEX 01 00:00:00\n";
    fs::write(&cue_path, original).unwrap();
    let mut track = dummy_track(scratch.path("disc.flac").to_str().unwrap());
    track.cue_path = Some(cue_path.display().to_string());
    track.cue_track_no = Some(1);
    track.title = Some("Prelude".into());
    let handle = open_db();
    let repo = LibraryRepository::new(handle.clone());
    let report = repo.upsert_tracks(&[track]).unwrap();
    let id = *report.track_ids_by_key.values().next().unwrap();

    let error = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "reject quoted cue title".into(),
            data_dir: scratch.path("data"),
            edits: vec![plan(
                id,
                BTreeMap::from([("TITLE".into(), field_set(&["bad \" quote"]))]),
                None,
            )],
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, EditErrorCode::InvalidInput);
    assert!(
        error.message.contains("quote"),
        "message was {}",
        error.message
    );
    assert_ne!(error.code, EditErrorCode::Io);
    assert_eq!(fs::read_to_string(&cue_path).unwrap(), original);
}

#[tokio::test]
async fn apply_track_edits_commits_completed_writes_and_undo_batch_on_mid_batch_failure() {
    let scratch = Scratch::new();
    let wav_path = scratch.path("first.wav");
    write_sine_wav(&wav_path, 44_100, 300);
    let cue_path = scratch.path("album.cue");
    let original_cue = "TITLE \"Album\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Prelude\"\n    INDEX 01 00:00:00\n";
    fs::write(&cue_path, original_cue).unwrap();

    let handle = open_db();
    let repo = LibraryRepository::new(handle.clone());
    let first_track = dummy_track(wav_path.to_str().unwrap());
    let mut cue_track = dummy_track(scratch.path("disc.flac").to_str().unwrap());
    cue_track.cue_path = Some(cue_path.display().to_string());
    cue_track.cue_track_no = Some(1);
    cue_track.title = Some("Prelude".into());
    let up = repo
        .upsert_tracks(&[first_track.clone(), cue_track.clone()])
        .unwrap();
    let first_id = up.track_ids_by_key[&first_track.track_key];
    let cue_id = up.track_ids_by_key[&cue_track.track_key];

    let err = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "partial batch".into(),
            data_dir: scratch.path("data"),
            edits: vec![
                plan(
                    first_id,
                    BTreeMap::from([("TITLE".into(), field_set(&["Committed First"]))]),
                    Some(CoverEdit::SetBase64 {
                        base64: b64(&png_bytes()),
                    }),
                ),
                plan(
                    cue_id,
                    BTreeMap::from([("TITLE".into(), field_set(&["bad \" quote"]))]),
                    None,
                ),
            ],
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, EditErrorCode::InvalidInput);

    // First track was already updated on disk; DB must reflect it and record a reversible batch.
    assert_eq!(
        repo.get_tracks(&[first_id]).unwrap()[0]
            .row
            .title
            .as_deref(),
        Some("Committed First")
    );
    let batches: Vec<i64> = handle
        .with_conn(|conn| {
            let mut stmt = conn.prepare(r#"SELECT "id" FROM "edit_batches" ORDER BY "id" ASC"#)?;
            let ids = stmt
                .query_map((), |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ids)
        })
        .unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(
        err.partial,
        Some(PartialEditCommit::Apply {
            batch_id: batches[0],
            updated_track_ids: vec![first_id],
            unsaved_warnings: Vec::new(),
        })
    );
    let rpc_payload = err.to_rpc_payload();
    let detail_json = rpc_payload.detail.as_deref().expect("partial RPC detail");
    let decoded_partial: PartialEditCommit = serde_json::from_str(detail_json).unwrap();
    assert_eq!(Some(decoded_partial), err.partial);
    assert_eq!(EditError::io("plain failure").to_rpc_payload().detail, None);
    let undone = undo_edit_batch(&handle, batches[0]).await.unwrap();
    assert_eq!(undone.restored_track_ids, vec![first_id]);
    assert!(repo.get_tracks(&[first_id]).unwrap()[0].row.title.is_none());
}

#[tokio::test]
async fn apply_track_edits_caches_set_file_and_invalidates_copy_from_track_on_source_mutation() {
    let scratch = Scratch::new();
    let src_wav = scratch.path("src.wav");
    let dst1_wav = scratch.path("dst1.wav");
    let dst2_wav = scratch.path("dst2.wav");
    write_sine_wav(&src_wav, 44_100, 300);
    write_sine_wav(&dst1_wav, 44_100, 300);
    write_sine_wav(&dst2_wav, 44_100, 300);
    write_audio_metadata(
        &src_wav,
        &TaglibWriteOptions {
            pictures: Some(vec![TaglibPictureInput {
                data: png_bytes(),
                mime_type: Some("image/png".into()),
                description: None,
                picture_type: Some("Front Cover".into()),
            }]),
            ..Default::default()
        },
    )
    .unwrap();

    let handle = open_db();
    let repo = LibraryRepository::new(handle.clone());
    let src_track = dummy_track(src_wav.to_str().unwrap());
    let dst1_track = dummy_track(dst1_wav.to_str().unwrap());
    let dst2_track = dummy_track(dst2_wav.to_str().unwrap());
    let up = repo
        .upsert_tracks(&[src_track.clone(), dst1_track.clone(), dst2_track.clone()])
        .unwrap();
    let src_id = up.track_ids_by_key[&src_track.track_key];
    let dst1_id = up.track_ids_by_key[&dst1_track.track_key];
    let dst2_id = up.track_ids_by_key[&dst2_track.track_key];

    // Copy original PNG cover onto dst1, replace src's cover with JPEG, then copy onto dst2:
    // dst1 must keep PNG and dst2 must receive JPEG (CopyFromTrack cache invalidated on src edit).
    let result = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "copy invalidate copy".into(),
            data_dir: scratch.path("data"),
            edits: vec![
                plan(
                    dst1_id,
                    BTreeMap::new(),
                    Some(CoverEdit::CopyFromTrack {
                        source_track_id: src_id,
                    }),
                ),
                plan(
                    src_id,
                    BTreeMap::new(),
                    Some(CoverEdit::SetBase64 {
                        base64: b64(&jpeg_bytes()),
                    }),
                ),
                plan(
                    dst2_id,
                    BTreeMap::new(),
                    Some(CoverEdit::CopyFromTrack {
                        source_track_id: src_id,
                    }),
                ),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(result.updated_track_ids, vec![dst1_id, src_id, dst2_id]);
    assert_eq!(
        read_audio_metadata(&dst1_wav).unwrap().pictures[0].data,
        png_bytes()
    );
    assert_eq!(
        read_audio_metadata(&dst2_wav).unwrap().pictures[0].data,
        jpeg_bytes()
    );
}

#[tokio::test]
async fn apply_track_edits_and_undo_handle_over_500_tracks_in_batched_transactions() {
    let scratch = Scratch::new();
    let cover_file = scratch.path("cover.png");
    fs::write(&cover_file, png_bytes()).unwrap();
    let mut tracks = Vec::with_capacity(550);
    for i in 0..550 {
        let p = scratch.path(&format!("batch_{i:04}.wav"));
        write_sine_wav(&p, 44_100, 100);
        tracks.push(dummy_track(p.to_str().unwrap()));
    }
    let handle = open_db();
    let repo = LibraryRepository::new(handle.clone());
    let up = repo.upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = tracks
        .iter()
        .map(|row| up.track_ids_by_key[&row.track_key])
        .collect();
    let cover_path = cover_file.to_string_lossy().into_owned();
    let edits: Vec<TrackEditPlan> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            plan(
                id,
                BTreeMap::from([("TITLE".into(), field_set(&[&format!("Edited {i}")]))]),
                Some(CoverEdit::SetFile {
                    path: cover_path.clone(),
                }),
            )
        })
        .collect();

    let applied = apply_track_edits(
        &handle,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "550 track batch".into(),
            data_dir: scratch.path("data"),
            edits,
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.updated_track_ids.len(), 550);

    handle.reset_telemetry();
    let undone = undo_edit_batch(&handle, applied.batch_id).await.unwrap();
    let snap = handle.telemetry_snapshot();
    assert_eq!(undone.restored_track_ids.len(), 550);
    assert!(
        snap.sqlite.transaction_count <= 4,
        "expected batched undo SQLite transactions, got {}",
        snap.sqlite.transaction_count
    );
    assert!(repo.get_tracks(&[ids[549]]).unwrap()[0].row.title.is_none());
}

#[tokio::test]
async fn a_shared_cover_is_backed_up_once_per_image_and_every_track_undoes() {
    let scratch = Scratch::new();
    let seed = scratch.path("seed.wav");
    write_sine_wav(&seed, 44_100, 200);
    let album = TaglibPictureInput {
        data: png_bytes(),
        mime_type: Some("image/png".into()),
        description: Some(String::new()),
        picture_type: Some("Front Cover".into()),
    };
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let mut ids = Vec::new();
    for index in 0..4 {
        let file = scratch.path(&format!("{index}.flac"));
        super::common::convert(&seed, &file, &["-c:a", "flac"]);
        // Three tracks share the album cover; the fourth has its own.
        let mut picture = album.clone();
        if index == 3 {
            picture.data = jpeg_bytes();
            picture.mime_type = Some("image/jpeg".into());
        }
        write_audio_metadata(
            &file,
            &TaglibWriteOptions {
                pictures: Some(vec![picture]),
                ..Default::default()
            },
        )
        .unwrap();
        let track = dummy_track(file.to_str().unwrap());
        ids.push(
            repo.upsert_tracks(std::slice::from_ref(&track))
                .unwrap()
                .track_ids_by_key[&track.track_key],
        );
    }
    let before = ids
        .iter()
        .map(|id| {
            let path = repo.get_tracks(&[*id]).unwrap()[0].row.path.clone();
            read_audio_metadata(std::path::Path::new(&path))
                .unwrap()
                .pictures
        })
        .collect::<Vec<_>>();
    let data_dir = scratch.path("data");
    let replacement = jpeg_bytes();
    let edit = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::Agent,
            data_dir: data_dir.clone(),
            summary: "Replace the album cover".into(),
            edits: ids
                .iter()
                .map(|id| {
                    plan(
                        *id,
                        BTreeMap::new(),
                        Some(CoverEdit::SetBase64 {
                            base64: b64(&replacement),
                        }),
                    )
                })
                .collect(),
        },
    )
    .await
    .unwrap();
    assert_eq!(edit.updated_track_ids, ids);

    // Two distinct before-images: two backups, the album's shared by its three tracks.
    let undo_dir = data_dir.join("undo-covers");
    assert_eq!(
        crate::support::test_counters::undo_covers_written_in(&undo_dir),
        2
    );
    assert_eq!(fs::read_dir(&undo_dir).unwrap().count(), 2);
    let backups = db
        .with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT before_cover_file FROM edit_items WHERE batch_id = ?1 ORDER BY id",
            )?;
            let rows = statement
                .query_map([edit.batch_id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(backups.len(), 4);
    assert!(backups[0] == backups[1] && backups[1] == backups[2]);
    assert_ne!(backups[2], backups[3]);

    undo_edit_batch(&db, edit.batch_id).await.unwrap();
    for (id, before) in ids.iter().zip(&before) {
        let path = repo.get_tracks(&[*id]).unwrap()[0].row.path.clone();
        let restored = read_audio_metadata(std::path::Path::new(&path))
            .unwrap()
            .pictures;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].data, before[0].data);
    }
    assert_eq!(fs::read_dir(&undo_dir).unwrap().count(), 0);
}

#[tokio::test]
async fn write_gate_prunes_dropped_entries_and_serializes_overlapping_paths() {
    let gate = Arc::new(WriteGate::new());
    {
        let paths: Vec<PathBuf> = (0..300)
            .map(|i| PathBuf::from(format!("/virtual/track-{i}.flac")))
            .collect();
        let _guards = gate.acquire_paths(paths).await;
        assert_eq!(gate.tracked_path_count(), 300);
    }
    // After all guards drop, the next acquire prunes expired weak entries and shrinks the map.
    let _single = gate
        .acquire_paths([PathBuf::from("/virtual/surviving.flac")])
        .await;
    assert_eq!(gate.tracked_path_count(), 1);
    drop(_single);

    // Concurrent overlapping acquisitions in reversed order serialize cleanly without deadlocking.
    let a = PathBuf::from("/virtual/a.flac");
    let b = PathBuf::from("/virtual/b.flac");
    let held = gate.acquire_paths([a.clone(), b.clone()]).await;
    assert_eq!(gate.lock_users(&a).await, 1);
    let gate_clone = Arc::clone(&gate);
    let (a2, b2) = (a.clone(), b.clone());
    let waiter = tokio::spawn(async move {
        let _guards = gate_clone.acquire_paths([b2, a2]).await;
    });
    while gate.lock_users(&a).await < 2 {
        tokio::task::yield_now().await;
    }
    drop(held);
    waiter.await.unwrap();
    let _probe = gate
        .acquire_paths([PathBuf::from("/virtual/after.flac")])
        .await;
    assert_eq!(gate.lock_users(&a).await, 0);
    assert_eq!(gate.tracked_path_count(), 1);
}

#[tokio::test]
async fn multi_picture_distinct_covers_backup_restore_strict_missing_and_legacy_fallback() {
    let scratch = Scratch::new();
    let original = scratch.path("sound.wav");
    write_sine_wav(&original, 44_100, 300);
    let file = scratch.path("multi.flac");
    super::common::convert(&original, &file, &["-c:a", "flac"]);

    let front = png_bytes();
    let back = jpeg_bytes();
    assert_ne!(front, back);
    let initial = vec![
        TaglibPictureInput {
            data: front.clone(),
            mime_type: Some("image/png".into()),
            description: Some("Front artwork".into()),
            picture_type: Some("Front Cover".into()),
        },
        TaglibPictureInput {
            data: back.clone(),
            mime_type: Some("image/jpeg".into()),
            description: Some("Back booklet".into()),
            picture_type: Some("Back Cover".into()),
        },
    ];
    write_audio_metadata(
        &file,
        &TaglibWriteOptions {
            pictures: Some(initial),
            ..Default::default()
        },
    )
    .unwrap();
    let pictures = read_audio_metadata(&file).unwrap().pictures;
    assert_eq!(pictures.len(), 2);

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(file.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    let data_dir = scratch.path("data");
    let undo_dir = data_dir.join("undo-covers");

    // Replace both pictures with a cleared cover, verify 2 distinct `.bin` backups exist.
    let cleared = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Clear multi cover".into(),
            data_dir: data_dir.clone(),
            edits: vec![plan(id, BTreeMap::new(), Some(CoverEdit::Clear))],
        },
    )
    .await
    .unwrap();
    assert!(read_audio_metadata(&file).unwrap().pictures.is_empty());
    assert_eq!(fs::read_dir(&undo_dir).unwrap().count(), 2);

    // Undo restores BOTH pictures identically and removes BOTH `.bin` backups.
    undo_edit_batch(&db, cleared.batch_id).await.unwrap();
    assert_eq!(read_audio_metadata(&file).unwrap().pictures, pictures);
    assert_eq!(fs::read_dir(&undo_dir).unwrap().count(), 0);

    // Re-apply and delete ONLY the secondary picture's `.bin`: undo must fail strictly
    // (never silently restore only the primary picture).
    let cleared_again = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Clear multi cover again".into(),
            data_dir: data_dir.clone(),
            edits: vec![plan(id, BTreeMap::new(), Some(CoverEdit::Clear))],
        },
    )
    .await
    .unwrap();
    let (primary_file, before_json): (String, String) = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT before_cover_file, before FROM edit_items WHERE batch_id = ?1",
                [cleared_again.batch_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&before_json).unwrap();
    let secondary_file = parsed["beforePictures"][1]["file"]
        .as_str()
        .expect("secondary backup file")
        .to_owned();
    assert_ne!(primary_file, secondary_file);
    fs::remove_file(&secondary_file).unwrap();
    let err = undo_edit_batch(&db, cleared_again.batch_id)
        .await
        .unwrap_err();
    assert_eq!(err.code, EditErrorCode::Io);
    assert!(read_audio_metadata(&file).unwrap().pictures.is_empty());

    // Legacy snapshot compatibility: strip `beforePictures` from the DB JSON and keep
    // `before_cover_file` pointing to the primary `.bin` — legacy single-picture fallback works.
    let mut legacy_value = parsed;
    legacy_value
        .as_object_mut()
        .unwrap()
        .remove("beforePictures");
    let legacy_json = serde_json::to_string(&legacy_value).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE edit_items SET before = ?1 WHERE batch_id = ?2",
            (&legacy_json, cleared_again.batch_id),
        )?;
        Ok(())
    })
    .unwrap();
    undo_edit_batch(&db, cleared_again.batch_id).await.unwrap();
    let legacy_restored = read_audio_metadata(&file).unwrap().pictures;
    assert_eq!(legacy_restored.len(), 1);
    assert_eq!(legacy_restored[0].data, front);
    assert!(!std::path::Path::new(&primary_file).exists());
}

#[tokio::test]
async fn undo_edit_batch_reports_partial_commit_when_later_item_fails() {
    let scratch = Scratch::new();
    let wav_a = scratch.path("a.wav");
    let wav_b = scratch.path("b.wav");
    write_sine_wav(&wav_a, 44_100, 300);
    write_sine_wav(&wav_b, 44_100, 300);

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track_a = dummy_track(wav_a.to_str().unwrap());
    let track_b = dummy_track(wav_b.to_str().unwrap());
    let up = repo
        .upsert_tracks(&[track_a.clone(), track_b.clone()])
        .unwrap();
    let id_a = up.track_ids_by_key[&track_a.track_key];
    let id_b = up.track_ids_by_key[&track_b.track_key];

    let applied = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "edit two tracks".into(),
            data_dir: scratch.path("data"),
            edits: vec![
                plan(
                    id_a,
                    BTreeMap::from([("TITLE".into(), field_set(&["Edited A"]))]),
                    None,
                ),
                plan(
                    id_b,
                    BTreeMap::from([("TITLE".into(), field_set(&["Edited B"]))]),
                    None,
                ),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(applied.updated_track_ids, vec![id_a, id_b]);

    // Undo runs items in DESC id order (B first, then A). Removing A causes partial undo of B.
    fs::remove_file(&wav_a).unwrap();
    let err = undo_edit_batch(&db, applied.batch_id).await.unwrap_err();
    assert_eq!(err.code, EditErrorCode::Io);
    assert_eq!(
        err.partial,
        Some(PartialEditCommit::Undo {
            batch_id: applied.batch_id,
            restored_track_ids: vec![id_b],
        })
    );
    assert!(repo.get_tracks(&[id_b]).unwrap()[0].row.title.is_none());
    assert!(
        get_edit_batch_diff(&db, applied.batch_id)
            .unwrap()
            .undone_at
            .is_none()
    );
}

#[tokio::test]
async fn worker_edit_errors_preserve_the_code_and_clean_staged_undo() {
    use rv_taglib::TaglibErrorKind;

    use crate::metadata_edit::undo_edit_batch_with_progress;
    use crate::taglib_exec::tests::FailingTaglib;

    for (kind, code) in [
        (TaglibErrorKind::Crashed, EditErrorCode::Corrupt),
        (TaglibErrorKind::Timeout, EditErrorCode::Timeout),
    ] {
        let scratch = Scratch::new();
        let path = scratch.path("track.wav");
        write_sine_wav(&path, 44_100, 80);
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let track = dummy_track(path.to_str().unwrap());
        let ids = repo.upsert_tracks(std::slice::from_ref(&track)).unwrap();
        let id = ids.track_ids_by_key[&track.track_key];
        let taglib = Arc::new(FailingTaglib::new(kind));
        let mut request = ApplyEditsRequest {
            source: EditSource::UiSingle,
            summary: String::new(),
            data_dir: scratch.path("data"),
            edits: vec![plan(
                id,
                BTreeMap::from([("TITLE".into(), field_set(&["Changed"]))]),
                None,
            )],
            taglib: Some(taglib.clone()),
        };
        let error = apply_track_edits(&db, &request).await.unwrap_err();
        assert_eq!(error.code, code);
        assert!(error.partial.is_none());

        request.taglib = None;
        let result = apply_track_edits(&db, &request).await.unwrap();
        let edited_bytes = fs::read(&path).unwrap();
        let error = undo_edit_batch_with_progress(
            &db,
            result.batch_id,
            &request.data_dir,
            None,
            Some(taglib.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, code);
        assert!(error.partial.is_none());
        assert_eq!(fs::read(&path).unwrap(), edited_bytes);
        let staged = taglib.staged_writes.lock().unwrap().clone();
        assert_eq!(staged.len(), 1);
        assert!(!staged[0].exists());

        assert_eq!(
            undo_edit_batch(&db, result.batch_id)
                .await
                .unwrap()
                .restored_track_ids,
            [id]
        );
    }
}

fn inject_flac_block5_cuesheet_for_edit(
    path: &std::path::Path,
    tracks: &[(u8, u64, Option<&str>)],
    lead_out: u64,
) {
    let mut data = fs::read(path).expect("read flac");
    assert_eq!(&data[..4], b"fLaC");
    let mut pos = 4_usize;
    let mut last_hdr;
    loop {
        let hdr = data[pos];
        let is_last = (hdr & 0x80) != 0;
        let len = ((usize::from(data[pos + 1])) << 16)
            | ((usize::from(data[pos + 2])) << 8)
            | usize::from(data[pos + 3]);
        last_hdr = pos;
        pos += 4 + len;
        if is_last {
            break;
        }
    }
    data[last_hdr] &= 0x7f;

    let mut payload = Vec::new();
    payload.extend_from_slice(&[0_u8; 128]);
    payload.extend_from_slice(&88_200_u64.to_be_bytes());
    payload.push(0x80);
    payload.extend_from_slice(&[0_u8; 258]);
    payload.push(u8::try_from(tracks.len() + 1).expect("track count"));
    for &(track_no, sample_offset, isrc) in tracks {
        payload.extend_from_slice(&sample_offset.to_be_bytes());
        payload.push(track_no);
        let mut isrc_buf = [0_u8; 12];
        if let Some(code) = isrc {
            let bytes = code.as_bytes();
            let n = bytes.len().min(12);
            isrc_buf[..n].copy_from_slice(&bytes[..n]);
        }
        payload.extend_from_slice(&isrc_buf);
        payload.push(0);
        payload.extend_from_slice(&[0_u8; 13]);
        payload.push(1);
        payload.extend_from_slice(&0_u64.to_be_bytes());
        payload.push(1);
        payload.extend_from_slice(&[0_u8; 3]);
    }
    payload.extend_from_slice(&lead_out.to_be_bytes());
    payload.push(170);
    payload.extend_from_slice(&[0_u8; 12]);
    payload.push(0);
    payload.extend_from_slice(&[0_u8; 13]);
    payload.push(0);

    let len_bytes = payload.len();
    let block_hdr = [
        0x80 | 5,
        ((len_bytes >> 16) & 0xff) as u8,
        ((len_bytes >> 8) & 0xff) as u8,
        (len_bytes & 0xff) as u8,
    ];
    let mut out = Vec::with_capacity(data.len() + 4 + payload.len());
    out.extend_from_slice(&data[..pos]);
    out.extend_from_slice(&block_hdr);
    out.extend_from_slice(&payload);
    out.extend_from_slice(&data[pos..]);
    fs::write(path, out).expect("write flac with block 5");
}

fn decoded_flac_pcm_blake3(path: &std::path::Path) -> (Vec<u8>, String) {
    let raw = fs::read(path).expect("read flac");
    assert_eq!(&raw[..4], b"fLaC");
    // STREAMINFO is always the first block; bytes 18..34 within its 34-byte payload hold the PCM MD5.
    let streaminfo_md5 = raw[8 + 18..8 + 34].to_vec();
    let out = std::process::Command::new(super::common::ffmpeg())
        .args([
            "-v",
            "error",
            "-i",
            path.to_str().unwrap(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .output()
        .expect("decode flac pcm");
    assert!(out.status.success());
    let pcm_hash = rv_db::blake3(&out.stdout);
    (streaminfo_md5, rv_db::to_hex(&pcm_hash))
}

#[tokio::test]
async fn embedded_cuesheet_text_and_binary_block5_edit_and_atomic_undo() {
    let scratch = Scratch::new();
    let root = scratch.path("lib");
    let data_dir = scratch.path("data");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let wav = scratch.path("seed.wav");
    write_sine_wav(&wav, 44_100, 3_000);

    // Part A: Text-CUESHEET FLAC with 3 tracks + initial PNG cover.
    let text_flac = root.join("text_album.flac");
    super::common::convert(&wav, &text_flac, &["-c:a", "flac"]);
    let original_cuesheet = [
        "REM GENRE Electronic",
        "REM DATE 2024",
        "PERFORMER \"Orig Album Artist\"",
        "TITLE \"Orig Album\"",
        "FILE \"text_album.flac\" WAVE",
        "  TRACK 01 AUDIO",
        "    TITLE \"First\"",
        "    PERFORMER \"Artist One\"",
        "    INDEX 01 00:00:00",
        "  TRACK 02 AUDIO",
        "    TITLE \"Second\"",
        "    INDEX 01 00:01:00",
        "  TRACK 03 AUDIO",
        "    TITLE \"Third\"",
        "    INDEX 01 00:02:00",
        "",
    ]
    .join("\n");
    let png = png_bytes();
    let jpeg = jpeg_bytes();
    write_audio_metadata(
        &text_flac,
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([(
                "CUESHEET".into(),
                vec![original_cuesheet.clone()],
            )])),
            pictures: Some(vec![TaglibPictureInput {
                data: png.clone(),
                mime_type: Some("image/png".into()),
                description: Some(String::new()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: None,
        },
    )
    .unwrap();
    let pcm_before_a = decoded_flac_pcm_blake3(&text_flac);

    // Part B: Binary-Block-5-only FLAC (2 tracks, NO Vorbis Comment CUESHEET tag).
    let bin_flac = root.join("block5_only.flac");
    super::common::convert(&wav, &bin_flac, &["-c:a", "flac"]);
    inject_flac_block5_cuesheet_for_edit(&bin_flac, &[(1, 0, None), (2, 44_100, None)], 132_300);
    let pcm_before_b = decoded_flac_pcm_blake3(&bin_flac);

    // Also add an external `.cue` file in a subfolder to verify cover-edit gating differs cleanly.
    let ext_dir = root.join("external");
    fs::create_dir_all(&ext_dir).unwrap();
    super::common::convert(&wav, &ext_dir.join("disc.flac"), &["-c:a", "flac"]);
    fs::write(
        ext_dir.join("disc.cue"),
        "TITLE \"Ext\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Ext One\"\n    INDEX 01 00:00:00\n",
    )
    .unwrap();

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let report = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(report.failed, 0);

    let text_flac_str =
        crate::support::path_to_string(&crate::support::canonicalize(&text_flac).unwrap());
    let bin_flac_str =
        crate::support::path_to_string(&crate::support::canonicalize(&bin_flac).unwrap());
    let all_ids = repo.query_track_ids(&Default::default()).unwrap();
    let all_tracks = repo.get_tracks(&all_ids).unwrap();
    let mut text_tracks: Vec<_> = all_tracks
        .iter()
        .filter(|d| d.row.path == text_flac_str)
        .collect();
    text_tracks.sort_by_key(|d| d.row.cue_track_no);
    let mut bin_tracks: Vec<_> = all_tracks
        .iter()
        .filter(|d| d.row.path == bin_flac_str)
        .collect();
    bin_tracks.sort_by_key(|d| d.row.cue_track_no);
    let ext_track = all_tracks
        .iter()
        .find(|d| {
            d.row
                .cue_path
                .as_deref()
                .is_some_and(|p| p.ends_with(".cue"))
        })
        .unwrap();
    assert_eq!(text_tracks.len(), 3);
    assert_eq!(bin_tracks.len(), 2);
    assert_eq!(bin_tracks[0].row.title.as_deref(), Some("Track 01"));
    assert_eq!(bin_tracks[1].row.title.as_deref(), Some("Track 02"));

    // Verify batch_rules::preview_batch_edit allows cover edits on embedded-CUE rows,
    // while keeping external `.cue` cover-read-only (`CueCoverUnsupported`).
    let default_wl = db.default_worklist_id();
    repo.add_tracks_to_worklist(default_wl, &all_ids).unwrap();
    let preview = preview_batch_edit(
        &db,
        &BatchEditRequest {
            worklist_id: default_wl,
            track_ids: vec![text_tracks[0].row.id, ext_track.row.id],
            fields: BTreeMap::new(),
            rules: Vec::new(),
            cover: Some(CoverEdit::SetBase64 { base64: b64(&jpeg) }),
            summary: None,
        },
    )
    .await
    .unwrap();
    let emb_preview = preview
        .items
        .iter()
        .find(|i| i.track_id == text_tracks[0].row.id)
        .unwrap();
    let ext_preview = preview
        .items
        .iter()
        .find(|i| i.track_id == ext_track.row.id)
        .unwrap();
    assert!(emb_preview.cover_changed);
    assert!(!ext_preview.cover_changed);
    assert!(
        preview
            .warnings
            .iter()
            .any(|w| w.track_id == ext_track.row.id
                && w.kind == BatchEditWarningKind::CueCoverUnsupported)
    );
    assert!(
        !preview
            .warnings
            .iter()
            .any(|w| w.track_id == text_tracks[0].row.id
                && w.kind == BatchEditWarningKind::CueCoverUnsupported)
    );

    // Batch-edit Track 1 & Track 3 of text-CUESHEET FLAC + replace parent cover with JPEG.
    let applied_a = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "Update embedded CUE tracks and cover".into(),
            data_dir: data_dir.clone(),
            edits: vec![
                plan(
                    text_tracks[0].row.id,
                    BTreeMap::from([
                        ("TITLE".into(), field_set(&["First (Edited)"])),
                        ("ARTIST".into(), field_set(&["Updated Artist One"])),
                    ]),
                    Some(CoverEdit::SetBase64 { base64: b64(&jpeg) }),
                ),
                plan(
                    text_tracks[2].row.id,
                    BTreeMap::from([("TITLE".into(), field_set(&["Third (Edited)"]))]),
                    Some(CoverEdit::SetBase64 { base64: b64(&jpeg) }),
                ),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(
        applied_a.updated_track_ids,
        vec![text_tracks[0].row.id, text_tracks[2].row.id]
    );
    assert_eq!(decoded_flac_pcm_blake3(&text_flac), pcm_before_a);
    let after_meta_a = read_audio_metadata(&text_flac).unwrap();
    assert_eq!(after_meta_a.pictures.len(), 1);
    assert_eq!(after_meta_a.pictures[0].data, jpeg);

    let refreshed_a = repo
        .get_tracks(&text_tracks.iter().map(|t| t.row.id).collect::<Vec<_>>())
        .unwrap();
    assert_eq!(refreshed_a[0].row.title.as_deref(), Some("First (Edited)"));
    assert_eq!(
        refreshed_a[0].row.artist.as_deref(),
        Some("Updated Artist One")
    );
    assert_eq!(refreshed_a[1].row.title.as_deref(), Some("Second"));
    assert_eq!(refreshed_a[2].row.title.as_deref(), Some("Third (Edited)"));
    let jpeg_hash = rv_db::cover_hash(&jpeg);
    assert!(
        refreshed_a
            .iter()
            .all(|d| d.row.cover_hash.as_deref() == Some(jpeg_hash.as_str()))
    );

    // Undo text-CUESHEET + cover batch edit atomically.
    undo_edit_batch(&db, applied_a.batch_id).await.unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&text_flac), pcm_before_a);
    let undone_meta_a = read_audio_metadata(&text_flac).unwrap();
    assert_eq!(undone_meta_a.pictures.len(), 1);
    assert_eq!(undone_meta_a.pictures[0].data, png);
    assert_eq!(
        undone_meta_a.properties["CUESHEET"],
        vec![original_cuesheet]
    );
    let undone_rows_a = repo
        .get_tracks(&text_tracks.iter().map(|t| t.row.id).collect::<Vec<_>>())
        .unwrap();
    assert_eq!(undone_rows_a[0].row.title.as_deref(), Some("First"));
    assert_eq!(undone_rows_a[0].row.artist.as_deref(), Some("Artist One"));
    assert_eq!(undone_rows_a[1].row.title.as_deref(), Some("Second"));
    assert_eq!(undone_rows_a[2].row.title.as_deref(), Some("Third"));
    assert_eq!(
        repo.list_embedded_cue_track_keys(&text_flac_str)
            .unwrap()
            .len(),
        3
    );

    // Part B: Edit Track 02 on the binary-Block-5-only FLAC to "Moonlight" and undo.
    let applied_b = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Rename Block 5 track 2".into(),
            data_dir: data_dir.clone(),
            edits: vec![plan(
                bin_tracks[1].row.id,
                BTreeMap::from([("TITLE".into(), field_set(&["Moonlight"]))]),
                None,
            )],
        },
    )
    .await
    .unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&bin_flac), pcm_before_b);
    let after_meta_b = read_audio_metadata(&bin_flac).unwrap();
    assert!(
        after_meta_b
            .properties
            .keys()
            .any(|k| k.eq_ignore_ascii_case("CUESHEET")),
        "synthesized CUESHEET tag must be written"
    );
    let refreshed_b = repo
        .get_tracks(&[bin_tracks[0].row.id, bin_tracks[1].row.id])
        .unwrap();
    assert_eq!(refreshed_b[0].row.title.as_deref(), Some("Track 01"));
    assert_eq!(refreshed_b[1].row.title.as_deref(), Some("Moonlight"));

    undo_edit_batch(&db, applied_b.batch_id).await.unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&bin_flac), pcm_before_b);
    let undone_meta_b = read_audio_metadata(&bin_flac).unwrap();
    assert!(
        !undone_meta_b
            .properties
            .keys()
            .any(|k| k.eq_ignore_ascii_case("CUESHEET")),
        "undo of Block-5-only edit must clear synthesized text CUESHEET tag"
    );
    assert!(
        crate::cue::read_flac_binary_cuesheet(&bin_flac)
            .unwrap()
            .is_some(),
        "binary Block 5 must remain intact"
    );
    let undone_rows_b = repo
        .get_tracks(&[bin_tracks[0].row.id, bin_tracks[1].row.id])
        .unwrap();
    assert_eq!(undone_rows_b[0].row.title.as_deref(), Some("Track 01"));
    assert_eq!(undone_rows_b[1].row.title.as_deref(), Some("Track 02"));
    assert_eq!(
        repo.list_embedded_cue_track_keys(&bin_flac_str).unwrap(),
        vec![
            format!("cue:{bin_flac_str}#1"),
            format!("cue:{bin_flac_str}#2")
        ]
    );
}

#[tokio::test]
async fn embedded_cuesheet_utf8_cjk_single_multi_cover_edit_and_undo() {
    let scratch = Scratch::new();
    let root = scratch.path("cjk-lib");
    let data_dir = scratch.path("data");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&data_dir).unwrap();

    let wav = scratch.path("seed.wav");
    write_sine_wav(&wav, 44_100, 3_000);
    let flac = root.join("東京コンサート.flac");
    super::common::convert(&wav, &flac, &["-c:a", "flac"]);

    let original_cuesheet = [
        "REM GENRE 古典・電子",
        "REM DATE 2025",
        "PERFORMER \"坂本龍一\"",
        "TITLE \"東京コンサート\"",
        "FILE \"東京コンサート.flac\" WAVE",
        "  TRACK 01 AUDIO",
        "    TITLE \"夜曲·第一楽章\"",
        "    PERFORMER \"坂本龍一\"",
        "    INDEX 01 00:00:00",
        "  TRACK 02 AUDIO",
        "    TITLE \"日本語・한국어\"",
        "    INDEX 01 00:01:00",
        "  TRACK 03 AUDIO",
        "    TITLE \"第三楽章 (Finale)\"",
        "    INDEX 01 00:02:00",
        "",
    ]
    .join("\n");
    let png = png_bytes();
    let jpeg = jpeg_bytes();
    write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([(
                "CUESHEET".into(),
                vec![original_cuesheet.clone()],
            )])),
            pictures: Some(vec![TaglibPictureInput {
                data: png.clone(),
                mime_type: Some("image/png".into()),
                description: Some(String::new()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: None,
        },
    )
    .unwrap();
    let pcm_before = decoded_flac_pcm_blake3(&flac);

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let report = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!((report.added, report.failed), (3, 0));

    let flac_str = crate::support::path_to_string(&crate::support::canonicalize(&flac).unwrap());
    let all_ids = repo.query_track_ids(&Default::default()).unwrap();
    let mut tracks = repo.get_tracks(&all_ids).unwrap();
    tracks.sort_by_key(|d| d.row.cue_track_no);
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[0].row.title.as_deref(), Some("夜曲·第一楽章"));
    assert_eq!(tracks[1].row.title.as_deref(), Some("日本語・한국어"));
    assert_eq!(tracks[2].row.title.as_deref(), Some("第三楽章 (Finale)"));

    // 1. Single-subtrack UTF-8/CJK edit + undo.
    let single = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: String::new(),
            data_dir: data_dir.clone(),
            edits: vec![plan(
                tracks[1].row.id,
                BTreeMap::from([
                    ("TITLE".into(), field_set(&["第二楽章 — 改訂版"])),
                    ("ARTIST".into(), field_set(&["ゲスト奏者"])),
                ]),
                None,
            )],
        },
    )
    .await
    .unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&flac), pcm_before);
    let after_single = repo.get_tracks(&[tracks[1].row.id]).unwrap();
    assert_eq!(
        after_single[0].row.title.as_deref(),
        Some("第二楽章 — 改訂版")
    );
    assert_eq!(after_single[0].row.artist.as_deref(), Some("ゲスト奏者"));

    undo_edit_batch(&db, single.batch_id).await.unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&flac), pcm_before);
    let after_single_undo = repo.get_tracks(&[tracks[1].row.id]).unwrap();
    assert_eq!(
        after_single_undo[0].row.title.as_deref(),
        Some("日本語・한국어")
    );
    assert_eq!(after_single_undo[0].row.artist.as_deref(), Some("坂本龍一"));

    // 2. Multi-subtrack CJK + parent cover batch edit + atomic undo.
    let multi = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiBatch,
            summary: "CJK batch update with cover".into(),
            data_dir: data_dir.clone(),
            edits: vec![
                plan(
                    tracks[0].row.id,
                    BTreeMap::from([("TITLE".into(), field_set(&["序曲·改 (Overture)"]))]),
                    Some(CoverEdit::SetBase64 { base64: b64(&jpeg) }),
                ),
                plan(
                    tracks[2].row.id,
                    BTreeMap::from([("TITLE".into(), field_set(&["終曲·星降る夜"]))]),
                    Some(CoverEdit::SetBase64 { base64: b64(&jpeg) }),
                ),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&flac), pcm_before);
    let jpeg_hash = rv_db::cover_hash(&jpeg);
    let refreshed = repo
        .get_tracks(&[tracks[0].row.id, tracks[1].row.id, tracks[2].row.id])
        .unwrap();
    assert_eq!(
        refreshed[0].row.title.as_deref(),
        Some("序曲·改 (Overture)")
    );
    assert_eq!(refreshed[1].row.title.as_deref(), Some("日本語・한국어"));
    assert_eq!(refreshed[2].row.title.as_deref(), Some("終曲·星降る夜"));
    assert!(
        refreshed
            .iter()
            .all(|d| d.row.cover_hash.as_deref() == Some(jpeg_hash.as_str()))
    );

    undo_edit_batch(&db, multi.batch_id).await.unwrap();
    assert_eq!(decoded_flac_pcm_blake3(&flac), pcm_before);
    let undone_meta = read_audio_metadata(&flac).unwrap();
    assert_eq!(undone_meta.pictures.len(), 1);
    assert_eq!(undone_meta.pictures[0].data, png);
    assert_eq!(undone_meta.properties["CUESHEET"], vec![original_cuesheet]);
    let undone_rows = repo
        .get_tracks(&[tracks[0].row.id, tracks[1].row.id, tracks[2].row.id])
        .unwrap();
    assert_eq!(undone_rows[0].row.title.as_deref(), Some("夜曲·第一楽章"));
    assert_eq!(undone_rows[1].row.title.as_deref(), Some("日本語・한국어"));
    assert_eq!(
        undone_rows[2].row.title.as_deref(),
        Some("第三楽章 (Finale)")
    );
    assert_eq!(
        repo.list_embedded_cue_track_keys(&flac_str).unwrap().len(),
        3
    );
}
