#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rv_app::worker::{
    WorkerCounts, WorkerExecutable, WorkerMode, WorkerPoolConfig, WorkerSupervisor,
};
use rv_app::{AppService, AppServiceConfig, map_domain_error_to_rpc};
use rv_audio::{
    AudioTapSnapshot, AudioTrackSource, DecodeCancelToken, PlayerStatus, ReplayGainMode,
    ReplayGainSettings, SpectrogramRequest, TapPoint, WindowKind, compute_spectrogram,
};
use rv_core::{
    AddPathsParams, ApplyEditsResult, BatchEditRequest, CoverEdit, FieldAction, FileFailureCode,
    LibraryQuery, RpcErrorCode, RpcErrorPayload, ScanReport, TrackRow, TranscodeOutcomeStatus,
    TranscodePresetId, TranscodeStartParams, UndoBatchParams, UpdateTagsInput,
};
use rv_media::TranscodeTracksRequest;
use rv_media::lyrics::LyricsKind;
use rv_taglib::{
    TaglibCallOptions, TaglibErrorKind, TaglibPictureInput, read_audio_metadata,
    write_audio_metadata_parts,
};
use serde_json::{Value, json};

const WORKER_BIN: &str = env!("CARGO_BIN_EXE_reelvox-worker");
const NO_WORKERS: WorkerCounts = WorkerCounts {
    taglib: 0,
    spectrogram: 0,
};
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x00, 0x01, 0x05, 0xFE, 0x02, 0xFE, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
    0xAE, 0x42, 0x60, 0x82,
];

struct Fixture {
    dir: tempfile::TempDir,
    markers: PathBuf,
    executable: WorkerExecutable,
}

impl Fixture {
    fn new(rules: Value) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let markers = dir.path().join("markers");
        fs::create_dir(&markers).expect("create marker directory");
        let config = dir.path().join("fault-config.json");
        fs::write(
            &config,
            json!({"markers":markers, "rules":rules}).to_string(),
        )
        .expect("write worker config");
        let executable = WorkerExecutable {
            program: WORKER_BIN.into(),
            prefix_args: vec!["--test-fault-config".into(), config.into_os_string()],
        };
        Self {
            dir,
            markers,
            executable,
        }
    }

    fn app(&self, worker_pool_config: WorkerPoolConfig) -> AppService {
        let mut config = AppServiceConfig::in_memory_for_testing(self.dir.path().join("app"));
        config.worker_mode = WorkerMode::Subprocess;
        config.worker_executable = Some(self.executable.clone());
        config.worker_pool_config = worker_pool_config;
        AppService::open(config).expect("open subprocess AppService")
    }

    fn wav(&self, name: &str, frames: u32) -> PathBuf {
        let path = self.dir.path().join(name);
        write_wav(&path, frames);
        path
    }

    fn pids(&self, operation: &str, file: &str) -> Vec<u32> {
        fs::read_dir(&self.markers)
            .expect("read marker directory")
            .map(|entry| entry.expect("read marker").file_name())
            .filter_map(|name| {
                let mut parts = name.to_str()?.splitn(4, '-');
                let pid = parts.next()?.parse::<u32>().ok()?;
                let _sequence = parts.next()?;
                let op = parts.next()?;
                let name = parts.next()?;
                let matches = file
                    .strip_suffix('*')
                    .map_or(file == name, |prefix| name.starts_with(prefix));
                (operation == op && matches).then_some(pid)
            })
            .inspect(|pid| assert_ne!(*pid, std::process::id()))
            .collect()
    }

    async fn wait_for_request(&self, operation: &str, file: &str) -> u32 {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(pid) = self.pids(operation, file).first() {
                    return *pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child did not enter the requested operation")
    }
}

fn write_wav(path: &Path, frames: u32) {
    let rate = 44_100_u32;
    let len = frames * 4;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes());
    wav.extend_from_slice(&4_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&len.to_le_bytes());
    for frame in 0..frames {
        let phase = f64::from(frame % 100) * std::f64::consts::TAU / 100.0;
        wav.extend_from_slice(&((phase.sin() * 8192.0) as i16).to_le_bytes());
        wav.extend_from_slice(&((phase.cos() * 8192.0) as i16).to_le_bytes());
    }
    fs::write(path, wav).expect("write stereo WAV");
}

fn seed(path: &Path, gain: bool, cover: bool) {
    let mut props = BTreeMap::from([("TITLE".into(), vec!["Original".into()])]);
    if gain {
        props.insert("REPLAYGAIN_TRACK_GAIN".into(), vec!["-6.02 dB".into()]);
    }
    let pictures = [TaglibPictureInput::new(TINY_PNG.to_vec())];
    let result =
        write_audio_metadata_parts(path, Some(&props), cover.then_some(&pictures), Some(4))
            .expect("seed fixture tags");
    assert!(result.unsaved_fields.is_empty(), "{result:?}");
}

fn worklist(app: &AppService) -> i64 {
    app.list_worklists()
        .expect("list worklists")
        .into_iter()
        .find(|list| list.is_default)
        .expect("default worklist")
        .id
}

async fn import(app: &AppService, paths: &[PathBuf]) -> ScanReport {
    app.add_paths(&AddPathsParams {
        worklist_id: worklist(app),
        paths: paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        full: None,
    })
    .await
    .expect("import paths")
}

fn row(app: &AppService, name: &str) -> TrackRow {
    app.query_tracks(&LibraryQuery::default())
        .expect("query tracks")
        .rows
        .into_iter()
        .find(|row| {
            Path::new(&row.path)
                .file_name()
                .is_some_and(|file| file == name)
        })
        .expect("imported track is missing")
}

async fn edit_title(
    app: &AppService,
    track_id: i64,
    title: &str,
) -> Result<ApplyEditsResult, RpcErrorPayload> {
    let input: UpdateTagsInput = serde_json::from_value(json!({
        "summary": "Change title",
        "edits": [{"trackId": track_id, "fields": {"TITLE": {"kind": "set", "values": [title]}}}]
    }))
    .expect("edit request");
    app.update_tags(input).await
}

fn enable_replay_gain(app: &AppService) {
    app.transport().set_replay_gain(ReplayGainSettings {
        mode: ReplayGainMode::Track,
        ..ReplayGainSettings::default()
    });
}

fn playback_peak(app: &AppService, source: AudioTrackSource) -> f32 {
    let tap = app.transport().audio_tap();
    let _lease = tap.subscribe();
    assert!(app.transport().load_and_play(source));
    assert_eq!(app.transport().state().status, PlayerStatus::Playing);
    let mut snapshot = AudioTapSnapshot::default();
    let start = Instant::now();
    loop {
        tap.read_snapshot(TapPoint::PreFader, 1024, &mut snapshot);
        let peak = snapshot
            .samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max);
        if peak > 0.02 {
            return peak;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "player produced no PCM"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn taglib_operations_run_in_child_processes() {
    let fixture = Fixture::new(json!([]));
    let app = fixture.app(WorkerPoolConfig::default());
    let main = fixture.wav("main.wav", 88_200);
    let second = fixture.wav("second.wav", 88_400);
    seed(&main, true, true);
    seed(&second, false, false);

    let music = fixture.dir.path().join("album");
    fs::create_dir(&music).expect("create album");
    fs::rename(&main, music.join("main.wav")).expect("move WAV");
    let main = music.join("main.wav");
    let report = app
        .scan_root(&music, Some(worklist(&app)), false)
        .await
        .expect("scan library");
    assert_eq!((report.added, report.failed), (1, 0));
    assert_eq!(import(&app, &[second]).await.added, 1);
    let main_row = row(&app, "main.wav");
    let second_id = row(&app, "second.wav").id;
    let embedded = read_audio_metadata(&main)
        .expect("read artwork in-process")
        .pictures;
    let hash = rv_core::hash::cover_hash(&embedded[0].data);
    assert_eq!(main_row.cover_hash.as_deref(), Some(hash.as_str()));
    let cover = app
        .resolve_cover(main_row.id)
        .expect("resolve cover")
        .expect("embedded cover");
    assert_eq!(
        fs::read(cover.file_path).expect("read cached artwork"),
        TINY_PNG
    );

    let disc = fixture.wav("disc.wav", 96_000);
    let cue = disc.with_extension("cue");
    fs::write(&cue, "FILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"CUE title\"\n    INDEX 01 00:00:00\n")
        .expect("write CUE fixture");
    let cue_report = import(&app, &[cue]).await;
    assert_eq!(
        (cue_report.added, cue_report.failed),
        (1, 0),
        "{cue_report:?}"
    );
    assert_eq!(row(&app, "disc.wav").cue_track_no, Some(1));
    assert_eq!(fixture.pids("summary", "disc.wav").len(), 1);

    let single = edit_title(&app, main_row.id, "Single")
        .await
        .expect("edit title");
    assert_eq!(
        read_audio_metadata(&main)
            .expect("read single edit")
            .properties["TITLE"],
        ["Single"]
    );
    let art = fixture.dir.path().join("cover.png");
    fs::write(&art, TINY_PNG).expect("cover file");
    let result = app
        .set_cover(rv_core::SetCoverInput {
            source: None,
            summary: "Remove cover".into(),
            track_ids: vec![main_row.id],
            cover: CoverEdit::Clear,
        })
        .await
        .expect("clear cover");
    assert!(
        read_audio_metadata(&main)
            .expect("read cleared cover")
            .pictures
            .is_empty()
    );
    app.undo_batch(&UndoBatchParams {
        batch_id: result.batch_id,
    })
    .await
    .expect("undo cover");
    let batch = app
        .batch_apply(&BatchEditRequest {
            worklist_id: worklist(&app),
            track_ids: vec![main_row.id, second_id],
            fields: [(
                "TITLE".into(),
                FieldAction::Set {
                    values: vec!["Batch".into()],
                },
            )]
            .into(),
            rules: vec![],
            cover: Some(CoverEdit::SetFile {
                path: art.to_string_lossy().into_owned(),
            }),
            summary: None,
        })
        .await
        .expect("batch tags and cover");
    assert_eq!(batch.updated_track_ids.len(), 2);
    assert_eq!(row(&app, "main.wav").title.as_deref(), Some("Batch"));
    assert_eq!(
        row(&app, "second.wav").cover_hash.as_deref(),
        Some(hash.as_str())
    );
    let restored = app
        .undo_batch(&UndoBatchParams {
            batch_id: batch.batch_id,
        })
        .await
        .expect("undo batch");
    assert_eq!(restored.restored_track_ids.len(), 2);
    assert_eq!(row(&app, "main.wav").title.as_deref(), Some("Single"));
    assert!(!row(&app, "second.wav").has_cover);
    app.undo_batch(&UndoBatchParams {
        batch_id: single.batch_id,
    })
    .await
    .expect("undo title");
    let original = read_audio_metadata(&main).expect("read restored tags");
    assert_eq!(original.properties["TITLE"], ["Original"]);
    assert_eq!(original.pictures[0].data, TINY_PNG);

    assert!(
        app.load_track_lyrics(main_row.id)
            .await
            .expect("load lyrics")
            .embedded
            .is_none()
    );
    app.save_track_lyrics(
        main_row.id,
        LyricsKind::Unsynced,
        "Worker lyrics".into(),
        Some(rv_app::LyricsSaveTarget::EmbeddedOnly),
    )
    .await
    .expect("save embedded lyrics");
    let lyrics = app
        .load_track_lyrics(main_row.id)
        .await
        .expect("reload lyrics");
    assert_eq!(
        lyrics.embedded.expect("embedded lyrics").text,
        "Worker lyrics"
    );
    let prior_tag_reads = fixture.pids("tags", "main.wav").len();
    enable_replay_gain(&app);
    let peak = playback_peak(
        &app,
        AudioTrackSource::from_track_row(&row(&app, "main.wav")),
    );
    assert!(
        (0.11..0.14).contains(&peak),
        "ReplayGain should halve 0.25: {peak}"
    );
    assert_eq!(fixture.pids("tags", "main.wav").len(), prior_tag_reads + 1);
    for operation in ["summary", "cover", "metadata", "write"] {
        assert!(
            !fixture.pids(operation, "main.wav").is_empty(),
            "no child marker for {operation}"
        );
    }
    assert!(!fixture.pids("write", ".rv-edit-*").is_empty());
    app.dispose().await;
    assert_eq!(app.worker_counts(), NO_WORKERS);
}

#[tokio::test]
async fn sequential_reads_reuse_one_worker_and_idle_workers_are_reaped() {
    let fixture = Fixture::new(json!([]));
    let config = WorkerPoolConfig {
        idle_timeout: Duration::from_millis(150),
        ..WorkerPoolConfig::default()
    };
    let app = fixture.app(config);
    assert_eq!(app.worker_counts(), NO_WORKERS);
    let path = fixture.wav("reuse.wav", 5000);
    assert_eq!(import(&app, &[path]).await.added, 1);
    let id = row(&app, "reuse.wav").id;
    for _ in 0..20 {
        app.load_track_lyrics(id).await.expect("read lyrics");
    }
    let pids = fixture.pids("tags", "reuse.wav");
    assert_eq!(pids.len(), 20);
    assert_eq!(pids.into_iter().collect::<BTreeSet<_>>().len(), 1);
    assert_eq!(app.worker_counts().taglib, 1);
    tokio::time::timeout(Duration::from_secs(2), async {
        while app.worker_counts() != NO_WORKERS {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle worker should be reaped");
}

#[tokio::test]
async fn reserved_slot_bypasses_scans_and_hung_replay_gain_keeps_unity_gain() {
    let gate = tempfile::tempdir().expect("gate dir");
    let release = gate.path().join("release");
    let fixture = Fixture::new(json!([
        {"operation":"summary", "file":"slow-*", "effect":{"wait_for":release}},
        {"operation":"tags", "file":"hang.wav", "effect":"hang"}
    ]));
    let app = fixture.app(WorkerPoolConfig {
        max_workers: 3,
        ..WorkerPoolConfig::default()
    });
    let hang = fixture.wav("hang.wav", 88_200);
    seed(&hang, true, true);
    assert_eq!(import(&app, &[hang]).await.added, 1);
    let slow = (0..3)
        .map(|index| fixture.wav(&format!("slow-{index}.wav"), 4000 + index))
        .collect::<Vec<_>>();
    let scan_app = app.clone();
    let scan = tokio::spawn(async move { import(&scan_app, &slow).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.pids("summary", "slow-*").len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("background slots filled");

    let track = row(&app, "hang.wav");
    let cover = tokio::time::timeout(
        Duration::from_secs(1),
        app.run_blocking(move |app| app.resolve_cover(track.id)),
    )
    .await
    .expect("interactive read bypasses scan queue")
    .expect("cover result");
    assert!(cover.is_some());
    assert_eq!(fixture.pids("cover", "hang.wav").len(), 1);
    assert_eq!(fixture.pids("summary", "slow-*").len(), 2);
    assert!(!scan.is_finished());

    enable_replay_gain(&app);
    let started = Instant::now();
    let peak = playback_peak(
        &app,
        AudioTrackSource::from_track_row(&row(&app, "hang.wav")),
    );
    assert!(
        (0.23..0.27).contains(&peak),
        "timed out gain read should keep unity: {peak}"
    );
    assert!((Duration::from_millis(2700)..Duration::from_secs(5)).contains(&started.elapsed()));
    assert_eq!(fixture.pids("tags", "hang.wav").len(), 1);
    assert!(!scan.is_finished());
    assert!(app.transport().toggle_play_pause());
    fs::write(release, []).expect("release background workers");
    let report = scan.await.expect("scan task");
    assert_eq!((report.added, report.failed), (3, 0), "{report:?}");
}

#[tokio::test]
async fn poison_file_crash_is_corrupt_and_does_not_stop_scanning() {
    let fixture =
        Fixture::new(json!([{"operation":"summary", "file":"poison.wav", "effect":"crash"}]));
    let app = fixture.app(WorkerPoolConfig {
        max_workers: 1,
        ..WorkerPoolConfig::default()
    });
    let paths = ["good1.wav", "poison.wav", "good2.wav"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| fixture.wav(name, 5000 + index as u32))
        .collect::<Vec<_>>();
    let report = import(&app, &paths).await;
    assert_eq!((report.total_files, report.failed), (3, 1), "{report:?}");
    assert_eq!(report.failures[0].code, FileFailureCode::Corrupt);
    assert!(report.failures[0].path.ends_with("poison.wav"));
    assert!(row(&app, "poison.wav").scan_error);
    let poison = fixture.pids("summary", "poison.wav");
    assert_eq!(poison.len(), 1);
    for file in ["good1.wav", "good2.wav"] {
        assert!(!row(&app, file).scan_error);
        assert_eq!(fixture.pids("summary", file).len(), 1);
        app.load_track_lyrics(row(&app, file).id)
            .await
            .expect("read after poison");
        let pids = fixture.pids("tags", file);
        assert_eq!(pids.len(), 1);
        assert_ne!(pids[0], poison[0]);
    }
}

#[test]
fn taglib_hang_and_oversized_frame_are_reaped_and_pool_recovers() {
    let fixture = Fixture::new(json!([
        {"operation":"metadata", "file":"hang.wav", "effect":"hang"},
        {"operation":"metadata", "file":"large.wav", "effect":"oversized_frame"}
    ]));
    let workers = WorkerSupervisor::open(
        WorkerMode::Subprocess,
        Some(fixture.executable.clone()),
        WorkerPoolConfig {
            max_workers: 1,
            read_timeout: Duration::from_millis(300),
            ..WorkerPoolConfig::default()
        },
    )
    .expect("open supervisor");
    let taglib = workers.taglib_executor().expect("subprocess executor");
    let startup = TaglibCallOptions {
        timeout: Some(Duration::from_secs(5)),
        ..TaglibCallOptions::default()
    };
    let initial = fixture.wav("initial.wav", 5000);
    taglib
        .read_tags_and_properties(&initial, startup)
        .expect("warm the pool");
    let mut active_pid = fixture.pids("tags", "initial.wav")[0];
    for (file, recovery, kind, rpc, message) in [
        (
            "hang.wav",
            "after-hang.wav",
            TaglibErrorKind::Timeout,
            RpcErrorCode::Timeout,
            "deadline elapsed",
        ),
        (
            "large.wav",
            "after-frame.wav",
            TaglibErrorKind::Crashed,
            RpcErrorCode::WriteFailed,
            "Invalid worker frame length",
        ),
    ] {
        let path = fixture.wav(file, 5000);
        let started = Instant::now();
        let error = taglib.read_metadata(&path).expect_err("fault must fail");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(error.kind(), kind);
        assert!(error.message.contains(message), "{error}");
        assert_eq!(map_domain_error_to_rpc(error).code, rpc);
        assert_eq!(workers.worker_counts(), NO_WORKERS);
        assert_eq!(fixture.pids("metadata", file), [active_pid]);
        taglib
            .read_tags_and_properties(&fixture.wav(recovery, 5000), startup)
            .expect("fresh worker handles next request");
        let replacement = fixture.pids("tags", recovery);
        assert_eq!(replacement.len(), 1);
        assert_ne!(replacement[0], active_pid);
        active_pid = replacement[0];
        assert_eq!(workers.worker_counts().taglib, 1);
    }
}

#[tokio::test]
async fn transcode_tag_write_crash_removes_staged_output() {
    if rv_media::resolve_ffmpeg_binary().is_err() {
        return;
    }
    let fixture = Fixture::new(json!([{"operation":"write", "file":"*", "effect":"crash"}]));
    let app = fixture.app(WorkerPoolConfig::default());
    let path = fixture.wav("source.wav", 18_000);
    seed(&path, false, true);
    assert_eq!(import(&app, &[path]).await.added, 1);
    let dest = fixture.dir.path().join("transcoded");
    fs::create_dir(&dest).expect("create transcode destination");
    let params = TranscodeStartParams {
        worklist_id: worklist(&app),
        track_ids: vec![row(&app, "source.wav").id],
        preset_id: TranscodePresetId::Flac,
        dest_dir: Some(dest.to_string_lossy().into_owned()),
        mastering: None,
    };
    let result = app
        .transcode_start(&params)
        .await
        .expect("transcode report");
    assert_eq!((result.completed, result.failed), (0, 1));
    assert_eq!(result.outcomes[0].status, TranscodeOutcomeStatus::Failed);
    assert!(result.outcomes[0].output_path.is_none());
    assert!(
        fs::read_dir(&dest)
            .expect("read destination")
            .next()
            .is_none()
    );

    let (result, cancelled) = app
        .transcode_start_with_progress(&TranscodeTracksRequest::from(&params), |_, _| {})
        .await
        .expect("desktop transcode report");
    assert!(!cancelled);
    assert_eq!((result.completed, result.failed), (0, 1));
    assert!(
        result.outcomes[0]
            .error_message
            .as_deref()
            .is_some_and(|message| message.contains("TagLib worker failed"))
    );
    assert_eq!(fixture.pids("write", "*").len(), 2);
    assert!(
        fs::read_dir(&dest)
            .expect("read destination")
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn undo_write_crash_removes_temp_and_preserves_original_bytes() {
    let fixture =
        Fixture::new(json!([{"operation":"write", "file":".rv-edit-*", "effect":"crash"}]));
    let app = fixture.app(WorkerPoolConfig::default());
    let path = fixture.wav("undo.wav", 6000);
    seed(&path, false, true);
    assert_eq!(import(&app, std::slice::from_ref(&path)).await.added, 1);
    let receipt = edit_title(&app, row(&app, "undo.wav").id, "Edited")
        .await
        .expect("edit before undo");
    let before_undo = fs::read(&path).expect("read edited file");
    let error = app
        .undo_batch(&UndoBatchParams {
            batch_id: receipt.batch_id,
        })
        .await
        .expect_err("crashed worker should fail undo");
    assert_eq!(error.code, RpcErrorCode::WriteFailed);
    assert_eq!(
        fs::read(&path).expect("read after failed undo"),
        before_undo
    );
    assert_eq!(fixture.pids("write", ".rv-edit-*").len(), 1);
    assert!(
        !fs::read_dir(fixture.dir.path())
            .expect("read source directory")
            .any(|entry| {
                entry
                    .expect("read entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".rv-edit-")
            })
    );
}

#[tokio::test]
async fn dispose_interrupts_playback_read_and_grants_active_write_grace() {
    let fixture = Fixture::new(json!([
        {"operation":"tags", "file":"hang.wav", "effect":"hang"},
        {"operation":"write", "file":"write.wav", "effect":{"delay_ms":250}}
    ]));
    let app = fixture.app(WorkerPoolConfig {
        max_workers: 2,
        write_shutdown_grace: Duration::from_secs(3),
        ..WorkerPoolConfig::default()
    });
    let hung_file = fixture.wav("hang.wav", 88_200);
    let written_file = fixture.wav("write.wav", 88_202);
    seed(&written_file, false, false);
    assert_eq!(
        import(&app, &[hung_file, written_file.clone()]).await.added,
        2
    );
    let play = {
        enable_replay_gain(&app);
        let app = app.clone();
        let source = AudioTrackSource::from_track_row(&row(&app, "hang.wav"));
        tokio::task::spawn_blocking(move || app.transport().load_and_play(source))
    };
    let reader_pid = fixture.wait_for_request("tags", "hang.wav").await;
    let write_id = row(&app, "write.wav").id;
    let write = {
        let app = app.clone();
        tokio::spawn(async move { edit_title(&app, write_id, "Finished during dispose").await })
    };
    assert_ne!(
        fixture.wait_for_request("write", "write.wav").await,
        reader_pid
    );
    assert_eq!(app.worker_counts().taglib, 2);
    let started = Instant::now();
    app.dispose().await;
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "dispose waited for the ReplayGain deadline"
    );
    assert_eq!(app.worker_counts(), NO_WORKERS);
    assert!(play.await.expect("playback command returned"));
    assert_eq!(app.transport().state().status, PlayerStatus::Idle);
    let receipt = write
        .await
        .expect("edit task returned")
        .expect("edit committed during shutdown");
    assert_eq!(receipt.updated_track_ids, [write_id]);
    assert_eq!(
        row(&app, "write.wav").title.as_deref(),
        Some("Finished during dispose")
    );
    assert_eq!(
        read_audio_metadata(&written_file)
            .expect("inspect disk after shutdown")
            .properties["TITLE"],
        ["Finished during dispose"]
    );
}

#[tokio::test]
async fn spectrogram_child_matches_in_process_decode_and_fft() {
    let fixture = Fixture::new(json!([]));
    let app = fixture.app(WorkerPoolConfig::default());
    let path = fixture.wav("fft.wav", 88_200);
    assert_eq!(import(&app, std::slice::from_ref(&path)).await.added, 1);
    let row = row(&app, "fft.wav");
    let mut progress = Vec::new();
    let actual = app
        .analyze_spectrogram_blocking(
            row.id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |fraction| progress.push(fraction),
        )
        .expect("worker spectrogram");
    assert_eq!(fixture.pids("spectrogram", "fft.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);
    assert_eq!(progress.first(), Some(&0.0));
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.len() > 2);
    assert!(
        progress
            .iter()
            .all(|fraction| (0.0..=1.0).contains(fraction))
    );
    assert!(progress.windows(2).all(|pair| pair[0] <= pair[1]));
    let reference = compute_spectrogram(
        &SpectrogramRequest {
            file_path: path,
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: Some(44_100),
            source_channels: Some(2),
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: Some(row.duration_ms as f64),
            fft_size: 512,
            window: WindowKind::Hann,
            max_columns: 1536,
            subtrack: None,
        },
        &DecodeCancelToken::new(),
        |_| {},
    )
    .expect("reference spectrogram");
    assert_eq!(actual.as_ref().clone().into_parts(), reference.into_parts());
}

#[tokio::test]
async fn spectrogram_heartbeats_extend_watchdog_for_unknown_duration_only() {
    let fixture = Fixture::new(json!([
        {"operation":"spectrogram", "file":"unknown.wav", "effect":"slow_chunks"},
        {"operation":"spectrogram", "file":"silent.wav", "effect":"hang"}
    ]));
    let watchdog = Duration::from_millis(400);
    let app = fixture.app(WorkerPoolConfig {
        spectrogram_no_progress_timeout: watchdog,
        ..WorkerPoolConfig::default()
    });
    let short = fixture.wav("unknown.wav", 16);
    let silent = fixture.wav("silent.wav", 5000);
    assert_eq!(import(&app, &[short, silent]).await.added, 2);
    let track = row(&app, "unknown.wav");
    assert_eq!(track.duration_ms, 0);
    let mut progress = Vec::new();
    let started = Instant::now();
    let data = app
        .analyze_spectrogram_blocking(
            track.id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |fraction| progress.push(fraction),
        )
        .expect("heartbeats keep unknown-duration analysis alive");
    assert!(started.elapsed() > watchdog);
    assert_eq!(progress, [0.0, 1.0]);
    assert_eq!(data.stats().total_frames, 16);
    assert_eq!(app.worker_counts().spectrogram, 0);

    let started = Instant::now();
    let error = app
        .analyze_spectrogram_blocking(
            row(&app, "silent.wav").id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |_| {},
        )
        .expect_err("silent worker trips watchdog");
    assert_eq!(error.code, RpcErrorCode::Timeout);
    assert!((watchdog..Duration::from_secs(2)).contains(&started.elapsed()));
    assert_eq!(fixture.pids("spectrogram", "silent.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);
}

#[tokio::test]
async fn spectrogram_cancellation_and_crash_reap_workers() {
    let fixture = Fixture::new(json!([
        {"operation":"spectrogram", "file":"cancel.wav", "effect":"hang"},
        {"operation":"spectrogram", "file":"crash.wav", "effect":"crash"}
    ]));
    let app = fixture.app(WorkerPoolConfig::default());
    let paths = [
        fixture.wav("cancel.wav", 33_000),
        fixture.wav("crash.wav", 44_000),
        fixture.wav("healthy.wav", 55_000),
    ];
    assert_eq!(import(&app, &paths).await.added, 3);
    let cancel = DecodeCancelToken::new();
    let track_id = row(&app, "cancel.wav").id;
    let analysis = {
        let app = app.clone();
        let cancel = cancel.clone();
        tokio::spawn(async move {
            app.analyze_spectrogram(track_id, 512, WindowKind::Hann, cancel, |_| {})
                .await
        })
    };
    fixture.wait_for_request("spectrogram", "cancel.wav").await;
    assert_eq!(app.worker_counts().spectrogram, 1);
    cancel.cancel();
    let error = tokio::time::timeout(Duration::from_secs(1), analysis)
        .await
        .expect("cancellation is prompt")
        .expect("analysis task returned")
        .expect_err("cancelled");
    assert_eq!(error.code, RpcErrorCode::Cancelled);
    assert_eq!(app.worker_counts().spectrogram, 0);

    let error = app
        .analyze_spectrogram(
            row(&app, "crash.wav").id,
            512,
            WindowKind::Hann,
            DecodeCancelToken::new(),
            |_| {},
        )
        .await
        .expect_err("spectrogram worker crashed");
    assert_eq!(error.code, RpcErrorCode::Internal);
    assert_eq!(fixture.pids("spectrogram", "crash.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);
    app.analyze_spectrogram(
        row(&app, "healthy.wav").id,
        512,
        WindowKind::Hann,
        DecodeCancelToken::new(),
        |_| {},
    )
    .await
    .expect("successful analysis after crash");
    assert_eq!(app.worker_counts().spectrogram, 0);
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn orphan_workers_exit_when_parent_pipe_closes_idle_or_busy() {
    let fixture =
        Fixture::new(json!([{"operation":"metadata", "file":"orphan.wav", "effect":"hang"}]));
    for busy in [false, true] {
        let mut cmd = Command::new(WORKER_BIN);
        if busy {
            cmd.args(&fixture.executable.prefix_args);
        }
        let mut child = ChildGuard(
            cmd.args(["--worker", "taglib"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn orphan probe"),
        );
        let mut stdin = child.0.stdin.take().expect("worker stdin");
        let mut stdout = child.0.stdout.take().expect("worker stdout");
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut lengths = [0; 8];
            stdout.read_exact(&mut lengths).expect("read Ready lengths");
            let length = u32::from_le_bytes(lengths[4..].try_into().expect("header length"));
            assert!(length <= 1024);
            let mut header = vec![0; length as usize];
            stdout.read_exact(&mut header).expect("read Ready header");
            let ready: Value = serde_json::from_slice(&header).expect("decode Ready header");
            tx.send(ready).expect("send Ready header");
        });
        let ready = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker ready");
        assert_eq!(ready["Ready"]["pid"], child.0.id());
        if busy {
            let request =
                serde_json::to_vec(&json!({"ReadMetadata":{"path":{"Utf8":"orphan.wav"}}}))
                    .expect("encode request");
            let len = u32::try_from(request.len()).expect("small request");
            stdin
                .write_all(&(4 + len).to_le_bytes())
                .expect("send frame length");
            stdin
                .write_all(&len.to_le_bytes())
                .expect("send header length");
            stdin.write_all(&request).expect("send request");
            assert_eq!(
                fixture.wait_for_request("metadata", "orphan.wav").await,
                child.0.id()
            );
        }
        drop(stdin);
        let status = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Some(status) = child.0.try_wait().expect("wait for orphan") {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("worker must self-exit on EOF");
        assert_eq!(status.code(), Some(i32::from(busy)));
    }
}

#[tokio::test]
async fn spectrogram_streaming_emits_progressive_snapshots_and_caches_only_completed() {
    let fixture = Fixture::new(json!([]));
    let app = fixture.app(WorkerPoolConfig::default());
    let path = fixture.wav("stream.wav", 441_000);
    assert_eq!(import(&app, std::slice::from_ref(&path)).await.added, 1);
    let track = row(&app, "stream.wav");

    let mut progress = Vec::new();
    let mut snapshots = Vec::new();
    let final_data = app
        .analyze_spectrogram_streaming_blocking(
            track.id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |fraction| progress.push(fraction),
            |snapshot| snapshots.push(snapshot),
        )
        .expect("streaming worker spectrogram");

    assert_eq!(fixture.pids("spectrogram", "stream.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);
    assert!(
        !snapshots.is_empty(),
        "expected at least one partial snapshot"
    );
    for partial in &snapshots {
        assert!(partial.columns() > 0);
        assert!(partial.columns() <= final_data.columns());
        assert_eq!(partial.freq_bins(), final_data.freq_bins());
        assert!(partial.stats().measured_cutoff_hz.is_none());
    }
    assert_eq!(progress.first(), Some(&0.0));
    assert_eq!(progress.last(), Some(&1.0));
    assert!(progress.windows(2).all(|pair| pair[0] <= pair[1]));

    let reference = compute_spectrogram(
        &SpectrogramRequest {
            file_path: path,
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: Some(44_100),
            source_channels: Some(2),
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: Some(track.duration_ms as f64),
            fft_size: 512,
            window: WindowKind::Hann,
            max_columns: 1536,
            subtrack: None,
        },
        &DecodeCancelToken::new(),
        |_| {},
    )
    .expect("reference spectrogram");
    assert_eq!(
        final_data.as_ref().clone().into_parts(),
        reference.into_parts()
    );

    let mut cached_progress = Vec::new();
    let mut cached_snapshots = Vec::new();
    let cached = app
        .analyze_spectrogram_streaming_blocking(
            track.id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |fraction| cached_progress.push(fraction),
            |snapshot| cached_snapshots.push(snapshot),
        )
        .expect("cached spectrogram hit");
    assert!(std::sync::Arc::ptr_eq(&cached, &final_data));
    assert!(cached_snapshots.is_empty());
    assert_eq!(cached_progress, [1.0]);
    assert_eq!(fixture.pids("spectrogram", "stream.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);
}

#[tokio::test]
async fn spectrogram_prewarm_reuses_standby_pid_and_reaps_when_idle() {
    let fixture = Fixture::new(json!([]));
    let app = fixture.app(WorkerPoolConfig {
        idle_timeout: Duration::from_millis(200),
        ..WorkerPoolConfig::default()
    });
    assert_eq!(app.worker_counts(), NO_WORKERS);

    let path = fixture.wav("warm.wav", 88_200);
    assert_eq!(import(&app, &[path]).await.added, 1);
    let track = row(&app, "warm.wav");
    assert_eq!(app.worker_counts().spectrogram, 0);

    app.prewarm_spectrogram_worker();
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.worker_counts().spectrogram != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("standby spectrogram worker should become ready");
    let spawned = fixture.pids("spawn", "spectrogram");
    assert_eq!(spawned.len(), 1);

    app.analyze_spectrogram_blocking(
        track.id,
        512,
        WindowKind::Hann,
        &DecodeCancelToken::new(),
        |_| {},
    )
    .expect("warm worker spectrogram");
    assert_eq!(fixture.pids("spectrogram", "warm.wav"), spawned);
    assert_eq!(fixture.pids("spawn", "spectrogram").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);

    app.prewarm_spectrogram_worker();
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.worker_counts().spectrogram != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second standby spectrogram worker should become ready");
    assert_eq!(fixture.pids("spawn", "spectrogram").len(), 2);

    tokio::time::timeout(Duration::from_secs(2), async {
        while app.worker_counts().spectrogram != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("unused standby spectrogram worker should be reaped after idle_timeout");

    app.prewarm_spectrogram_worker();
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.worker_counts().spectrogram != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("third standby spectrogram worker should become ready");
    app.dispose().await;
    assert_eq!(app.worker_counts(), NO_WORKERS);
}

#[tokio::test]
async fn streaming_cancellation_discards_partial_cache_and_reaps_worker() {
    let fixture = Fixture::new(json!([]));
    let app = fixture.app(WorkerPoolConfig::default());
    let path = fixture.wav("cancel-stream.wav", 441_000);
    assert_eq!(import(&app, &[path]).await.added, 1);
    let track = row(&app, "cancel-stream.wav");

    let cancel = DecodeCancelToken::new();
    let mut partial_count = 0usize;
    let error = app
        .analyze_spectrogram_streaming_blocking(
            track.id,
            512,
            WindowKind::Hann,
            &cancel,
            |_| {},
            |_| {
                partial_count += 1;
                cancel.cancel();
            },
        )
        .expect_err("mid-stream cancellation must fail");
    assert_eq!(error.code, RpcErrorCode::Cancelled);
    assert!(partial_count >= 1);
    assert_eq!(fixture.pids("spectrogram", "cancel-stream.wav").len(), 1);
    assert_eq!(app.worker_counts().spectrogram, 0);

    let mut second_snapshots = Vec::new();
    let completed = app
        .analyze_spectrogram_streaming_blocking(
            track.id,
            512,
            WindowKind::Hann,
            &DecodeCancelToken::new(),
            |_| {},
            |snapshot| second_snapshots.push(snapshot),
        )
        .expect("uncancelled rerun must execute in a fresh worker");
    assert_eq!(fixture.pids("spectrogram", "cancel-stream.wav").len(), 2);
    assert!(!second_snapshots.is_empty());
    assert!(completed.columns() > 0);
    assert_eq!(app.worker_counts().spectrogram, 0);
}
