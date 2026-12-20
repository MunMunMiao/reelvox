use rv_core::{TranscodeOutcomeStatus, TranscodePresetId};
use rv_db::LibraryRepository;
use rv_taglib::{
    TaglibPictureInput, TaglibWriteOptions, read_audio_metadata, write_audio_metadata,
};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::sync::atomic::Ordering;

use super::common::{Scratch, png_bytes, write_sine_wav};
use crate::probe::probe_audio_file;
use crate::scanner::{ScanOptions, scan_library_root};
use crate::transcoder::{
    TranscodeErrorCode, TranscodeFileRequest, TranscodeTracksRequest, get_transcode_preset,
    list_transcode_presets, transcode_file, transcode_tracks,
};

fn props(pairs: &[(&str, &str)]) -> TaglibWriteOptions {
    TaglibWriteOptions {
        properties: Some(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), vec![(*value).to_owned()]))
                .collect(),
        ),
        pictures: None,
        id3v2_version: None,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn transcode_retries_publication_when_a_target_appears_during_encoding() {
    let scratch = Scratch::new();
    let source = scratch.path("input.wav");
    write_sine_wav(&source, 44_100, 80);
    let dest = scratch.path("out");
    let ffmpeg = scratch.path("ffmpeg.sh");
    fs::write(
        &ffmpeg,
        r#"#!/bin/sh
for output; do :; done
dir=$(dirname "$output")
test -f "$dir/.song.mp3.rv-reserve" || exit 1
printf 'late file' > "$dir/song.mp3"
printf 'finished encode' > "$output"
"#,
    )
    .unwrap();
    super::common::set_mode(&ffmpeg, 0o700);
    let result = transcode_file(&TranscodeFileRequest {
        source_path: source,
        dest_dir: Some(dest.clone()),
        preset_id: TranscodePresetId::Mp3Cbr320,
        stem: Some("song".into()),
        ffmpeg_path: Some(ffmpeg),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(result.output_path, dest.join("song (1).mp3"));
    assert_eq!(fs::read(result.output_path).unwrap(), b"finished encode");
    assert_eq!(fs::read(dest.join("song.mp3")).unwrap(), b"late file");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcode_concurrent_jobs_publish_distinct_outputs_and_preserve_source() {
    let scratch = Scratch::new();
    let source = scratch.path("song.wav");
    write_sine_wav(&source, 44_100, 80);
    let original = fs::read(&source).unwrap();
    let case_insensitive = scratch.path("Song.wav").try_exists().unwrap();
    let first = TranscodeFileRequest {
        source_path: source.clone(),
        dest_dir: Some(scratch.dir.path().to_owned()),
        preset_id: TranscodePresetId::Wav,
        stem: Some("song".into()),
        ..Default::default()
    };
    let second = TranscodeFileRequest {
        stem: Some(if case_insensitive { "Song" } else { "song" }.into()),
        ..first.clone()
    };
    let first = tokio::spawn(async move { transcode_file(&first).await.unwrap() });
    let second = tokio::spawn(async move { transcode_file(&second).await.unwrap() });
    let (first, second) = tokio::join!(first, second);
    let mut filenames = [first.unwrap(), second.unwrap()].map(|output| {
        assert!(output.output_path.is_file());
        output.output_path.file_name().unwrap().to_ascii_lowercase()
    });
    filenames.sort_unstable();
    assert_eq!(filenames, ["song (1).wav", "song (2).wav"]);
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read_dir(scratch.dir.path()).unwrap().count(), 3);
}

#[tokio::test]
async fn transcodes_presets_collision_cancel_and_batch() {
    let presets = list_transcode_presets();
    assert_eq!(
        presets.iter().map(|preset| preset.id).collect::<Vec<_>>(),
        vec![
            TranscodePresetId::Mp3Cbr320,
            TranscodePresetId::Mp3Vbr0,
            TranscodePresetId::Aac256,
            TranscodePresetId::Alac,
            TranscodePresetId::Flac,
            TranscodePresetId::Opus160,
            TranscodePresetId::Wav,
            TranscodePresetId::WavPack,
            TranscodePresetId::Dsf,
            TranscodePresetId::Aiff,
            TranscodePresetId::W64,
        ]
    );
    assert!(get_transcode_preset(TranscodePresetId::Flac).lossless);

    let scratch = Scratch::new();
    let dest = scratch.path("out");
    fs::create_dir_all(&dest).unwrap();
    write_sine_wav(&scratch.path("seed.wav"), 44_100, 400);
    super::common::convert(
        &scratch.path("seed.wav"),
        &scratch.path("master-24.flac"),
        &[
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-bits_per_raw_sample",
            "24",
        ],
    );
    let png = png_bytes();
    write_audio_metadata(
        &scratch.path("master-24.flac"),
        &TaglibWriteOptions {
            properties: Some(
                [
                    ("TITLE", "七里香 24bit"),
                    ("ARTIST", "周杰伦"),
                    ("ALBUM", "七里香"),
                    ("DATE", "2004"),
                ]
                .into_iter()
                .map(|(key, value)| (key.to_owned(), vec![value.to_owned()]))
                .collect(),
            ),
            pictures: Some(vec![TaglibPictureInput {
                data: png,
                mime_type: Some("image/png".into()),
                description: Some("Front".into()),
                picture_type: Some("Front Cover".into()),
            }]),
            id3v2_version: None,
        },
    )
    .unwrap();
    for preset in presets {
        if preset.id == TranscodePresetId::Dsf {
            let err = transcode_file(&TranscodeFileRequest {
                source_path: scratch.path("master-24.flac"),
                dest_dir: Some(dest.clone()),
                preset_id: preset.id,
                ..Default::default()
            })
            .await
            .unwrap_err();
            assert_eq!(err.code, TranscodeErrorCode::InvalidInput);
            continue;
        }
        if preset.id == TranscodePresetId::WavPack {
            let default_supports_wv = crate::resolve_ffmpeg_binary()
                .ok()
                .and_then(|p| crate::probe_ffmpeg_capabilities(Some(&p)))
                .is_some_and(|c| c.muxers.contains("wv") && c.encoders.contains("wavpack"));
            let path_ffmpeg_with_wv = if default_supports_wv {
                None
            } else {
                std::env::var_os("PATH").and_then(|paths| {
                    let bin_name = if cfg!(windows) {
                        "ffmpeg.exe"
                    } else {
                        "ffmpeg"
                    };
                    std::env::split_paths(&paths)
                        .map(|dir| dir.join(bin_name))
                        .find(|cand| {
                            cand.is_file()
                                && crate::probe_ffmpeg_capabilities(Some(cand)).is_some_and(|c| {
                                    c.muxers.contains("wv") && c.encoders.contains("wavpack")
                                })
                        })
                })
            };
            if !default_supports_wv && path_ffmpeg_with_wv.is_none() {
                let err = transcode_file(&TranscodeFileRequest {
                    source_path: scratch.path("master-24.flac"),
                    dest_dir: Some(dest.clone()),
                    preset_id: preset.id,
                    ..Default::default()
                })
                .await
                .unwrap_err();
                assert_eq!(err.code, TranscodeErrorCode::TranscodeFailed);
                continue;
            }
            let output = transcode_file(&TranscodeFileRequest {
                source_path: scratch.path("master-24.flac"),
                dest_dir: Some(dest.clone()),
                preset_id: preset.id,
                ffmpeg_path: path_ffmpeg_with_wv,
                ..Default::default()
            })
            .await
            .unwrap();
            assert!(output.output_path.is_file(), "{}", preset.id.as_str());
            let probed = probe_audio_file(&output.output_path, None).await.unwrap();
            assert_eq!(probed.container, preset.container, "{}", preset.id.as_str());
            continue;
        }
        let output = transcode_file(&TranscodeFileRequest {
            source_path: scratch.path("master-24.flac"),
            dest_dir: Some(dest.clone()),
            preset_id: preset.id,
            id3v2_version: (preset.id == TranscodePresetId::Mp3Cbr320).then_some(3),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(output.output_path.is_file(), "{}", preset.id.as_str());
        let expects_tags = preset.id != TranscodePresetId::W64;
        assert_eq!(output.tags_carried, expects_tags, "{}", preset.id.as_str());
        assert_eq!(
            output.cover_carried,
            preset.carries_cover && expects_tags,
            "{}",
            preset.id.as_str()
        );
        let probed = probe_audio_file(&output.output_path, None).await.unwrap();
        assert_eq!(probed.container, preset.container, "{}", preset.id.as_str());
        if expects_tags {
            let tags = read_audio_metadata(&output.output_path).unwrap();
            assert_eq!(
                tags.properties
                    .get("TITLE")
                    .and_then(|values| values.first())
                    .map(String::as_str),
                Some("七里香 24bit"),
                "{}",
                preset.id.as_str()
            );
        }
        if preset.id == TranscodePresetId::Wav {
            assert_eq!(probed.codec, "pcm_s24le");
            assert_eq!(probed.bit_depth, Some(24));
        }
        if preset.id == TranscodePresetId::Mp3Cbr320 {
            assert_eq!(fs::read(&output.output_path).unwrap()[3], 3);
        }
    }
    let again = transcode_file(&TranscodeFileRequest {
        source_path: scratch.path("master-24.flac"),
        dest_dir: Some(dest.clone()),
        preset_id: TranscodePresetId::Flac,
        tag_overrides: Some(std::collections::BTreeMap::from([(
            "EMPTY_UNSAVED".into(),
            vec![],
        )])),
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(again.output_path.ends_with("master-24 (1).flac"));
    assert!(!again.tags_carried);
    assert!(again.cover_carried);
    assert_eq!(
        read_audio_metadata(&again.output_path).unwrap().properties["TITLE"],
        ["七里香 24bit"]
    );
    let default_dir = transcode_file(&TranscodeFileRequest {
        source_path: scratch.path("master-24.flac"),
        preset_id: TranscodePresetId::Flac,
        ..Default::default()
    })
    .await
    .unwrap();
    assert!(
        default_dir
            .output_path
            .components()
            .any(|component| component.as_os_str() == "transcoded")
    );

    assert_eq!(
        transcode_file(&TranscodeFileRequest {
            source_path: PathBuf::new(),
            preset_id: TranscodePresetId::Flac,
            ..Default::default()
        })
        .await
        .unwrap_err()
        .code,
        TranscodeErrorCode::InvalidInput
    );
    let cancel = Arc::new(AtomicBool::new(true));
    assert_eq!(
        transcode_file(&TranscodeFileRequest {
            source_path: scratch.path("master-24.flac"),
            dest_dir: Some(dest.clone()),
            preset_id: TranscodePresetId::Flac,
            cancel: Some(cancel),
            ..Default::default()
        })
        .await
        .unwrap_err()
        .code,
        TranscodeErrorCode::Cancelled
    );

    #[cfg(unix)]
    {
        let sleepy = scratch.path("sleepy-ffmpeg.sh");
        fs::write(&sleepy, "#!/bin/sh\nsleep 30\n").unwrap();
        super::common::set_mode(&sleepy, 0o755);
        let mid = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&mid);
        let task = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let cancelled = transcode_file(&TranscodeFileRequest {
            source_path: scratch.path("master-24.flac"),
            dest_dir: Some(dest.clone()),
            preset_id: TranscodePresetId::Flac,
            stem: Some("slow".into()),
            cancel: Some(mid),
            ffmpeg_path: Some(sleepy),
            encoder_preferences: rv_core::EncoderPreferences {
                flac_encoder: rv_core::FlacEncoderPreference::Ffmpeg,
                ..Default::default()
            },
            ..Default::default()
        })
        .await;
        task.abort();
        assert_eq!(cancelled.unwrap_err().code, TranscodeErrorCode::Cancelled);
        assert!(fs::read_dir(&dest).unwrap().all(|entry| {
            let name = entry.unwrap().file_name();
            let name = name.to_string_lossy();
            !name.contains(".rv-tmp-") && !name.ends_with(".rv-reserve")
        }));
    }

    let scan_dir = scratch.path("scan");
    fs::create_dir_all(&scan_dir).unwrap();
    super::common::convert(
        &scratch.path("seed.wav"),
        &scan_dir.join("normal-plain.flac"),
        &["-c:a", "flac"],
    );
    write_audio_metadata(
        &scan_dir.join("normal-plain.flac"),
        &props(&[("TITLE", "Normal Song")]),
    )
    .unwrap();
    fs::copy(
        scan_dir.join("normal-plain.flac"),
        scan_dir.join("cue-src.flac"),
    )
    .unwrap();
    fs::write(scan_dir.join("slice.cue"), "TITLE \"Slice Album\"\nPERFORMER \"Slice Artist\"\nFILE \"cue-src.flac\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Half Track\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Tail Track\"\n    INDEX 01 00:00:15\n").unwrap();
    fs::write(scan_dir.join("corrupt.mp3"), b"").unwrap();
    fs::copy(scratch.path("seed.wav"), scan_dir.join("vanished.wav")).unwrap();
    let handle = super::common::open_db();
    let repo = LibraryRepository::new(handle.clone());
    scan_library_root(
        &handle,
        &scan_dir,
        &ScanOptions {
            worklist_id: Some(handle.default_worklist_id()),
            ..ScanOptions::default()
        },
    )
    .await
    .unwrap();
    fs::remove_file(scan_dir.join("vanished.wav")).unwrap();
    let lookup = |needle: &str, cue: bool| -> i64 {
        repo.handle()
            .with_conn(|conn| {
                conn.query_row(
                    r#"SELECT "id" FROM "tracks" WHERE "path" LIKE ?1 AND ((?2 = 1 AND "cue_path" IS NOT NULL) OR (?2 = 0 AND "cue_path" IS NULL)) ORDER BY "id" LIMIT 1"#,
                    rusqlite::params![format!("%{needle}"), if cue { 1 } else { 0 }],
                    |row| row.get(0),
                )
                .map_err(rv_db::DatabaseError::from)
            })
            .unwrap_or(0)
    };
    let id_normal = lookup("normal-plain.flac", false);
    let id_cue = lookup("cue-src.flac", true);
    let id_missing = lookup("vanished.wav", false);
    let id_corrupt = lookup("corrupt.mp3", false);
    let batch = transcode_tracks(
        &handle,
        &TranscodeTracksRequest {
            taglib: None,
            worklist_id: handle.default_worklist_id(),
            track_ids: vec![id_normal, id_cue, id_missing, id_corrupt],
            dest_dir: Some(scratch.path("batch-out")),
            preset_id: TranscodePresetId::Flac,
            cancel: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(batch.completed >= 2, "completed {}", batch.completed);
    assert_eq!(batch.skipped, 1);
    assert_eq!(batch.failed, 1);
    assert!(
        batch
            .outcomes
            .iter()
            .any(|item| item.track_id == id_normal
                && item.status == TranscodeOutcomeStatus::Completed)
    );
}

#[tokio::test]
async fn worker_tag_write_errors_only_publish_best_effort_failures() {
    use rv_taglib::TaglibErrorKind;

    use crate::taglib_exec::tests::FailingTaglib;

    let scratch = Scratch::new();
    let source = scratch.path("track.wav");
    write_sine_wav(&source, 44_100, 80);
    let db = super::common::open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = super::common::dummy_track(source.to_str().unwrap());
    let id = repo
        .upsert_tracks(std::slice::from_ref(&track))
        .unwrap()
        .track_ids_by_key[&track.track_key];
    let rows = repo.get_tracks(&[id]).unwrap();
    for kind in [
        TaglibErrorKind::Crashed,
        TaglibErrorKind::Timeout,
        TaglibErrorKind::Unsupported,
    ] {
        let dest = scratch.path(kind.as_str());
        let taglib = Arc::new(FailingTaglib::new(kind));
        let (report, cancelled) = crate::transcode_loaded_tracks_with_progress(
            rows.clone(),
            &TranscodeTracksRequest {
                worklist_id: db.default_worklist_id(),
                track_ids: vec![id],
                dest_dir: Some(dest.clone()),
                preset_id: TranscodePresetId::Wav,
                cancel: None,
                taglib: Some(taglib.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
        assert!(!cancelled);
        let staged = taglib.staged_writes.lock().unwrap();
        assert_eq!(staged.len(), 1);
        assert!(!staged[0].exists());
        if kind == TaglibErrorKind::Unsupported {
            assert_eq!(report.completed, 1);
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        } else {
            assert_eq!(report.failed, 1);
            assert_eq!(report.outcomes[0].status, TranscodeOutcomeStatus::Failed);
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        }
    }
}
