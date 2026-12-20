use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rv_core::{CoverEdit, EditSource, FieldAction, TrackEditPlan, TranscodePresetId};
use rv_db::{LibraryRepository, cover_hash};
use rv_taglib::{
    TaglibPictureInput, TaglibWriteOptions, read_audio_metadata,
    read_audio_metadata_streaming_cover, read_audio_tags_and_properties, write_audio_metadata,
};

use super::common::{Scratch, b64, convert, open_db, png_bytes, write_sine_wav};
#[cfg(unix)]
use crate::binaries::with_env_override;
use crate::binaries::{get_tool_versions, resolve_ffmpeg_binary, resolve_ffprobe_binary};
use crate::metadata_edit::{ApplyEditsRequest, apply_track_edits, undo_edit_batch};
use crate::probe::probe_audio_file;
use crate::scanner::{ScanOptions, scan_library_root};
use crate::transcoder::{
    TimeRange, TranscodeFileRequest, TranscodeTracksRequest, transcode_file, transcode_tracks,
};
#[cfg(unix)]
use crate::transcoder::{TranscodeErrorCode, preset_codec_args};
use crate::walk::walk_root_directory;

pub(super) fn large_png_cover(target_bytes: usize) -> Vec<u8> {
    let mut base = png_bytes();
    if base.len() >= target_bytes {
        return base;
    }
    let iend_offset = base.len() - 12;
    let iend = base[iend_offset..].to_vec();
    base.truncate(iend_offset);

    let pad_len = target_bytes - base.len() - 12 - 12;
    base.extend_from_slice(&(pad_len as u32).to_be_bytes());
    base.extend_from_slice(b"mmPd");
    for i in 0..pad_len {
        base.push(((i.wrapping_mul(31)).wrapping_add(17) & 0xff) as u8);
    }
    base.extend_from_slice(&0_u32.to_be_bytes());
    base.extend_from_slice(&iend);
    base
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_walk_and_incremental_scan_skip_unchanged_and_detect_cue_text_edits() {
    let scratch = Scratch::new();
    let root = scratch.path("library");
    fs::create_dir_all(&root).unwrap();

    let seed_wav = scratch.path("seed.wav");
    write_sine_wav(&seed_wav, 44_100, 1_200);
    let seed_flac = scratch.path("seed.flac");
    convert(&seed_wav, &seed_flac, &["-c:a", "flac"]);

    let cover = large_png_cover(256 * 1024);
    let expected_hash = cover_hash(&cover);
    write_audio_metadata(
        &seed_flac,
        &TaglibWriteOptions {
            properties: Some(BTreeMap::from([
                ("TITLE".into(), vec!["Seed Track".into()]),
                ("ARTIST".into(), vec!["Seed Artist".into()]),
                ("ALBUM".into(), vec!["Seed Album".into()]),
            ])),
            pictures: Some(vec![TaglibPictureInput {
                data: cover,
                mime_type: Some("image/png".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: Some(4),
        },
    )
    .unwrap();

    // Populate 8 nested album folders x 4 tracks = 32 standalone tracks + 2 CUE sheets (2 tracks each).
    for album in 0..8 {
        let dir = root.join(format!("Group {:02}/Album {:02}", album / 2, album));
        fs::create_dir_all(&dir).unwrap();
        // Add non-audio clutter to verify extension pre-filtering ignores it cleanly.
        fs::write(dir.join("notes.txt"), b"liner notes").unwrap();
        fs::write(dir.join("folder.jpg"), b"not audio").unwrap();
        for track in 0..4 {
            fs::copy(&seed_flac, dir.join(format!("{:02}.flac", track + 1))).unwrap();
        }
    }
    for cue_idx in 0..2 {
        let cue_dir = root.join(format!("CUE {:02}", cue_idx));
        fs::create_dir_all(&cue_dir).unwrap();
        fs::copy(&seed_flac, cue_dir.join("disc.flac")).unwrap();
        fs::write(
            cue_dir.join("disc.cue"),
            format!(
                "PERFORMER \"CUE Artist\"\nTITLE \"CUE Disc {cue_idx}\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Part A\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Part B\"\n    INDEX 01 00:00:30\n"
            ),
        )
        .unwrap();
    }

    let walked = walk_root_directory(&root, &[], None);
    // 32 standalone + 2 backing flacs + 2 cue files = 36 walked audio/cue entries, sorted deterministically.
    assert_eq!(walked.files.len(), 36);
    assert!(
        walked
            .files
            .windows(2)
            .all(|pair| pair[0].path < pair[1].path)
    );

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let first = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    // 32 standalone + 4 CUE tracks = 36 tracks added, 0 failed.
    assert_eq!(first.added, 36);
    assert_eq!(first.updated, 0);
    assert_eq!(first.failed, 0);

    // Verify streaming cover hash matches rv_db::cover_hash bit-for-bit.
    let detail = repo.get_tracks(&[1]).unwrap().pop().unwrap();
    assert!(detail.row.has_cover);
    assert_eq!(
        detail.row.cover_hash.as_deref(),
        Some(expected_hash.as_str())
    );

    // Incremental re-scan when nothing changed skips all 32 standalone files + 2 CUE sheets = 34 items,
    // with 0 updates and 0 failures.
    let second = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(second.added, 0);
    assert_eq!(second.updated, 0);
    assert_eq!(second.skipped, 34);
    assert_eq!(second.failed, 0);

    // Editing ONLY the .cue text (without touching disc.flac's size or mtime!) must still be detected
    // on incremental scan while reusing the cached backing audio metadata.
    let edited_cue = root.join("CUE 00/disc.cue");
    let updated_text = fs::read_to_string(&edited_cue)
        .unwrap()
        .replace("Part A", "Part A (Remastered)");
    fs::write(&edited_cue, updated_text).unwrap();

    let third = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(third.added, 0);
    assert_eq!(third.updated, 2);
    assert_eq!(third.skipped, 33);

    // Editing ONLY ISRC or a sub-year REM DATE (2024-01-01 -> 2024-06-15, keeping year=2024)
    // in a .cue file without touching disc.flac must also be detected on incremental re-scan!
    let cue_01 = root.join("CUE 01/disc.cue");
    fs::write(
        &cue_01,
        "REM DATE 2024-01-01\nPERFORMER \"CUE Artist\"\nTITLE \"CUE Disc 1\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Part A\"\n    ISRC USRC12400010\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Part B\"\n    ISRC USRC12400011\n    INDEX 01 00:00:30\n",
    )
    .unwrap();
    let fourth = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(fourth.updated, 2);
    assert_eq!(fourth.skipped, 33);

    // Now change ONLY ISRC and sub-year REM DATE (year remains 2024!) without touching disc.flac:
    fs::write(
        &cue_01,
        "REM DATE 2024-06-15\nPERFORMER \"CUE Artist\"\nTITLE \"CUE Disc 1\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Part A\"\n    ISRC USRC12400999\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Part B\"\n    ISRC USRC12400011\n    INDEX 01 00:00:30\n",
    )
    .unwrap();
    let fifth = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    assert_eq!(fifth.added, 0);
    assert_eq!(fifth.updated, 2);
    assert_eq!(fifth.skipped, 33);

    let cue01_track1_id: i64 = db
        .with_conn(|conn| {
            let mut statement = conn.prepare_cached(
                r#"SELECT "id", "cue_path" FROM "tracks" WHERE "cue_path" IS NOT NULL"#,
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            // `cue_path` stores the platform separator, so match by path components.
            rows.into_iter()
                .find(|(_, path)| Path::new(path).ends_with("CUE 01/disc.cue"))
                .map(|(id, _)| id)
                .ok_or(rusqlite::Error::QueryReturnedNoRows.into())
        })
        .unwrap();
    let cue01_detail = repo.get_tracks(&[cue01_track1_id]).unwrap().pop().unwrap();
    assert_eq!(cue01_detail.row.year, Some(2024));
    assert_eq!(cue01_detail.tags["DATE"], vec!["2024-06-15".to_owned()]);
    assert_eq!(cue01_detail.tags["ISRC"], vec!["USRC12400999".to_owned()]);
}

#[cfg(unix)]
#[test]
fn batch_transcode_tracks_cancel_synchronously_reaps_all_children_and_cleans_temps() {
    let scratch = Scratch::new();
    let lib_dir = scratch.path("cancel-batch-lib");
    fs::create_dir_all(&lib_dir).unwrap();
    for idx in 0..6 {
        write_sine_wav(&lib_dir.join(format!("track-{idx:02}.wav")), 44_100, 200);
    }

    let pid_log = scratch.path("ffmpeg-pids.log");
    let slow_ffmpeg = scratch.path("slow-ffmpeg.sh");
    fs::write(
        &slow_ffmpeg,
        format!(
            "#!/bin/sh\nfor out; do :; done\nexec 3>\"$out\"\nprintf 'partial-bytes' >&3\nprintf '%s\\n' \"$$\" >> \"{}\"\nexec sleep 30\n",
            pid_log.display()
        ),
    )
    .unwrap();
    super::common::set_mode(&slow_ffmpeg, 0o755);

    let db = open_db();
    let worklist_id = db.default_worklist_id();
    let dest_dir = scratch.path("cancel-batch-out");
    let expected_workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2)
        .min(6);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    with_env_override(&[("RV_FFMPEG_PATH", slow_ffmpeg.to_str())], || {
        runtime.block_on(async {
            let report = scan_library_root(
                &db,
                &lib_dir,
                &ScanOptions {
                    worklist_id: Some(worklist_id),
                    ..ScanOptions::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(report.added, 6);

            let track_ids: Vec<i64> = (1..=6).collect();
            let cancel = Arc::new(AtomicBool::new(false));
            let cancel_trigger = Arc::clone(&cancel);
            let pid_log_watch = pid_log.clone();
            let dest_watch = dest_dir.clone();

            let trigger_task = tokio::spawn(async move {
                // Hang guard only: the loop exits as soon as every worker has spawned.
                let deadline = Instant::now() + std::time::Duration::from_secs(30);
                let mut spawned_pids = Vec::new();
                while Instant::now() < deadline {
                    if let Ok(raw) = fs::read_to_string(&pid_log_watch) {
                        spawned_pids = raw
                            .lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(str::to_owned)
                            .collect();
                        if spawned_pids.len() >= expected_workers {
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                assert_eq!(
                    spawned_pids.len(),
                    expected_workers,
                    "expected {expected_workers} concurrent ffmpeg children before cancel"
                );
                // Confirm `.rv-tmp-*` and `.rv-reserve` files are actively staged while running.
                let staged_entries: Vec<String> = fs::read_dir(&dest_watch)
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                assert!(
                    staged_entries.iter().any(|name| name.contains(".rv-tmp-")),
                    "expected active .rv-tmp-* staging files, got {staged_entries:?}"
                );
                assert!(
                    staged_entries
                        .iter()
                        .any(|name| name.ends_with(".rv-reserve")),
                    "expected active .rv-reserve files, got {staged_entries:?}"
                );

                cancel_trigger.store(true, Ordering::Relaxed);
                spawned_pids
            });

            let err = transcode_tracks(
                &db,
                &TranscodeTracksRequest {
                    taglib: None,
                    worklist_id,
                    track_ids,
                    dest_dir: Some(dest_dir.clone()),
                    preset_id: TranscodePresetId::Flac,
                    cancel: Some(cancel),
                    encoder_preferences: rv_core::EncoderPreferences {
                        flac_encoder: rv_core::FlacEncoderPreference::Ffmpeg,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, TranscodeErrorCode::Cancelled);

            let spawned_pids = trigger_task.await.unwrap();
            // Immediately upon `transcode_tracks` returning (no extra sleep!), every spawned
            // child must already be killed AND synchronously reaped (`kill -0` returns non-zero),
            // and `dest_dir` must have zero `.rv-tmp-*` or `.rv-reserve` leftovers.
            for pid in &spawned_pids {
                let alive_or_zombie = std::process::Command::new("kill")
                    .args(["-0", pid])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .expect("run kill -0")
                    .success();
                assert!(
                    !alive_or_zombie,
                    "expected ffmpeg child pid {pid} to be killed and reaped before transcode_tracks returned"
                );
            }
            let leftover_entries: Vec<String> = fs::read_dir(&dest_dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert!(
                leftover_entries.is_empty(),
                "expected zero leftover temp/reserve files in dest_dir, found {leftover_entries:?}"
            );
        });
    });
}

#[tokio::test]
async fn cue_hybrid_slicing_and_metadata_carry_are_sample_accurate() {
    let scratch = Scratch::new();
    let root = scratch.path("cue-hybrid");
    fs::create_dir_all(&root).unwrap();

    // Generate a 4.0s WAV -> FLAC so we exercise the > 2000ms hybrid pre-seek + post-input -ss/-to path!
    let wav = root.join("long.wav");
    write_sine_wav(&wav, 44_100, 4_000);
    let flac = root.join("disc.flac");
    convert(&wav, &flac, &["-c:a", "flac"]);
    fs::remove_file(&wav).unwrap();

    let cue_path = root.join("disc.cue");
    fs::write(
        &cue_path,
        "REM GENRE Synthwave\nREM DATE 2024\nREM COMMENT \"Mastered\"\nPERFORMER \"Neon Ensemble\"\nTITLE \"Midnight Tape\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Intro\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Late Slice\"\n    PERFORMER \"Guest Soloist\"\n    ISRC USRC12400002\n    INDEX 01 00:02:30\n  TRACK 03 AUDIO\n    TITLE \"Outro\"\n    INDEX 01 00:03:30\n",
    )
    .unwrap();

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    scan_library_root(
        &db,
        &root,
        &ScanOptions {
            worklist_id: Some(db.default_worklist_id()),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();

    // Track 02 starts at 00:02:30 (2400 ms > 2000 ms hybrid threshold) and ends at 00:03:30 (3400 ms) -> 1000 ms!
    let track2_id: i64 = db
        .with_conn(|conn| {
            conn.query_row(
                r#"SELECT "id" FROM "tracks" WHERE "cue_track_no" = 2"#,
                [],
                |row| row.get(0),
            )
            .map_err(rv_db::DatabaseError::from)
        })
        .unwrap();

    let out_dir = scratch.path("sliced-out");
    let result = transcode_tracks(
        &db,
        &TranscodeTracksRequest {
            taglib: None,
            worklist_id: db.default_worklist_id(),
            track_ids: vec![track2_id],
            dest_dir: Some(out_dir),
            preset_id: TranscodePresetId::Flac,
            cancel: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(result.completed, 1);
    let out_path = PathBuf::from(result.outcomes[0].output_path.as_ref().unwrap());
    let sliced_meta = read_audio_metadata(&out_path).unwrap();
    // Sample-accurate slice duration must be 1000ms (+/- 15ms rounding), never off by a 93ms FLAC frame!
    assert!(
        (985..=1015).contains(&sliced_meta.length_ms),
        "expected ~1000ms slice, got {}ms",
        sliced_meta.length_ms
    );
    assert_eq!(sliced_meta.properties["TITLE"], ["Late Slice"]);
    assert_eq!(sliced_meta.properties["ARTIST"], ["Guest Soloist"]);
    assert_eq!(sliced_meta.properties["ALBUM"], ["Midnight Tape"]);
    assert_eq!(sliced_meta.properties["ALBUMARTIST"], ["Neon Ensemble"]);
    assert_eq!(sliced_meta.properties["GENRE"], ["Synthwave"]);
    assert_eq!(sliced_meta.properties["DATE"], ["2024"]);
    assert_eq!(sliced_meta.properties["TRACKNUMBER"], ["2"]);
    assert_eq!(sliced_meta.properties["TRACKTOTAL"], ["3"]);
    assert_eq!(sliced_meta.properties["ISRC"], ["USRC12400002"]);
    let _ = repo;
}

#[cfg(unix)]
#[tokio::test]
async fn transcode_rejects_empty_zero_byte_output_and_skips_ffprobe_on_taglib_wav() {
    let scratch = Scratch::new();
    let wav = scratch.path("seed.wav");
    write_sine_wav(&wav, 44_100, 200);
    let flac24 = scratch.path("master24.flac");
    convert(
        &wav,
        &flac24,
        &[
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-bits_per_raw_sample",
            "24",
        ],
    );

    // 1. Fake ffmpeg exiting 0 after creating an empty 0-byte file must fail and clean up temp files.
    let empty_ffmpeg = scratch.path("empty-ffmpeg.sh");
    fs::write(
        &empty_ffmpeg,
        "#!/bin/sh\nfor out; do :; done\n: > \"$out\"\nexit 0\n",
    )
    .unwrap();
    super::common::set_mode(&empty_ffmpeg, 0o755);
    let dest = scratch.path("empty-dest");
    let err = transcode_file(&TranscodeFileRequest {
        source_path: flac24.clone(),
        dest_dir: Some(dest.clone()),
        preset_id: TranscodePresetId::Flac,
        stem: Some("broken".into()),
        ffmpeg_path: Some(empty_ffmpeg),
        encoder_preferences: rv_core::EncoderPreferences {
            flac_encoder: rv_core::FlacEncoderPreference::Ffmpeg,
            ..Default::default()
        },
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert_eq!(err.code, TranscodeErrorCode::TranscodeFailed);
    assert!(err.message.contains("empty output"));
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);

    // 2. Transcoding 24-bit FLAC -> WAV must NOT spawn ffprobe when TagLib already supplies bits_per_sample=24.
    let non_existent_ffprobe = scratch.path("must-not-spawn-ffprobe");
    let wav_dest = scratch.path("wav-dest");
    let runtime_req = TranscodeFileRequest {
        source_path: flac24,
        dest_dir: Some(wav_dest),
        preset_id: TranscodePresetId::Wav,
        stem: Some("fast24".into()),
        ..Default::default()
    };
    let wav_out = with_env_override(
        &[("RV_FFPROBE_PATH", non_existent_ffprobe.to_str())],
        || async { transcode_file(&runtime_req).await.unwrap() },
    )
    .await;
    let summary = rv_taglib::read_audio_tags_and_properties(&wav_out.output_path).unwrap();
    assert_eq!(summary.bits_per_sample, 24);

    // Verify optimal codec presets include VBR/application flags for Opus and Xing for MP3.
    let opus_args = preset_codec_args(TranscodePresetId::Opus160, None);
    assert!(opus_args.windows(2).any(|w| w == ["-vbr", "on"]));
    assert!(opus_args.windows(2).any(|w| w == ["-application", "audio"]));
    let mp3_args = preset_codec_args(TranscodePresetId::Mp3Vbr0, None);
    assert!(mp3_args.windows(2).any(|w| w == ["-write_xing", "1"]));
}

#[tokio::test]
async fn atomic_tag_edit_and_undo_leave_no_temp_artifacts_on_failure_or_success() {
    let scratch = Scratch::new();
    let dir = scratch.path("atomic-edits");
    fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("seed.wav");
    write_sine_wav(&wav, 44_100, 250);
    let flac = dir.join("track.flac");
    convert(&wav, &flac, &["-c:a", "flac"]);
    fs::remove_file(&wav).unwrap();

    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    scan_library_root(&db, &dir, &ScanOptions::default())
        .await
        .unwrap();
    let track_id = 1_i64;

    let cover = png_bytes();
    let applied = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "Atomic edit check".into(),
            data_dir: scratch.path("data"),
            edits: vec![TrackEditPlan {
                track_id,
                fields: BTreeMap::from([(
                    "TITLE".into(),
                    FieldAction::Set {
                        values: vec!["Atomic Title".into()],
                    },
                )]),
                cover: Some(CoverEdit::SetBase64 {
                    base64: b64(&cover),
                }),
            }],
        },
    )
    .await
    .unwrap();

    assert_eq!(
        fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        vec!["track.flac"]
    );

    undo_edit_batch(&db, applied.batch_id).await.unwrap();
    assert_eq!(
        fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        vec!["track.flac"]
    );
    let restored = repo.get_tracks(&[track_id]).unwrap().pop().unwrap();
    assert_eq!(restored.row.title, None);
    assert!(!restored.row.has_cover);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual before/after throughput benchmark"]
async fn benchmark_media_pipeline_throughput() {
    let scratch = Scratch::new();
    let root = scratch.path("bench-library");
    fs::create_dir_all(&root).unwrap();

    let seed_dir = scratch.path("seeds");
    fs::create_dir_all(&seed_dir).unwrap();
    let seed_wav = seed_dir.join("seed.wav");
    write_sine_wav(&seed_wav, 44_100, 1_500);

    let cover_2mb = large_png_cover(2 * 1024 * 1024);
    let seed_flac = seed_dir.join("seed.flac");
    let seed_mp3 = seed_dir.join("seed.mp3");
    let seed_m4a = seed_dir.join("seed.m4a");
    let seed_aac = seed_dir.join("seed.aac");
    let seed_flac24 = seed_dir.join("seed24.flac");

    convert(&seed_wav, &seed_flac, &["-c:a", "flac"]);
    convert(
        &seed_wav,
        &seed_mp3,
        &["-c:a", "libmp3lame", "-b:a", "192k"],
    );
    convert(&seed_wav, &seed_m4a, &["-c:a", "aac", "-b:a", "192k"]);
    convert(
        &seed_wav,
        &seed_aac,
        &["-c:a", "aac", "-b:a", "128k", "-f", "adts"],
    );
    convert(
        &seed_wav,
        &seed_flac24,
        &[
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-bits_per_raw_sample",
            "24",
        ],
    );

    for (path, album) in [
        (&seed_flac, "Lossless Classics"),
        (&seed_mp3, "MP3 Collection"),
        (&seed_m4a, "AAC Masters"),
        (&seed_flac24, "Studio 24Bit"),
    ] {
        write_audio_metadata(
            path,
            &TaglibWriteOptions {
                properties: Some(BTreeMap::from([
                    ("TITLE".into(), vec!["Benchmark Track".into()]),
                    ("ARTIST".into(), vec!["Benchmark Artist".into()]),
                    ("ALBUM".into(), vec![album.into()]),
                    ("ALBUMARTIST".into(), vec!["Benchmark Ensemble".into()]),
                    ("GENRE".into(), vec!["Electronic".into()]),
                    ("DATE".into(), vec!["2025".into()]),
                    ("TRACKNUMBER".into(), vec!["1/10".into()]),
                    ("DISCNUMBER".into(), vec!["1/1".into()]),
                ])),
                pictures: Some(vec![TaglibPictureInput {
                    data: cover_2mb.clone(),
                    mime_type: Some("image/png".into()),
                    description: Some("Front".into()),
                    picture_type: Some("Front Cover".into()),
                }]),
                id3v2_version: Some(4),
            },
        )
        .unwrap();
    }

    let mut all_standalone = Vec::with_capacity(240);
    for album_idx in 0..24 {
        let album_dir = root.join(format!(
            "Artist {:02}/Album {:02}",
            album_idx / 4,
            album_idx
        ));
        fs::create_dir_all(&album_dir).unwrap();
        for track_idx in 0..10 {
            let (src, ext) = match track_idx % 5 {
                0 | 1 => (&seed_flac, "flac"),
                2 => (&seed_mp3, "mp3"),
                3 => (&seed_m4a, "m4a"),
                _ => (&seed_aac, "aac"),
            };
            let dst = album_dir.join(format!(
                "{:02} - Track {:02}.{ext}",
                track_idx + 1,
                track_idx + 1
            ));
            fs::copy(src, &dst).unwrap();
            all_standalone.push(dst);
        }
    }
    for cue_idx in 0..4 {
        let cue_dir = root.join(format!("CUE Disc {:02}", cue_idx));
        fs::create_dir_all(&cue_dir).unwrap();
        fs::copy(&seed_flac24, cue_dir.join("disc.flac")).unwrap();
        let cue_text = format!(
            "REM GENRE Classical\nREM DATE 2025\nPERFORMER \"CUE Ensemble\"\nTITLE \"CUE Album {cue_idx}\"\nFILE \"disc.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Movement I\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Movement II\"\n    INDEX 01 00:00:35\n  TRACK 03 AUDIO\n    TITLE \"Movement III\"\n    INDEX 01 00:01:00\n"
        );
        fs::write(cue_dir.join("disc.cue"), cue_text).unwrap();
    }

    let walk_tree = scratch.path("walk-2400");
    for dir_idx in 0..120 {
        let sub = walk_tree.join(format!(
            "Label {:02}/Artist {:02}/Album {:03}",
            dir_idx / 20,
            dir_idx / 4,
            dir_idx
        ));
        fs::create_dir_all(&sub).unwrap();
        for file_idx in 0..20 {
            fs::write(
                sub.join(format!("{:02} - Song.flac", file_idx + 1)),
                b"stub",
            )
            .unwrap();
        }
    }

    // 1a. TagLib 8-thread parallel read_audio_metadata benchmark (full picture copies)
    let t_taglib = Instant::now();
    std::thread::scope(|scope| {
        for chunk in all_standalone.chunks(30) {
            scope.spawn(move || {
                for path in chunk {
                    let meta = read_audio_metadata(path).unwrap();
                    assert!(meta.sample_rate > 0);
                }
            });
        }
    });
    let taglib_ms = t_taglib.elapsed().as_secs_f64() * 1000.0;

    // 1b. TagLib 8-thread tags+properties fast-path (skips picture extraction completely)
    let t_taglib_tags = Instant::now();
    std::thread::scope(|scope| {
        for chunk in all_standalone.chunks(30) {
            scope.spawn(move || {
                for path in chunk {
                    let summary = read_audio_tags_and_properties(path).unwrap();
                    assert!(summary.sample_rate > 0);
                }
            });
        }
    });
    let taglib_tags_ms = t_taglib_tags.elapsed().as_secs_f64() * 1000.0;

    // 1c. TagLib 8-thread streaming-cover fast-path (zero intermediate cover copies + BLAKE3 hash)
    let t_taglib_stream = Instant::now();
    std::thread::scope(|scope| {
        for chunk in all_standalone.chunks(30) {
            scope.spawn(move || {
                for path in chunk {
                    let (summary, _hash) =
                        read_audio_metadata_streaming_cover(path, |bytes, _| cover_hash(bytes))
                            .unwrap();
                    assert!(summary.sample_rate > 0);
                }
            });
        }
    });
    let taglib_stream_ms = t_taglib_stream.elapsed().as_secs_f64() * 1000.0;

    // 2. Directory Walk benchmark on 2,400 files across 120 nested directories (median of 5 runs)
    let mut walk_samples = Vec::with_capacity(5);
    for _ in 0..5 {
        let t0 = Instant::now();
        let walked = walk_root_directory(&walk_tree, &[], None);
        assert_eq!(walked.files.len(), 2_400);
        walk_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    walk_samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let walk_2400_ms = walk_samples[2];

    // 3. Full Library Scan (initial ingest of 240 standalone + 4 CUE sheets = 252 DB tracks)
    let db = open_db();
    let t_scan = Instant::now();
    let initial_report = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    let full_scan_ms = t_scan.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(initial_report.added, 252);
    assert_eq!(initial_report.failed, 0);

    // 4. Incremental Unchanged Re-Scan (240 standalone + 4 CUE sheets = 244 skipped items, 0 updated)
    let t_rescan = Instant::now();
    let rescan_report = scan_library_root(&db, &root, &ScanOptions::default())
        .await
        .unwrap();
    let incr_scan_ms = t_rescan.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(rescan_report.skipped, 244);
    assert_eq!(rescan_report.updated, 0);
    assert_eq!(rescan_report.failed, 0);

    // 5. Probe benchmark: cold + warm probe_audio_file across 20 tracks
    let t_probe_cold = Instant::now();
    for path in &all_standalone[..20] {
        let info = probe_audio_file(path, None).await.unwrap();
        assert!(info.sample_rate.unwrap_or(0) > 0);
    }
    let probe_cold_ms = t_probe_cold.elapsed().as_secs_f64() * 1000.0;

    let t_probe_warm = Instant::now();
    for path in &all_standalone[..20] {
        let info = probe_audio_file(path, None).await.unwrap();
        assert!(info.sample_rate.unwrap_or(0) > 0);
    }
    let probe_warm_ms = t_probe_warm.elapsed().as_secs_f64() * 1000.0;

    // 6. Binary Path & Version Probe Cache (warm up once, then 200 path resolves + 10 version probes)
    let _ = get_tool_versions();
    let t_bin = Instant::now();
    for _ in 0..200 {
        let _ = resolve_ffmpeg_binary().unwrap();
        let _ = resolve_ffprobe_binary().unwrap();
    }
    for _ in 0..10 {
        let versions = get_tool_versions();
        assert!(versions.ffmpeg.is_some());
        assert!(versions.ffprobe.is_some());
    }
    let binaries_ms = t_bin.elapsed().as_secs_f64() * 1000.0;

    // 7. Transcode Pipeline (24-bit FLAC with 2 MiB cover -> WAV, FLAC, MP3 VBR0, Opus 160k + CUE slice)
    let out_dir = scratch.path("transcode-out");
    let t_transcode = Instant::now();
    for (preset_id, range, stem) in [
        (TranscodePresetId::Wav, None, "out-wav"),
        (TranscodePresetId::Flac, None, "out-flac"),
        (TranscodePresetId::Mp3Vbr0, None, "out-mp3"),
        (TranscodePresetId::Opus160, None, "out-opus"),
        (
            TranscodePresetId::Flac,
            Some(TimeRange {
                start_ms: 250,
                end_ms: Some(1_100),
            }),
            "out-cue-slice",
        ),
    ] {
        let out = transcode_file(&TranscodeFileRequest {
            source_path: seed_flac24.clone(),
            dest_dir: Some(out_dir.clone()),
            preset_id,
            stem: Some(stem.into()),
            time_range: range,
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(out.output_path.is_file());
    }
    let transcode_ms = t_transcode.elapsed().as_secs_f64() * 1000.0;

    let _ = Arc::new(AtomicBool::new(false)).load(Ordering::Relaxed);

    println!(
        "\n=== MEDIA PIPELINE BENCHMARK (OPTIMIZED) ===\n\
         taglib_8t_240files_ms         = {taglib_ms:.2} ms ({:.1} files/s)\n\
         taglib_8t_tags_only_ms        = {taglib_tags_ms:.2} ms ({:.1} files/s)\n\
         taglib_8t_stream_cover_ms     = {taglib_stream_ms:.2} ms ({:.1} files/s)\n\
         walk_2400_files_120_dirs_ms   = {walk_2400_ms:.2} ms ({:.1} files/s)\n\
         full_scan_252_tracks_ms       = {full_scan_ms:.2} ms ({:.1} tracks/s)\n\
         incr_rescan_252_tracks_ms     = {incr_scan_ms:.2} ms ({:.1} tracks/s)\n\
         probe_20_tracks_cold_ms       = {probe_cold_ms:.2} ms ({:.1} tracks/s)\n\
         probe_20_tracks_cached_ms     = {probe_warm_ms:.2} ms ({:.1} tracks/s)\n\
         binaries_200res_10ver_ms      = {binaries_ms:.2} ms\n\
         transcode_5_jobs_ms           = {transcode_ms:.2} ms\n\
         ============================================\n",
        240_000.0 / taglib_ms,
        240_000.0 / taglib_tags_ms,
        240_000.0 / taglib_stream_ms,
        2_400_000.0 / walk_2400_ms,
        252_000.0 / full_scan_ms,
        252_000.0 / incr_scan_ms,
        20_000.0 / probe_cold_ms,
        20_000.0 / probe_warm_ms,
    );
}

#[tokio::test]
async fn edit_and_undo_550_tracks_with_cover_benchmark() {
    let scratch = super::common::Scratch::new();
    let cover_file = scratch.path("cover.png");
    fs::write(&cover_file, super::common::png_bytes()).unwrap();
    let mut tracks = Vec::with_capacity(550);
    for i in 0..550 {
        let p = scratch.path(&format!("edit_bench_{i:04}.wav"));
        super::common::write_sine_wav(&p, 44_100, 100);
        tracks.push(super::common::dummy_track(p.to_str().unwrap()));
    }
    let db = rv_db::LibraryDatabase::open(scratch.path("edit_550.db")).unwrap();
    let repo = rv_db::LibraryRepository::new(db.clone());
    let up = repo.upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = tracks
        .iter()
        .map(|row| up.track_ids_by_key[&row.track_key])
        .collect();
    let cover_path = cover_file.to_string_lossy().into_owned();
    let edits: Vec<rv_core::TrackEditPlan> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| rv_core::TrackEditPlan {
            track_id: id,
            fields: std::collections::BTreeMap::from([(
                "TITLE".into(),
                rv_core::FieldAction::Set {
                    values: vec![format!("Bench {i}")],
                },
            )]),
            cover: Some(rv_core::CoverEdit::SetFile {
                path: cover_path.clone(),
            }),
        })
        .collect();

    db.reset_telemetry();
    let t_apply = Instant::now();
    let applied = crate::metadata_edit::apply_track_edits(
        &db,
        &crate::metadata_edit::ApplyEditsRequest {
            taglib: None,
            source: rv_core::EditSource::UiBatch,
            summary: "bench 550".into(),
            data_dir: scratch.path("data"),
            edits,
        },
    )
    .await
    .unwrap();
    let apply_550_ms = t_apply.elapsed().as_secs_f64() * 1000.0;
    let apply_txs = db.telemetry_snapshot().sqlite.transaction_count;
    assert_eq!(applied.updated_track_ids.len(), 550);

    db.reset_telemetry();
    let t_undo = Instant::now();
    let undone = crate::metadata_edit::undo_edit_batch(&db, applied.batch_id)
        .await
        .unwrap();
    let undo_550_ms = t_undo.elapsed().as_secs_f64() * 1000.0;
    let undo_txs = db.telemetry_snapshot().sqlite.transaction_count;
    assert_eq!(undone.restored_track_ids.len(), 550);

    println!(
        "\n[MM-MEDIA EDIT/UNDO 550 BENCHMARK]\n\
         apply_550_ms={apply_550_ms:.2} apply_txs={apply_txs} undo_550_ms={undo_550_ms:.2} undo_txs={undo_txs}"
    );
}
