use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rv_db::LibraryRepository;
use rv_taglib::{TaglibPictureInput, TaglibWriteOptions, write_audio_metadata};

#[cfg(unix)]
use super::common::ModeGuard;
use super::common::{Scratch, dummy_track, open_db, png_bytes, write_sine_wav};
use crate::cue::{
    CueErrorCode, CueFieldPatch, CueTrackPatch, cue_sheet_to_new_tracks, decode_cue_buffer,
    is_cue_path, parse_cue_sheet, parse_cue_timestamp_ms, resolve_safe_backing_path,
    rewrite_cue_text, validate_cue_file_path,
};
use crate::scanner::{
    ScanOptions, import_library_paths, reconcile_windows_scan_paths, scan_library_root,
};
use crate::walk::{is_supported_audio_filename, walk_import_paths, walk_root_directory};

#[test]
fn windows_scan_paths_reconcile_drive_and_unc_keys_without_losing_references() {
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let drive = repo.upsert_library_root(r"\\?\C:\Music").unwrap();
    let share = repo.upsert_library_root(r"\\server\share").unwrap();
    let old_share = r"\\?\UNC\server\share";
    repo.upsert_library_root(old_share).unwrap();
    repo.update_root_last_scan(old_share, "2026-11-27T10:00:00.000Z")
        .unwrap();

    let old_file = dummy_track(r"\\?\C:\Music\音楽.wav");
    let old_duplicate = dummy_track(r"\\?\UNC\server\share\other.flac");
    let duplicate = dummy_track(r"\\server\share\other.flac");
    let mut old_cue = dummy_track(r"\\?\UNC\server\share\disc.wav");
    old_cue.cue_path = Some(r"\\?\UNC\server\share\disc#1.cue".into());
    old_cue.cue_track_no = Some(2);
    old_cue.track_key = format!("cue:{}#2", old_cue.cue_path.as_ref().unwrap());
    let report = repo
        .upsert_tracks(&[
            old_file.clone(),
            old_cue.clone(),
            old_duplicate.clone(),
            duplicate.clone(),
        ])
        .unwrap();
    let old_id = report.track_ids_by_key[&old_duplicate.track_key];
    let existing_id = report.track_ids_by_key[&duplicate.track_key];
    let list = repo.create_worklist("Legacy tracks", None).unwrap();
    repo.add_tracks_to_worklist(list.id, &[old_id]).unwrap();
    repo.add_tracks_to_worklist(db.default_worklist_id(), &[old_id, existing_id])
        .unwrap();
    db.with_conn(|conn| {
        conn.execute(
            r#"INSERT INTO "edit_items" ("batch_id", "track_id", "before", "after") VALUES (1, ?1, '{}', '{}')"#,
            [old_id],
        )?;
        Ok(())
    }).unwrap();

    reconcile_windows_scan_paths(&db).unwrap();
    reconcile_windows_scan_paths(&db).unwrap();

    let roots = repo.list_library_roots().unwrap();
    assert_eq!(roots.len(), 2);
    assert!(
        roots
            .iter()
            .any(|root| root.id == drive.id && root.path == r"C:\Music")
    );
    assert!(roots.iter().any(|root| root.id == share.id
        && root.path == r"\\server\share"
        && root.last_scan_at.as_deref() == Some("2026-11-27T10:00:00.000Z")));

    let file_id = report.track_ids_by_key[&old_file.track_key];
    let cue_id = report.track_ids_by_key[&old_cue.track_key];
    let rows = repo
        .get_tracks(&[file_id, cue_id, existing_id, old_id])
        .unwrap();
    assert_eq!(rows.len(), 3);
    let file = rows.iter().find(|track| track.row.id == file_id).unwrap();
    assert_eq!(file.row.path, r"C:\Music\音楽.wav");
    assert_eq!(file.track_key, r"file:C:\Music\音楽.wav");
    assert!(!file.row.missing);
    let cue = rows.iter().find(|track| track.row.id == cue_id).unwrap();
    assert_eq!(cue.row.path, r"\\server\share\disc.wav");
    assert_eq!(
        cue.row.cue_path.as_deref(),
        Some(r"\\server\share\disc#1.cue")
    );
    assert_eq!(cue.track_key, r"cue:\\server\share\disc#1.cue#2");
    assert!(!cue.row.missing);
    assert_eq!(
        repo.list_track_worklist_ids(existing_id).unwrap(),
        [db.default_worklist_id(), list.id]
    );
    let edited_id: i64 = db
        .with_conn(|conn| {
            Ok(
                conn.query_row(r#"SELECT "track_id" FROM "edit_items""#, [], |row| {
                    row.get(0)
                })?,
            )
        })
        .unwrap();
    assert_eq!(edited_id, existing_id);
    let report = repo
        .upsert_tracks(&[dummy_track(r"C:\Music\音楽.wav")])
        .unwrap();
    assert_eq!((report.inserted, report.updated), (0, 1));
    assert_eq!(report.track_ids_by_key[&file.track_key], file_id);
}

#[test]
fn windows_scan_path_merge_prefers_live_then_newer_track_metadata() {
    const EARLIER: &str = "2026-11-26T00:00:00.000Z";
    const LATER: &str = "2026-11-27T00:00:00.000Z";
    for (
        (legacy_missing, legacy_updated_at, legacy_mtime),
        (ordinary_missing, ordinary_updated_at, ordinary_mtime),
        legacy_wins,
    ) in [
        ((false, EARLIER, 1_000), (true, LATER, 1), true),
        ((false, LATER, 1_000), (false, LATER, 1), true),
        ((true, LATER, 1_000), (false, EARLIER, 1), false),
        ((true, LATER, 1_000), (true, EARLIER, 1), true),
        ((false, EARLIER, 1_000), (false, LATER, 1), false),
        ((false, LATER, 1), (false, LATER, 1), false),
    ] {
        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let mut legacy = dummy_track(r"\\?\UNC\server\share\new.flac");
        legacy.cue_path = Some(r"\\?\UNC\server\share\album.cue".into());
        legacy.track_key = r"cue:\\?\UNC\server\share\album.cue#1".into();
        legacy.cue_track_no = Some(1);
        legacy.cue_start_ms = Some(105);
        legacy.cue_end_ms = Some(3_000);
        legacy.title = Some("Legacy title".into());
        legacy.artist = Some("Legacy artist".into());
        legacy.album = Some("Legacy album".into());
        legacy.comment = None;
        legacy.has_cover = true;
        legacy.cover_hash = Some("legacy-cover-hash".into());
        legacy
            .tags
            .insert("TITLE".into(), vec!["Legacy title".into()]);
        legacy.size = 400;
        legacy.mtime = legacy_mtime;
        legacy.writable = false;
        legacy.scan_error = Some("test scan error".into());
        let mut ordinary = dummy_track(r"\\?\UNC\server\share\old.flac");
        ordinary.cue_path = legacy.cue_path.clone();
        ordinary.cue_track_no = Some(1);
        ordinary.track_key = r"cue:\\server\share\album.cue#1".into();
        ordinary.comment = Some("Ordinary comment".into());
        ordinary.mtime = ordinary_mtime;

        let report = repo
            .upsert_tracks(&[legacy.clone(), ordinary.clone()])
            .unwrap();
        let legacy_id = report.track_ids_by_key[&legacy.track_key];
        let ordinary_id = report.track_ids_by_key[&ordinary.track_key];
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE tracks SET updated_at = ?1, missing = ?2 WHERE id = ?3",
                rusqlite::params![legacy_updated_at, legacy_missing, legacy_id],
            )?;
            conn.execute(
                "UPDATE tracks SET updated_at = ?1, missing = ?2 WHERE id = ?3",
                rusqlite::params![ordinary_updated_at, ordinary_missing, ordinary_id],
            )?;
            Ok(())
        })
        .unwrap();

        let ordinary_before = repo.get_tracks(&[ordinary_id]).unwrap().pop().unwrap();
        let mut expected = if legacy_wins {
            let mut detail = repo.get_tracks(&[legacy_id]).unwrap().pop().unwrap();
            detail.row.path = r"\\server\share\new.flac".into();
            detail
        } else {
            let mut detail = ordinary_before.clone();
            detail.row.path = r"\\server\share\old.flac".into();
            detail
        };
        expected.row.id = ordinary_id;
        expected.row.added_at = ordinary_before.row.added_at;
        expected.row.cue_path = Some(r"\\server\share\album.cue".into());
        expected.track_key = ordinary.track_key;
        reconcile_windows_scan_paths(&db).unwrap();
        reconcile_windows_scan_paths(&db).unwrap();
        assert_eq!(
            repo.get_tracks(&[legacy_id, ordinary_id]).unwrap(),
            [expected],
            "legacy ({legacy_missing}, {legacy_updated_at}, {legacy_mtime}), ordinary ({ordinary_missing}, {ordinary_updated_at}, {ordinary_mtime})"
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_scan_reuses_legacy_ids_and_marks_only_vanished_files_missing() {
    let scratch = Scratch::new();
    let source = scratch.path("track.wav");
    write_sine_wav(&source, 44_100, 100);
    let sheet = scratch.path("album.cue");
    fs::write(
        &sheet,
        b"FILE \"track.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    let raw_root = fs::canonicalize(scratch.dir.path()).unwrap();
    let raw_source = fs::canonicalize(&source).unwrap();
    let raw_sheet = fs::canonicalize(&sheet).unwrap();
    assert_eq!(
        resolve_safe_backing_path(&raw_root, "track.wav").unwrap(),
        crate::support::canonicalize(&source).unwrap()
    );

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let original_root = repo
        .upsert_library_root(raw_root.to_str().unwrap())
        .unwrap();
    let path = raw_source.to_str().unwrap();
    let mut cue = dummy_track(path);
    cue.cue_path = Some(raw_sheet.to_str().unwrap().to_owned());
    cue.cue_track_no = Some(1);
    cue.track_key = format!("cue:{}#1", raw_sheet.display());
    let present = dummy_track(path);
    let gone = dummy_track(raw_root.join("gone.wav").to_str().unwrap());
    let seeded = repo
        .upsert_tracks(&[present.clone(), gone.clone(), cue.clone()])
        .unwrap();
    let ids = [present, gone, cue].map(|track| seeded.track_ids_by_key[&track.track_key]);
    let report = scan_library_root(&db, &raw_root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(
        (report.added, report.updated, report.marked_missing),
        (0, 1, 1)
    );
    let tracks = repo.get_tracks(&ids).unwrap();
    assert_eq!(tracks.len(), 3);
    assert_eq!(
        tracks
            .iter()
            .find(|track| track.row.missing)
            .unwrap()
            .row
            .id,
        ids[1]
    );
    assert!(
        !tracks
            .iter()
            .find(|track| track.row.id == ids[2])
            .unwrap()
            .row
            .missing
    );
    let roots = repo.list_library_roots().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].id, original_root.id);
    assert_eq!(
        roots[0].path,
        crate::support::canonicalize(&raw_root)
            .unwrap()
            .to_str()
            .unwrap()
    );
}

#[test]
fn decodes_encodings_and_rewrites_cue_text() {
    assert_eq!(
        decode_cue_buffer("\u{feff}REM COMMENT \"utf8\"\n".as_bytes())
            .unwrap()
            .encoding,
        "utf-8"
    );
    assert_eq!(
        decode_cue_buffer(b"TITLE \"Plain UTF8\"\n")
            .unwrap()
            .encoding,
        "utf-8"
    );
    let gbk = [0xd6, 0xd0, 0xce, 0xc4, 0xd7, 0xa8, 0xbc, 0xad];
    assert_eq!(decode_cue_buffer(&gbk).unwrap().encoding, "gb18030");
    let sjis = [0x83, 0x65, 0x83, 0x58, 0x83, 0x67];
    assert_eq!(decode_cue_buffer(&sjis).unwrap().encoding, "shift_jis");
    let half = [0xb1, 0xb2, 0xb3];
    assert_eq!(decode_cue_buffer(&half).unwrap().encoding, "shift_jis");
    let big5 = [0xa4, 0xf4, 0x20, 0xa4, 0xf4];
    assert_eq!(decode_cue_buffer(&big5).unwrap().encoding, "big5");
    assert_eq!(
        decode_cue_buffer(&[0x80, 0x81]).unwrap_err().code,
        CueErrorCode::InvalidEncoding
    );

    assert_eq!(parse_cue_timestamp_ms("01:02:15").unwrap(), 62_200);
    assert!(parse_cue_timestamp_ms("01:02").is_err());
    assert!(parse_cue_timestamp_ms("01:60:00").is_err());
    assert!(parse_cue_timestamp_ms("bad").is_err());
    assert!(is_cue_path(Path::new("/music/album.CUE")));
    assert!(!is_supported_audio_filename(Path::new("cover.png")));
    assert!(is_supported_audio_filename(Path::new("song.DFF")));

    let scratch = Scratch::new();
    assert!(validate_cue_file_path(scratch.dir.path()).is_err());
    assert!(validate_cue_file_path(&scratch.path("missing.cue")).is_err());
    let real = fs::canonicalize(scratch.dir.path()).unwrap();
    assert!(resolve_safe_backing_path(&real, "").is_err());
    assert!(resolve_safe_backing_path(&real, "/etc/passwd").is_err());
    assert!(resolve_safe_backing_path(&real, r"C:\disc1.wav").is_err());
    assert!(resolve_safe_backing_path(&real, "../escape.flac").is_err());
    assert!(resolve_safe_backing_path(&real, ".").is_err());

    let cue = "\u{feff}REM GENRE Electronic\r\nREM DATE 2024\r\nTITLE \"Album\"\r\nFILE \"disc.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"Opening\"\r\n    INDEX 01 00:00:00\r\n  TRACK 02 AUDIO\r\n    TITLE \"Middle\"\r\n    INDEX 01 00:00:50\r\n";
    let rewritten = rewrite_cue_text(
        cue,
        2,
        &CueTrackPatch {
            title: Some(CueFieldPatch::Set("Middle (Edited)".into())),
            artist: Some(CueFieldPatch::Set("Track Two Artist".into())),
            album: Some(CueFieldPatch::Set("Album v2".into())),
            genre: Some(CueFieldPatch::Clear),
            ..CueTrackPatch::default()
        },
    )
    .unwrap();
    assert!(rewritten.starts_with('\u{feff}'));
    assert!(rewritten.contains("\r\n"));
    assert!(rewritten.contains("TITLE \"Middle (Edited)\""));
    assert!(rewritten.contains("PERFORMER \"Track Two Artist\""));
    assert!(!rewritten.contains("REM GENRE"));
    assert!(
        rewrite_cue_text(
            cue,
            2,
            &CueTrackPatch {
                title: Some(CueFieldPatch::Set("Bad\"Quote".into())),
                ..CueTrackPatch::default()
            }
        )
        .is_err()
    );
    assert!(
        rewrite_cue_text(
            cue,
            99,
            &CueTrackPatch {
                title: Some(CueFieldPatch::Clear),
                ..CueTrackPatch::default()
            }
        )
        .is_err()
    );

    let minimal = "# comment\n\nREM DISCID ABC123\nFILE backing.tak\n  TRACK 01 MODE1/2352\n  TRACK 02 AUDIO\n    INDEX 01 00:00:00";
    let populated = rewrite_cue_text(
        minimal,
        2,
        &CueTrackPatch {
            title: Some(CueFieldPatch::Set("Inserted Title".into())),
            artist: Some(CueFieldPatch::Set("Inserted Artist".into())),
            album: Some(CueFieldPatch::Set("Inserted Album".into())),
            album_artist: Some(CueFieldPatch::Set("Inserted AlbumArtist".into())),
            genre: Some(CueFieldPatch::Set("Jazz".into())),
            year: Some(CueFieldPatch::Set("2026".into())),
        },
    )
    .unwrap();
    assert!(populated.contains("REM GENRE \"Jazz\""));
    assert!(populated.contains("REM DATE 2026"));
    assert!(populated.contains("TITLE \"Inserted Title\""));
    let bare = "FILE disc1.wav WAVE\nTRACK 01 AUDIO\n  INDEX 01 00:00:00";
    let bare_inserted = rewrite_cue_text(
        bare,
        1,
        &CueTrackPatch {
            genre: Some(CueFieldPatch::Set("Ambient".into())),
            year: Some(CueFieldPatch::Set("2025".into())),
            album_artist: Some(CueFieldPatch::Set("Various".into())),
            album: Some(CueFieldPatch::Set("Bare Album".into())),
            title: Some(CueFieldPatch::Set("Bare Track".into())),
            artist: Some(CueFieldPatch::Set("Bare Artist".into())),
        },
    )
    .unwrap();
    assert!(bare_inserted.contains("PERFORMER \"Bare Artist\""));
    let cleared = rewrite_cue_text(
        &bare_inserted,
        1,
        &CueTrackPatch {
            title: Some(CueFieldPatch::Keep),
            artist: Some(CueFieldPatch::Clear),
            album: Some(CueFieldPatch::Clear),
            album_artist: Some(CueFieldPatch::Clear),
            year: Some(CueFieldPatch::Clear),
            ..CueTrackPatch::default()
        },
    )
    .unwrap();
    assert!(!cleared.contains("PERFORMER \"Bare Artist\""));
}

#[tokio::test]
async fn cue_uses_javascript_bom_whitespace_and_index_syntax() {
    let scratch = Scratch::new();
    write_sine_wav(&scratch.path("song.wav"), 44_100, 800);
    let cue = scratch.path("playlist.cue");
    let text = "\u{feff}\u{feff}\u{feff}REM DATE 录制2026年\nFILE\u{feff}song.wav WAVE\n  TRACK 01\u{feff}AUDIO\n    INDEX 00 00:00:00\n    FLAGS DCP\n    PREGAP 00:00:07\n    INDEX 01\u{feff}00:00:15\n    POSTGAP 00:00:03\n";
    fs::write(&cue, text).unwrap();
    assert_eq!(decode_cue_buffer(text.as_bytes()).unwrap().text, &text[3..]);
    let sheet = parse_cue_sheet(&cue).await.unwrap();
    assert_eq!(sheet.year, Some(2026));
    assert_eq!(sheet.tracks[0].start_ms, 200);
    assert_eq!(sheet.tracks[0].end_ms, 800);
    let rewritten = rewrite_cue_text(
        &decode_cue_buffer(text.as_bytes()).unwrap().text,
        1,
        &CueTrackPatch {
            title: Some(CueFieldPatch::Set("label".into())),
            ..Default::default()
        },
    )
    .unwrap();
    for line in ["INDEX 00", "FLAGS DCP", "PREGAP", "POSTGAP"] {
        assert!(rewritten.contains(line));
    }
    assert_eq!(
        parse_cue_timestamp_ms("9223372036854775807:00:00")
            .unwrap_err()
            .code,
        CueErrorCode::Parse
    );
    assert_eq!(parse_cue_timestamp_ms("\u{feff}00:00:15").unwrap(), 200);
    assert_eq!(
        resolve_safe_backing_path(scratch.dir.path(), "..song.wav")
            .unwrap_err()
            .code,
        CueErrorCode::PathEscape
    );
    fs::write(&cue, text.replace("TRACK 01", "TRACK ٠١")).unwrap();
    let error = parse_cue_sheet(&cue).await.unwrap_err();
    assert!(error.message.contains("Malformed TRACK"));
}

#[test]
#[cfg(unix)]
fn directory_walk_ignores_non_regular_symlink_targets() {
    let scratch = Scratch::new();
    let fifo = scratch.path("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let symlink = scratch.path("pipe.wav");
    std::os::unix::fs::symlink(fifo, &symlink).unwrap();
    let report = walk_root_directory(scratch.dir.path(), &[], None);
    assert!(report.files.is_empty());
    assert!(report.file_failures.is_empty());
}

#[tokio::test]
#[cfg(unix)]
async fn cue_probe_and_transcode_reject_non_regular_inputs_before_launch() {
    let scratch = Scratch::new();
    let fifo = scratch.path("pipe.wav");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let cue = scratch.path("pipe.cue");
    fs::write(
        &cue,
        b"FILE \"pipe.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    let invalid_tool = scratch.path("must-not-launch");
    let cue_error = parse_cue_sheet(&cue).await.unwrap_err();
    assert_eq!(cue_error.code, CueErrorCode::Io);
    assert!(cue_error.message.contains("regular file"));
    let probe_error = crate::probe_audio_file(&fifo, Some(&invalid_tool))
        .await
        .unwrap_err();
    assert_eq!(probe_error.code, crate::MediaProbeErrorCode::Io);
    assert!(probe_error.message.contains("regular file"));
    let dest = scratch.path("out");
    let transcode_error = crate::transcode_file(&crate::TranscodeFileRequest {
        source_path: fifo,
        dest_dir: Some(dest.clone()),
        preset_id: rv_core::TranscodePresetId::Flac,
        ffmpeg_path: Some(invalid_tool),
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert_eq!(transcode_error.code, crate::TranscodeErrorCode::Io);
    assert!(transcode_error.message.contains("regular file"));
    assert!(!dest.exists());
}

#[tokio::test]
async fn a_panicking_scan_worker_fails_without_ingesting_rows() {
    let scratch = Scratch::new();
    let path = scratch.path("song.wav");
    write_sine_wav(&path, 44_100, 100);
    let db = super::common::open_db();
    let error = import_library_paths(
        &db,
        &[path],
        &ScanOptions {
            on_progress: Some(Arc::new(|_| panic!("scan progress failure"))),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    let crate::ScanError::Database(error) = error;
    assert_eq!(error.code, rv_db::DatabaseErrorCode::Io);
    assert!(error.message.contains("scan progress failure"));
    assert!(
        LibraryRepository::new(db)
            .managed_track_paths()
            .unwrap()
            .is_empty()
    );
}

#[test]
#[cfg(unix)]
fn scan_ingests_audio_in_completion_order() {
    let scratch = Scratch::new();
    let slow = scratch.path("01-slow.wav");
    let fast = scratch.path("02-fast.wav");
    fs::write(&slow, "unsupported").unwrap();
    write_sine_wav(&fast, 44_100, 100);
    let stub = scratch.path("ffprobe");
    fs::write(&stub, "#!/bin/sh\nsleep 0.3\nprintf '%s' '{\"streams\":[{\"codec_type\":\"audio\",\"codec_name\":\"aac\"}]}'\n").unwrap();
    super::common::set_mode(&stub, 0o755);
    let db = super::common::open_db();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let report = crate::binaries::with_env_override(&[("RV_FFPROBE_PATH", stub.to_str())], || {
        runtime.block_on(import_library_paths(
            &db,
            &[slow.clone(), fast.clone()],
            &ScanOptions {
                concurrency: Some(2),
                ..Default::default()
            },
        ))
    })
    .unwrap();
    assert_eq!((report.added, report.failed), (2, 0));
    let repo = LibraryRepository::new(db);
    let tracks = repo.get_tracks(&[1, 2]).unwrap();
    assert_eq!(
        tracks[0].row.path,
        crate::support::canonicalize(fast)
            .unwrap()
            .to_str()
            .unwrap()
    );
    assert_eq!(
        tracks[1].row.path,
        crate::support::canonicalize(slow)
            .unwrap()
            .to_str()
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_scan_emits_progress_in_order() {
    let scratch = Scratch::new();
    let input: Vec<_> = (0..8)
        .map(|i| {
            let path = scratch.path(&format!("{i}.wav"));
            write_sine_wav(&path, 44_100, 100);
            path
        })
        .collect();
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let report = import_library_paths(
        &super::common::open_db(),
        &input,
        &ScanOptions {
            on_progress: Some(Arc::new({
                let observed = observed.clone();
                move |progress| {
                    if progress.processed == 1 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    observed.lock().unwrap().push(progress.processed);
                }
            })),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(report.added, 8);
    assert_eq!(*observed.lock().unwrap(), (1..=8).collect::<Vec<_>>());
}

#[tokio::test]
async fn parses_multi_file_cue_and_scans_library() {
    let scratch = Scratch::new();
    let root = scratch.path("root");
    fs::create_dir_all(root.join("cue-album")).unwrap();
    fs::create_dir_all(root.join("links")).unwrap();
    fs::create_dir_all(root.join("transcoded")).unwrap();
    fs::create_dir_all(root.join("locked-sub")).unwrap();
    let outside = scratch.path("outside");
    fs::create_dir_all(&outside).unwrap();
    write_sine_wav(&root.join("seed.wav"), 44_100, 800);
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("rich.flac"),
        &["-c:a", "flac"],
    );
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("edge.flac"),
        &["-c:a", "flac"],
    );
    super::common::convert(
        &root.join("seed.wav"),
        &root.join("track1.mp3"),
        &["-c:a", "libmp3lame", "-q:a", "5"],
    );
    fs::copy(root.join("rich.flac"), root.join("fallback.tak")).unwrap();
    fs::copy(root.join("seed.wav"), root.join("track3.shn")).unwrap();
    fs::write(root.join("broken.mp3"), b"").unwrap();
    fs::write(root.join("bad-sheet.cue"), "TRACK 01 AUDIO\n").unwrap();
    fs::copy(root.join("track1.mp3"), root.join(".hidden.mp3")).unwrap();
    fs::copy(root.join("rich.flac"), root.join("transcoded/ignored.flac")).unwrap();
    fs::copy(root.join("rich.flac"), root.join("cue-album/album.flac")).unwrap();
    fs::copy(
        root.join("seed.wav"),
        root.join("locked-sub/inside-locked.wav"),
    )
    .unwrap();
    fs::copy(root.join("seed.wav"), root.join("track2.wav")).unwrap();
    fs::copy(root.join("track1.mp3"), outside.join("outside.mp3")).unwrap();
    let png = png_bytes();
    write_audio_metadata(
        &root.join("rich.flac"),
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([
                ("TITLE".into(), vec!["Rich Track".into()]),
                ("ARTIST".into(), vec!["Artist A".into(), "Artist B".into()]),
                ("GENRE".into(), vec!["Rock".into(), "Electronic".into()]),
                ("ORIGINALDATE".into(), vec!["1999-05-01".into()]),
                ("TRACKNUMBER".into(), vec!["3".into()]),
                ("TRACKTOTAL".into(), vec!["9".into()]),
                ("DISCNUMBER".into(), vec!["2/3".into()]),
            ])),
            pictures: Some(vec![TaglibPictureInput {
                data: png,
                mime_type: Some("image/png".into()),
                description: Some(String::new()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: None,
        },
    )
    .unwrap();
    write_audio_metadata(
        &root.join("edge.flac"),
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([
                ("DATE".into(), vec!["0500".into()]),
                ("YEAR".into(), vec!["not-a-year".into()]),
                ("TRACKNUMBER".into(), vec!["0".into()]),
            ])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    fs::write(
        root.join("cue-album/album.cue"),
        "PERFORMER \"CUE Performer\"\nTITLE \"CUE Set\"\nFILE \"album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Side A\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Side B\"\n    INDEX 01 00:00:30\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            root.join("track1.mp3"),
            root.join("links/internal-link.mp3"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            root.join("does-not-exist.mp3"),
            root.join("links/broken-link.mp3"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.join("outside.mp3"),
            root.join("links/escaped-link.mp3"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, root.join("links/dir-link")).unwrap();
    }

    let sheet = parse_cue_sheet(&root.join("cue-album/album.cue"))
        .await
        .unwrap();
    assert_eq!(sheet.tracks.len(), 2);
    assert_eq!(sheet.tracks[0].artist.as_deref(), Some("CUE Performer"));
    assert_eq!(sheet.tracks[0].title.as_deref(), Some("Side A"));
    assert_eq!(sheet.tracks[1].artist.as_deref(), Some("CUE Performer"));
    assert!(sheet.tracks[1].start_ms > 0);
    let rows = cue_sheet_to_new_tracks(&sheet);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].track_key.contains("#1"));

    let handle = super::common::open_db();
    let repo = LibraryRepository::new(handle.clone());
    let progress = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let progress_cb = Arc::clone(&progress);
    let first = scan_library_root(
        &handle,
        &root,
        &ScanOptions {
            concurrency: Some(2),
            batch_size: Some(2),
            worklist_id: Some(handle.default_worklist_id()),
            on_progress: Some(Arc::new(move |_| {
                progress_cb.fetch_add(1, Ordering::Relaxed);
            })),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(!first.cancelled);
    assert!(first.added >= 8, "added {}", first.added);
    assert!(first.failed >= 2, "failed {}", first.failed);
    assert!(progress.load(Ordering::Relaxed) > 0);
    let paths = repo.managed_track_paths().unwrap();
    assert!(paths.iter().all(|path| !path.contains("escaped-link")
        && !path.contains("ignored.flac")
        && !path.contains(".hidden")));

    #[cfg(unix)]
    {
        let locked = root.join("locked-sub");
        let _guard = ModeGuard {
            path: locked.clone(),
            mode: 0o755,
        };
        super::common::set_mode(&locked, 0o000);
        fs::remove_file(root.join("track2.wav")).unwrap();
        if fs::read_dir(&locked).is_err() {
            let second = scan_library_root(
                &handle,
                &root,
                &ScanOptions {
                    concurrency: Some(2),
                    ..ScanOptions::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(second.marked_missing, 1);
            assert!(second.skipped >= 4);
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let partial = scan_library_root(
        &handle,
        &root,
        &ScanOptions {
            full: true,
            concurrency: Some(1),
            cancel: Some(cancel),
            on_progress: Some(Arc::new(move |_| flag.store(true, Ordering::Relaxed))),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(partial.cancelled);

    let missing_root = scan_library_root(
        &handle,
        &outside.join("no-such-root"),
        &ScanOptions::default(),
    )
    .await
    .unwrap();
    assert!(missing_root.failed >= 1);

    let aborted = Arc::new(AtomicBool::new(true));
    let walk = walk_root_directory(
        &root,
        &[outside.join("missing-reg")],
        Some(aborted.as_ref()),
    );
    assert!(walk.cancelled);
    let imported = import_library_paths(
        &handle,
        &[outside.join("outside.mp3")],
        &ScanOptions {
            cancel: Some(aborted),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    assert!(imported.cancelled);

    #[cfg(unix)]
    {
        let fifo = outside.join("pipe-node");
        let _ = std::process::Command::new("mkfifo").arg(&fifo).status();
        fs::copy(root.join("track1.mp3"), outside.join(".hidden-import.mp3")).unwrap();
        let custom = repo.create_worklist("Imports", None).unwrap();
        let report = import_library_paths(
            &handle,
            &[
                outside.join("outside.mp3"),
                outside.join(".hidden-import.mp3"),
                fifo,
                outside.join("missing-file.flac"),
            ],
            &ScanOptions {
                worklist_id: Some(custom.id),
                ..ScanOptions::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(report.added, 1);
        assert!(report.failed >= 2);
    }

    let walked = walk_import_paths(std::slice::from_ref(&root), &[], None);
    assert!(!walked.files.is_empty());
    let missing_walk = walk_root_directory(&outside.join("no-such-root"), &[], None);
    assert!(missing_walk.root_unavailable);
}

#[tokio::test]
async fn parses_real_multi_file_cue_with_isrc_pregap_and_keys() {
    let scratch = Scratch::new();
    let root = scratch.path("multi");
    fs::create_dir_all(&root).unwrap();
    write_sine_wav(&root.join("disc1.wav"), 44_100, 2_000);
    super::common::convert(
        &root.join("disc1.wav"),
        &root.join("disc2.flac"),
        &["-c:a", "flac"],
    );
    let cue_path = root.join("multi.cue");
    let cue_text = [
        "\u{feff}REM",
        "REM GENRE Electronic",
        "REM DATE 2024",
        "REM COMMENT \"Linear lossless\"",
        "CATALOG 0123456789012",
        "PERFORMER \"Album Artist\"",
        "TITLE \"Multi File Album\"",
        "FILE \"disc1.wav\" WAVE",
        "  TRACK 01 AUDIO",
        "    FLAGS DCP",
        "    TITLE \"Opening\"",
        "    PERFORMER \"Track One Artist\"",
        "    ISRC JPKI02400001",
        "    INDEX 00 00:00:00",
        "    INDEX 01 00:00:00",
        "  TRACK 02 AUDIO",
        "    TITLE \"Middle\"",
        "    INDEX 01 00:00:50",
        "FILE \"disc2.flac\" FLAC",
        "  TRACK 03 AUDIO",
        "    TITLE \"Finale\"",
        "    INDEX 01 00:00:10",
        "",
    ]
    .join("\r\n");
    fs::write(&cue_path, cue_text).unwrap();

    let sheet = parse_cue_sheet(&cue_path).await.unwrap();
    assert_eq!(sheet.tracks.len(), 3);
    assert_eq!(sheet.backing_paths.len(), 2);
    assert_eq!(sheet.tracks[0].artist.as_deref(), Some("Track One Artist"));
    assert_eq!(sheet.tracks[1].artist.as_deref(), Some("Album Artist"));
    assert_eq!(sheet.tracks[2].artist.as_deref(), Some("Album Artist"));
    assert_eq!(sheet.tracks[0].isrc.as_deref(), Some("JPKI02400001"));
    assert_eq!(sheet.tracks[1].start_ms, 667);
    let rows = cue_sheet_to_new_tracks(&sheet);
    assert_eq!(rows.len(), 3);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(
            row.track_key,
            format!("cue:{}#{}", sheet.cue_path, index + 1)
        );
    }
}

fn inject_flac_block5_cuesheet(path: &Path, tracks: &[(u8, u64, Option<&str>)], lead_out: u64) {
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
    let total_tracks = u8::try_from(tracks.len() + 1).expect("track count");
    payload.push(total_tracks);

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
        payload.push(0); // audio, no pre-emphasis
        payload.extend_from_slice(&[0_u8; 13]);
        payload.push(1); // num_indices
        payload.extend_from_slice(&0_u64.to_be_bytes()); // INDEX 01 relative offset
        payload.push(1); // index number
        payload.extend_from_slice(&[0_u8; 3]);
    }
    // Lead-out track (170)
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

#[tokio::test]
async fn embedded_cuesheet_expands_subtracks_inherits_cover_and_yields_to_external_cue() {
    let scratch = Scratch::new();
    let root = scratch.path("embedded");
    fs::create_dir_all(&root).unwrap();
    let wav = scratch.path("source.wav");
    write_sine_wav(&wav, 44_100, 3_000);
    let flac = root.join("Album.flac");
    super::common::convert(&wav, &flac, &["-c:a", "flac"]);

    let cue_text = [
        "REM GENRE Ambient",
        "REM DATE 2025",
        "PERFORMER \"Embedded Album Artist\"",
        "TITLE \"Embedded Album\"",
        "FILE \"CDImage.wav\" WAVE",
        "  TRACK 01 AUDIO",
        "    TITLE \"Part One\"",
        "    INDEX 01 00:00:00",
        "  TRACK 02 AUDIO",
        "    TITLE \"Part Two\"",
        "    PERFORMER \"Guest Performer\"",
        "    INDEX 01 00:01:00",
        "  TRACK 03 AUDIO",
        "    TITLE \"Part Three\"",
        "    INDEX 01 00:02:00",
        "",
    ]
    .join("\n");
    let png = png_bytes();
    write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([(
                "CUESHEET".into(),
                vec![cue_text.clone()],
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

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    // 1. Scan root with ZERO external `.cue` files on disk.
    let first = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!((first.added, first.updated, first.failed), (3, 0, 0));

    let flac_canon = crate::support::canonicalize(&flac).unwrap();
    let flac_str = crate::support::path_to_string(&flac_canon);
    let ids = repo.query_track_ids(&Default::default()).unwrap();
    let mut rows = repo.get_tracks(&ids).unwrap();
    rows.sort_by_key(|d| d.row.cue_track_no);
    assert_eq!(rows.len(), 3);
    let expected_cover_hash = rv_db::cover_hash(&png);
    for (idx, detail) in rows.iter().enumerate() {
        assert_eq!(detail.row.path, flac_str);
        assert_eq!(detail.row.cue_path.as_deref(), Some(flac_str.as_str()));
        assert_eq!(detail.row.cue_track_no, Some((idx + 1) as i64));
        assert!(detail.row.has_cover);
        assert_eq!(
            detail.row.cover_hash.as_deref(),
            Some(expected_cover_hash.as_str())
        );
    }
    assert_eq!(rows[0].row.title.as_deref(), Some("Part One"));
    assert_eq!(rows[1].row.artist.as_deref(), Some("Guest Performer"));
    assert_eq!(rows[2].row.artist.as_deref(), Some("Embedded Album Artist"));

    // 2. Incremental rescan with zero `.cue` files on disk skips unchanged embedded-CUE FLAC.
    let second = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!((second.added, second.updated, second.skipped), (0, 0, 1));

    // 3. Removing embedded CUESHEET transitions cleanly to 1 standalone row.
    write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([(
                "TITLE".into(),
                vec!["Whole Album".into()],
            )])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&flac)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
        .unwrap();
    let third = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(third.failed, 0);
    let ids = repo.query_track_ids(&Default::default()).unwrap();
    assert_eq!(ids.len(), 1);
    let standalone = &repo.get_tracks(&ids).unwrap()[0];
    assert_eq!(standalone.track_key, format!("file:{flac_str}"));
    assert!(standalone.row.cue_path.is_none());
    assert_eq!(standalone.row.title.as_deref(), Some("Whole Album"));

    // 4. Re-adding embedded CUESHEET suppresses standalone row and expands 3 subtracks.
    write_audio_metadata(
        &flac,
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([(
                "CUESHEET".into(),
                vec![cue_text],
            )])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&flac)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(4))
        .unwrap();
    let fourth = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(fourth.failed, 0);
    let ids = repo.query_track_ids(&Default::default()).unwrap();
    assert_eq!(ids.len(), 3);
    assert!(
        repo.get_tracks(&ids)
            .unwrap()
            .iter()
            .all(|d| d.row.cue_path.as_deref() == Some(flac_str.as_str()))
    );

    // 5. Adding external `Album.cue` pointing to `Album.flac` wins cleanly with zero duplicates.
    let ext_cue = root.join("Album.cue");
    fs::write(
        &ext_cue,
        "TITLE \"External Album\"\nFILE \"Album.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Ext 1\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Ext 2\"\n    INDEX 01 00:01:00\n  TRACK 03 AUDIO\n    TITLE \"Ext 3\"\n    INDEX 01 00:02:00\n",
    )
    .unwrap();
    let ext_cue_canon = crate::support::canonicalize(&ext_cue).unwrap();
    let ext_cue_str = crate::support::path_to_string(&ext_cue_canon);
    let fifth = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(fifth.failed, 0);
    let ids = repo.query_track_ids(&Default::default()).unwrap();
    assert_eq!(ids.len(), 3);
    for detail in repo.get_tracks(&ids).unwrap() {
        assert_eq!(detail.row.cue_path.as_deref(), Some(ext_cue_str.as_str()));
        assert!(detail.row.title.as_deref().unwrap().starts_with("Ext "));
    }

    // 6. Malformed embedded CUESHEET logs warning and falls back to standalone track.
    let bad_flac = root.join("Malformed.flac");
    super::common::convert(&wav, &bad_flac, &["-c:a", "flac"]);
    write_audio_metadata(
        &bad_flac,
        &TaglibWriteOptions {
            properties: Some(std::collections::BTreeMap::from([
                ("TITLE".into(), vec!["Fallback Single".into()]),
                ("CUESHEET".into(), vec!["TRACK 01 AUDIO\n".into()]),
            ])),
            pictures: None,
            id3v2_version: None,
        },
    )
    .unwrap();
    let sixth = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(sixth.failed, 0);
    let bad_str = crate::support::path_to_string(&crate::support::canonicalize(&bad_flac).unwrap());
    let ids = repo.query_track_ids(&Default::default()).unwrap();
    let all = repo.get_tracks(&ids).unwrap();
    let bad_row = all.iter().find(|d| d.row.path == bad_str).unwrap();
    assert_eq!(bad_row.track_key, format!("file:{bad_str}"));
    assert!(bad_row.row.cue_path.is_none());
    assert_eq!(bad_row.row.title.as_deref(), Some("Fallback Single"));
}

#[tokio::test]
async fn embedded_flac_block5_binary_cuesheet_expands_fallback_tracks() {
    let scratch = Scratch::new();
    let root = scratch.path("block5");
    fs::create_dir_all(&root).unwrap();
    let wav = scratch.path("source.wav");
    write_sine_wav(&wav, 44_100, 2_000);
    let flac = root.join("Disc.flac");
    super::common::convert(&wav, &flac, &["-c:a", "flac"]);
    inject_flac_block5_cuesheet(
        &flac,
        &[
            (1, 0, Some("USRC12300001")),
            (2, 44_100, Some("USRC12300002")),
        ],
        88_200,
    );

    let parsed = crate::cue::read_flac_binary_cuesheet(&flac)
        .unwrap()
        .expect("block 5 present");
    assert_eq!(parsed.tracks.len(), 2);
    assert_eq!(parsed.tracks[0].index01_sample, 0);
    assert_eq!(parsed.tracks[1].index01_sample, 44_100);
    assert_eq!(parsed.tracks[1].isrc.as_deref(), Some("USRC12300002"));

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let report = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!((report.added, report.failed), (2, 0));

    let ids = repo.query_track_ids(&Default::default()).unwrap();
    let mut rows = repo.get_tracks(&ids).unwrap();
    rows.sort_by_key(|d| d.row.cue_track_no);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].row.title.as_deref(), Some("Track 01"));
    assert_eq!(rows[1].row.title.as_deref(), Some("Track 02"));
    assert_eq!(rows[0].row.cue_start_ms, Some(0));
    assert_eq!(rows[0].row.cue_end_ms, Some(1_000));
    assert_eq!(rows[1].row.cue_start_ms, Some(1_000));
    assert_eq!(rows[1].row.cue_end_ms, Some(2_000));
}

struct Block5TrackSpec<'a> {
    track_no: u8,
    sample_offset: u64,
    track_flags: u8,
    isrc: Option<&'a str>,
    indices: &'a [(u8, u64)],
}

fn inject_flac_block5_custom(path: &Path, tracks: &[Block5TrackSpec<'_>], lead_out: u64) {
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

    for spec in tracks {
        payload.extend_from_slice(&spec.sample_offset.to_be_bytes());
        payload.push(spec.track_no);
        let mut isrc_buf = [0_u8; 12];
        if let Some(code) = spec.isrc {
            let bytes = code.as_bytes();
            let n = bytes.len().min(12);
            isrc_buf[..n].copy_from_slice(&bytes[..n]);
        }
        payload.extend_from_slice(&isrc_buf);
        payload.push(spec.track_flags);
        payload.extend_from_slice(&[0_u8; 13]);
        payload.push(u8::try_from(spec.indices.len()).expect("index count"));
        for &(index_no, rel_offset) in spec.indices {
            payload.extend_from_slice(&rel_offset.to_be_bytes());
            payload.push(index_no);
            payload.extend_from_slice(&[0_u8; 3]);
        }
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
    fs::write(path, out).expect("write flac with custom block 5");
}

#[tokio::test]
async fn embedded_flac_block5_high_rate_pregap_and_data_track_filter() {
    for sample_rate in [48_000_u32, 96_000_u32] {
        let scratch = Scratch::new();
        let root = scratch.path(&format!("block5-{sample_rate}"));
        fs::create_dir_all(&root).unwrap();
        let wav = scratch.path("source.wav");
        write_sine_wav(&wav, sample_rate, 3_000);
        let flac = root.join("HiRes.flac");
        super::common::convert(&wav, &flac, &["-c:a", "flac"]);

        let sr = u64::from(sample_rate);
        let pregap_samples = sr * 3 / 5; // 600 ms = 45 exact CUE frames at 75 fps
        inject_flac_block5_custom(
            &flac,
            &[
                // Track 1 (audio): INDEX 00 pregap at 0, INDEX 01 at 600 ms.
                Block5TrackSpec {
                    track_no: 1,
                    sample_offset: 0,
                    track_flags: 0x00,
                    isrc: Some("JPKI02500001"),
                    indices: &[(0, 0), (1, pregap_samples)],
                },
                // Track 2 (audio): INDEX 00 pregap at 1000 ms, INDEX 01 at 1600 ms.
                Block5TrackSpec {
                    track_no: 2,
                    sample_offset: sr,
                    track_flags: 0x00,
                    isrc: Some("JPKI02500002"),
                    indices: &[(0, 0), (1, pregap_samples)],
                },
                // Track 3 (non-audio data track: bit 7 set = 0x80): must be excluded.
                Block5TrackSpec {
                    track_no: 3,
                    sample_offset: sr * 2,
                    track_flags: 0x80,
                    isrc: None,
                    indices: &[(1, 0)],
                },
            ],
            sr * 3,
        );

        let parsed = crate::cue::read_flac_binary_cuesheet(&flac)
            .unwrap()
            .expect("block 5 present");
        assert_eq!(
            parsed.tracks.len(),
            2,
            "data track 0x80 and lead-out 170 excluded at {sample_rate} Hz"
        );
        assert_eq!(parsed.lead_out_samples, Some(sr * 3));
        assert_eq!(parsed.tracks[0].index01_sample, pregap_samples);
        assert_eq!(parsed.tracks[1].index01_sample, sr + pregap_samples);

        let db = open_db();
        let repo = LibraryRepository::new(db.clone());
        let report = scan_library_root(&db, &root, &ScanOptions::default())
            .await
            .unwrap();
        assert_eq!((report.added, report.failed), (2, 0));

        let ids = repo.query_track_ids(&Default::default()).unwrap();
        let mut rows = repo.get_tracks(&ids).unwrap();
        rows.sort_by_key(|d| d.row.cue_track_no);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].row.sample_rate, Some(i64::from(sample_rate)));
        assert_eq!(rows[0].row.title.as_deref(), Some("Track 01"));
        assert_eq!(rows[0].row.cue_start_ms, Some(600));
        assert_eq!(rows[0].row.cue_end_ms, Some(1_600));
        assert_eq!(rows[1].row.title.as_deref(), Some("Track 02"));
        assert_eq!(rows[1].row.cue_start_ms, Some(1_600));
        assert_eq!(rows[1].row.cue_end_ms, Some(3_000));
    }
}
