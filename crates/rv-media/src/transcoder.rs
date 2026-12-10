//! FFmpeg transcode presets, single-file transcode, and worklist batch transcode.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rv_core::{
    TrackDetail, TranscodeOutcome, TranscodeOutcomeStatus, TranscodePreset, TranscodePresetId,
    TranscodeStartParams, TranscodeTracksResult,
};
use rv_db::{DatabaseError, LibraryDatabase};
use rv_taglib::{
    TaglibCallOptions, TaglibErrorKind, TaglibExecutor, TaglibPicture, TaglibPictureInput,
};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::binaries::resolve_ffmpeg_binary;
use crate::probe::probe_audio_file;
use crate::scope::{ScopeError, load_tracks_in_worklist};
use crate::support::{
    absolute_path, check_readable_file, file_stem_name, path_to_string, positive_i32,
    rename_to_new_file, require_regular_file, sync_parent_dirs, sync_regular_file,
};

use crate::taglib_exec::default_taglib_executor;

/// Pre-input coarse seek margin (in milliseconds) for long CUE album images so FFmpeg
/// skips preceding minutes in O(1) while still decoding 2s of pre-roll for sample-accurate
/// post-`-i` `-ss` / `-to` trimming.
const HYBRID_SEEK_PREROLL_MS: i64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeErrorCode {
    InvalidInput,
    Io,
    TranscodeFailed,
    Cancelled,
}

impl TranscodeErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid-input",
            Self::Io => "io",
            Self::TranscodeFailed => "transcode-failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TranscodeError {
    pub code: TranscodeErrorCode,
    pub message: String,
}

impl TranscodeError {
    pub fn new(code: TranscodeErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(TranscodeErrorCode::InvalidInput, message)
    }

    pub fn io(message: impl Into<String>) -> Self {
        Self::new(TranscodeErrorCode::Io, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(TranscodeErrorCode::TranscodeFailed, message)
    }

    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(TranscodeErrorCode::Cancelled, message)
    }

    pub fn to_rpc_code(&self) -> rv_core::RpcErrorCode {
        match self.code {
            TranscodeErrorCode::InvalidInput => rv_core::RpcErrorCode::InvalidArgument,
            TranscodeErrorCode::Io | TranscodeErrorCode::TranscodeFailed => {
                rv_core::RpcErrorCode::IoError
            }
            TranscodeErrorCode::Cancelled => rv_core::RpcErrorCode::Cancelled,
        }
    }

    pub fn to_rpc_payload(&self) -> rv_core::RpcErrorPayload {
        rv_core::RpcErrorPayload::new(self.to_rpc_code(), self.message.clone(), None)
    }
}

impl From<DatabaseError> for TranscodeError {
    fn from(error: DatabaseError) -> Self {
        TranscodeError::io(error.message)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeRange {
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct TranscodeFileRequest {
    pub source_path: PathBuf,
    pub dest_dir: Option<PathBuf>,
    pub preset_id: TranscodePresetId,
    pub stem: Option<String>,
    pub id3v2_version: Option<i32>,
    pub time_range: Option<TimeRange>,
    pub tag_overrides: Option<BTreeMap<String, Vec<String>>>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub ffmpeg_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeFileOutput {
    pub output_path: PathBuf,
    pub preset_id: TranscodePresetId,
    pub tags_carried: bool,
    pub cover_carried: bool,
}

#[derive(Debug, Clone)]
pub struct TranscodeTracksRequest {
    pub taglib: Option<Arc<dyn TaglibExecutor>>,
    pub worklist_id: i64,
    pub track_ids: Vec<i64>,
    pub dest_dir: Option<PathBuf>,
    pub preset_id: TranscodePresetId,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl From<&TranscodeStartParams> for TranscodeTracksRequest {
    fn from(params: &TranscodeStartParams) -> Self {
        Self {
            taglib: None,
            worklist_id: params.worklist_id,
            track_ids: params.track_ids.clone(),
            dest_dir: params.dest_dir.as_ref().map(PathBuf::from),
            preset_id: params.preset_id,
            cancel: None,
        }
    }
}

pub fn list_transcode_presets() -> &'static [TranscodePreset] {
    presets()
}

pub fn get_transcode_preset(id: TranscodePresetId) -> TranscodePreset {
    presets()
        .iter()
        .find(|preset| preset.id == id)
        .cloned()
        .unwrap_or_else(|| presets()[0].clone())
}

pub fn preset_codec_args(
    id: TranscodePresetId,
    source_bit_depth: Option<i64>,
) -> Vec<&'static str> {
    match id {
        TranscodePresetId::Mp3Cbr320 => vec![
            "-c:a",
            "libmp3lame",
            "-b:a",
            "320k",
            "-compression_level",
            "2",
            "-write_xing",
            "1",
        ],
        TranscodePresetId::Mp3Vbr0 => vec![
            "-c:a",
            "libmp3lame",
            "-q:a",
            "0",
            "-compression_level",
            "2",
            "-write_xing",
            "1",
        ],
        TranscodePresetId::Aac256 => vec!["-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"],
        TranscodePresetId::Alac => vec!["-c:a", "alac", "-movflags", "+faststart"],
        TranscodePresetId::Flac => vec!["-c:a", "flac", "-compression_level", "8", "-threads", "0"],
        TranscodePresetId::Opus160 => vec![
            "-c:a",
            "libopus",
            "-b:a",
            "160k",
            "-vbr",
            "on",
            "-compression_level",
            "10",
            "-application",
            "audio",
        ],
        TranscodePresetId::Wav => {
            if source_bit_depth.is_some_and(|depth| depth >= 24) {
                vec!["-c:a", "pcm_s24le"]
            } else {
                vec!["-c:a", "pcm_s16le"]
            }
        }
    }
}

struct SourceTagSnapshot {
    bits_per_sample: Option<i64>,
    properties: BTreeMap<String, Vec<String>>,
    pictures: Vec<TaglibPicture>,
}

async fn read_source_snapshot(
    source_abs: &Path,
    carries_cover: bool,
    taglib: Arc<dyn TaglibExecutor>,
) -> Option<SourceTagSnapshot> {
    let path = source_abs.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if carries_cover {
            let meta = taglib.read_metadata(&path).ok()?;
            Some(SourceTagSnapshot {
                bits_per_sample: positive_i32(meta.bits_per_sample),
                properties: meta.properties,
                pictures: meta.pictures,
            })
        } else {
            let summary = taglib
                .read_tags_and_properties(&path, TaglibCallOptions::default())
                .ok()?;
            Some(SourceTagSnapshot {
                bits_per_sample: positive_i32(summary.bits_per_sample),
                properties: summary.properties,
                pictures: Vec::new(),
            })
        }
    })
    .await
    .ok()
    .flatten()
}

pub(crate) fn append_time_range_args(
    pre_input_args: &mut Vec<String>,
    post_input_args: &mut Vec<String>,
    time_range: Option<&TimeRange>,
) {
    let Some(range) = time_range else {
        return;
    };
    if range.start_ms > HYBRID_SEEK_PREROLL_MS {
        let pre_seek_ms = range.start_ms - HYBRID_SEEK_PREROLL_MS;
        pre_input_args.push("-ss".to_owned());
        pre_input_args.push(format!("{:.6}", pre_seek_ms as f64 / 1000.0));
        post_input_args.push("-ss".to_owned());
        post_input_args.push(format!("{:.6}", HYBRID_SEEK_PREROLL_MS as f64 / 1000.0));
        if let Some(end_ms) = range.end_ms {
            let trimmed_end_ms = HYBRID_SEEK_PREROLL_MS + (end_ms - range.start_ms);
            post_input_args.push("-to".to_owned());
            post_input_args.push(format!("{:.6}", trimmed_end_ms as f64 / 1000.0));
        }
    } else {
        if range.start_ms > 0 {
            post_input_args.push("-ss".to_owned());
            post_input_args.push(format!("{:.6}", range.start_ms as f64 / 1000.0));
        }
        if let Some(end_ms) = range.end_ms {
            post_input_args.push("-to".to_owned());
            post_input_args.push(format!("{:.6}", end_ms as f64 / 1000.0));
        }
    }
}

pub async fn transcode_file(
    request: &TranscodeFileRequest,
) -> Result<TranscodeFileOutput, TranscodeError> {
    transcode_file_with_taglib(request, default_taglib_executor()).await
}

async fn transcode_file_with_taglib(
    request: &TranscodeFileRequest,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<TranscodeFileOutput, TranscodeError> {
    let source_text = path_to_string(&request.source_path);
    if source_text
        .trim_matches(rv_core::is_ecmascript_whitespace)
        .is_empty()
    {
        return Err(TranscodeError::invalid_input(
            "sourcePath must not be empty",
        ));
    }
    let source_abs = absolute_path(&request.source_path);
    if let Err(error) = check_readable_file(&source_abs).await {
        return Err(TranscodeError::io(format!(
            "Cannot access source audio file ({}): {error}",
            path_to_string(&source_abs),
        )));
    }
    if let Some(range) = &request.time_range {
        if range.start_ms < 0 {
            return Err(TranscodeError::invalid_input(format!(
                "startMs must be >= 0, got {}",
                range.start_ms
            )));
        }
        if range.end_ms.is_some_and(|end| end <= range.start_ms) {
            return Err(TranscodeError::invalid_input(
                "timeRange endMs must be > startMs",
            ));
        }
    }
    if request
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(TranscodeError::cancelled("Transcode aborted before launch"));
    }

    let preset = get_transcode_preset(request.preset_id);
    let dest_dir = match &request.dest_dir {
        Some(dir) => absolute_path(dir),
        None => source_abs
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("transcoded"),
    };
    std::fs::create_dir_all(&dest_dir).map_err(|error| TranscodeError::io(error.to_string()))?;
    let chosen_stem = request
        .stem
        .clone()
        .unwrap_or_else(|| file_stem_name(&source_abs))
        .trim_matches(rv_core::is_ecmascript_whitespace)
        .to_owned();
    if chosen_stem.is_empty() || chosen_stem.contains('/') || chosen_stem.contains('\\') {
        return Err(TranscodeError::invalid_input(format!(
            "Invalid output stem: {chosen_stem}"
        )));
    }

    // Read source tags & audio properties once via TagLib; avoid spawning ffprobe
    // for WAV bit depth unless TagLib cannot supply bits_per_sample.
    let source_snapshot =
        read_source_snapshot(&source_abs, preset.carries_cover, Arc::clone(&taglib)).await;
    let mut source_bit_depth = source_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.bits_per_sample);
    if preset.id == TranscodePresetId::Wav && source_bit_depth.is_none() {
        source_bit_depth = probe_audio_file(&source_abs, None)
            .await
            .ok()
            .and_then(|info| info.bit_depth);
    }

    let mut suffixes = 0..10_000;
    let mut output = reserve_transcode_output(
        &dest_dir,
        &chosen_stem,
        &preset.extension,
        &source_abs,
        &mut suffixes,
    )?;
    let staged = TemporaryOutput(dest_dir.join(format!(
        ".{chosen_stem}.rv-tmp-{}.{}",
        Uuid::new_v4(),
        preset.extension
    )));
    let ffmpeg = match &request.ffmpeg_path {
        Some(path) => path.clone(),
        None => resolve_ffmpeg_binary().map_err(|error| TranscodeError::io(error.to_string()))?,
    };

    let mut args = vec![
        "-hide_banner".to_owned(),
        "-nostdin".to_owned(),
        "-v".to_owned(),
        "error".to_owned(),
        "-y".to_owned(),
    ];
    let mut post_input_args = Vec::new();
    append_time_range_args(&mut args, &mut post_input_args, request.time_range.as_ref());
    args.push("-i".to_owned());
    args.push(format!("file:{}", path_to_string(&source_abs)));
    args.extend(post_input_args);
    args.extend(
        ["-vn", "-sn", "-dn", "-map", "0:a:0"]
            .into_iter()
            .map(str::to_owned),
    );
    if source_snapshot.is_some() {
        args.extend(["-map_metadata", "-1"].into_iter().map(str::to_owned));
    }
    args.extend(
        preset_codec_args(preset.id, source_bit_depth)
            .into_iter()
            .map(str::to_owned),
    );
    args.push(path_to_string(&staged.0));

    // ffmpeg holds the staging file open until it exits, so `run_ffmpeg` owns it for the
    // child's lifetime and hands it back only after the child has been reaped.
    let staged = run_ffmpeg(&ffmpeg, &args, request.cancel.as_ref(), staged).await?;
    let tmp_path = &staged.0;

    let staged_meta = std::fs::symlink_metadata(tmp_path)
        .and_then(require_regular_file)
        .map_err(|error| {
            TranscodeError::failed(format!("ffmpeg did not produce output file: {error}"))
        })?;
    if staged_meta.len() == 0 {
        return Err(TranscodeError::failed(
            "ffmpeg produced an empty output file",
        ));
    }

    let (tags_carried, cover_carried) = match source_snapshot {
        Some(snapshot) => {
            write_tags_and_cover(snapshot, tmp_path, request, &preset, taglib).await?
        }
        None => (false, false),
    };
    if request
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    }

    // fsync, publish and directory flush block on the disk (F_FULLFSYNC on macOS), so keep
    // them off the async worker.
    let extension = preset.extension.clone();
    let output_path = tokio::task::spawn_blocking(move || {
        // Durable atomic publish: fsync the staged file, link it in under a free name, then
        // flush the directory so the new entry survives a crash.
        sync_regular_file(&staged.0).map_err(|error| TranscodeError::io(error.to_string()))?;
        loop {
            match rename_to_new_file(&staged.0, &output.path) {
                Ok(()) => break,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    output = reserve_transcode_output(
                        &dest_dir,
                        &chosen_stem,
                        &extension,
                        &source_abs,
                        &mut suffixes,
                    )?;
                }
                Err(error) => return Err(TranscodeError::io(error.to_string())),
            }
        }
        sync_parent_dirs([output.path.as_path()]);
        Ok(output.path)
    })
    .await
    .map_err(|error| TranscodeError::io(format!("Transcode publish failed: {error}")))??;
    Ok(TranscodeFileOutput {
        output_path,
        preset_id: preset.id,
        tags_carried,
        cover_carried,
    })
}

/// A hidden staging or reservation file, unlinked on drop unless it was renamed away first.
struct TemporaryOutput(PathBuf);

impl Drop for TemporaryOutput {
    fn drop(&mut self) {
        // Nothing of ours still has the file open: ffmpeg's staging file is only released
        // after the child is reaped (see `ReapGuard`), and reservation claims are closed as
        // soon as they are created. One unlink is enough.
        remove_released_file(&self.0);
    }
}

/// Unlinks a file this process has finished writing; an already-missing file is fine.
fn remove_released_file(path: &Path) {
    #[cfg(windows)]
    {
        // Antivirus and search-indexer filters open newly written files to scan them, and some
        // do so without FILE_SHARE_DELETE, so for a few milliseconds after our handles (and
        // ffmpeg's) are closed Windows can still refuse the delete. Retry only those two
        // errors, with a ~60 ms total budget, rather than leak the hidden file.
        const ERROR_ACCESS_DENIED: i32 = 5;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        for delay_ms in [1, 2, 4, 8, 16, 32] {
            match std::fs::remove_file(path) {
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    tracing::warn!(path = %path.display(), %error, "could not remove transcode temporary file");
                    return;
                }
                _ => return,
            }
        }
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            tracing::warn!(path = %path.display(), %error, "could not remove transcode temporary file");
        }
        _ => {}
    }
}

pub async fn transcode_tracks(
    handle: &LibraryDatabase,
    request: &TranscodeTracksRequest,
) -> Result<TranscodeTracksResult, TranscodeError> {
    let (report, cancelled) = transcode_tracks_with_progress(handle, request, |_, _| {}).await?;
    if cancelled {
        return Err(TranscodeError::cancelled("Batch transcode aborted"));
    }
    Ok(report)
}

/// Incremental batch transcode progress update emitted on worker start and item completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeBatchUpdate {
    pub processed: usize,
    pub completed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub active_path: Option<String>,
    pub finished_item: bool,
}

/// Runs up to four workers, reports live progress, and retains published outcomes on cancellation.
/// Output reservations prevent collisions even when multiple jobs share a destination.
pub async fn transcode_tracks_with_progress(
    handle: &LibraryDatabase,
    request: &TranscodeTracksRequest,
    mut progress: impl FnMut(usize, Option<String>),
) -> Result<(TranscodeTracksResult, bool), TranscodeError> {
    if request.track_ids.is_empty() {
        return Err(TranscodeError::invalid_input("trackIds must not be empty"));
    }
    let _preset = get_transcode_preset(request.preset_id);
    let rows = {
        let handle = handle.clone();
        let (worklist_id, track_ids) = (request.worklist_id, request.track_ids.clone());
        tokio::task::spawn_blocking(move || {
            load_tracks_in_worklist(&handle, worklist_id, &track_ids).map_err(map_scope)
        })
        .await
        .map_err(|error| TranscodeError::io(format!("Transcode track load failed: {error}")))??
    };
    transcode_loaded_tracks_with_progress(rows, request, |update| {
        progress(update.processed, update.active_path.clone());
    })
    .await
}

/// Runs a preflighted track snapshot across up to four concurrent workers, emitting detailed progress.
pub async fn transcode_loaded_tracks_with_progress(
    rows: Vec<TrackDetail>,
    request: &TranscodeTracksRequest,
    mut progress: impl FnMut(&TranscodeBatchUpdate),
) -> Result<(TranscodeTracksResult, bool), TranscodeError> {
    if rows.is_empty() {
        return Err(TranscodeError::invalid_input("trackIds must not be empty"));
    }
    let _preset = get_transcode_preset(request.preset_id);
    let batch_cancel = request
        .cancel
        .clone()
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    if batch_cancel.load(Ordering::Relaxed) {
        return Ok((
            TranscodeTracksResult {
                completed: 0,
                failed: 0,
                skipped: 0,
                outcomes: Vec::new(),
            },
            true,
        ));
    }

    let worker_limit = std::thread::available_parallelism()
        .map(|count| count.get().clamp(1, 4))
        .unwrap_or(2)
        .min(rows.len());

    let mut worker_request = request.clone();
    worker_request.cancel = Some(Arc::clone(&batch_cancel));

    let mut indexed_outcomes: Vec<(usize, TranscodeOutcome)> = Vec::with_capacity(rows.len());
    let mut completed = 0_usize;
    let mut failed = 0_usize;
    let mut skipped = 0_usize;
    let mut tasks: JoinSet<Result<(usize, TranscodeOutcome), TranscodeError>> = JoinSet::new();
    let mut active_paths = BTreeMap::new();
    let mut cancelled_error: Option<TranscodeError> = None;
    let mut fatal_worker_error: Option<TranscodeError> = None;

    let emit_done = |done: (usize, TranscodeOutcome),
                     indexed_outcomes: &mut Vec<(usize, TranscodeOutcome)>,
                     completed: &mut usize,
                     failed: &mut usize,
                     skipped: &mut usize,
                     active_paths: &BTreeMap<usize, String>,
                     progress: &mut dyn FnMut(&TranscodeBatchUpdate)| {
        match done.1.status {
            TranscodeOutcomeStatus::Completed => *completed += 1,
            TranscodeOutcomeStatus::Failed => *failed += 1,
            TranscodeOutcomeStatus::Skipped => *skipped += 1,
        }
        indexed_outcomes.push(done);
        progress(&TranscodeBatchUpdate {
            processed: indexed_outcomes.len(),
            completed: *completed,
            skipped: *skipped,
            failed: *failed,
            active_path: active_paths.values().next().cloned(),
            finished_item: true,
        });
    };

    for (index, track) in rows.into_iter().enumerate() {
        if batch_cancel.load(Ordering::Relaxed) {
            batch_cancel.store(true, Ordering::Relaxed);
            if cancelled_error.is_none() {
                cancelled_error = Some(TranscodeError::cancelled("Batch transcode aborted"));
            }
            break;
        }
        if track.row.missing || !Path::new(&track.row.path).exists() {
            let skipped_outcome = outcome(
                &track,
                None,
                TranscodeOutcomeStatus::Skipped,
                Some("source file missing".to_owned()),
            );
            emit_done(
                (index, skipped_outcome),
                &mut indexed_outcomes,
                &mut completed,
                &mut failed,
                &mut skipped,
                &active_paths,
                &mut progress,
            );
            tokio::task::yield_now().await;
            continue;
        }
        while tasks.len() >= worker_limit {
            match tasks.join_next().await.expect("transcode worker") {
                Ok(Ok(done)) => {
                    active_paths.remove(&done.0);
                    emit_done(
                        done,
                        &mut indexed_outcomes,
                        &mut completed,
                        &mut failed,
                        &mut skipped,
                        &active_paths,
                        &mut progress,
                    );
                    tokio::task::yield_now().await;
                }
                Ok(Err(err)) => {
                    batch_cancel.store(true, Ordering::Relaxed);
                    if cancelled_error.is_none() {
                        cancelled_error = Some(err);
                    }
                    break;
                }
                Err(join_error) => {
                    batch_cancel.store(true, Ordering::Relaxed);
                    if fatal_worker_error.is_none() {
                        fatal_worker_error = Some(TranscodeError::io(format!(
                            "Transcode worker failed: {join_error}"
                        )));
                    }
                    break;
                }
            }
        }
        if cancelled_error.is_some()
            || fatal_worker_error.is_some()
            || batch_cancel.load(Ordering::Relaxed)
        {
            break;
        }
        active_paths.insert(index, track.row.path.clone());
        progress(&TranscodeBatchUpdate {
            processed: indexed_outcomes.len(),
            completed,
            skipped,
            failed,
            active_path: Some(track.row.path.clone()),
            finished_item: false,
        });
        let req_clone = worker_request.clone();
        tasks.spawn(async move {
            match transcode_one_track(&track, &req_clone).await {
                Ok(output) => Ok((
                    index,
                    outcome(
                        &track,
                        Some(path_to_string(&output.output_path)),
                        TranscodeOutcomeStatus::Completed,
                        None,
                    ),
                )),
                Err(error) if error.code == TranscodeErrorCode::Cancelled => Err(error),
                Err(error) => Ok((
                    index,
                    outcome(
                        &track,
                        None,
                        TranscodeOutcomeStatus::Failed,
                        Some(error.message),
                    ),
                )),
            }
        });
    }

    // Drain in-flight workers without `tasks.abort_all()` so each active worker exits through
    // `ReapGuard::reap` (kill + wait) before its staging and reservation files are unlinked.
    while let Some(res) = tasks.join_next().await {
        match res {
            Ok(Ok(done)) => {
                active_paths.remove(&done.0);
                emit_done(
                    done,
                    &mut indexed_outcomes,
                    &mut completed,
                    &mut failed,
                    &mut skipped,
                    &active_paths,
                    &mut progress,
                );
                tokio::task::yield_now().await;
            }
            Ok(Err(err)) => {
                batch_cancel.store(true, Ordering::Relaxed);
                if cancelled_error.is_none() {
                    cancelled_error = Some(err);
                }
            }
            Err(join_error) => {
                batch_cancel.store(true, Ordering::Relaxed);
                if fatal_worker_error.is_none() {
                    fatal_worker_error = Some(TranscodeError::io(format!(
                        "Transcode worker failed: {join_error}"
                    )));
                }
            }
        }
    }

    if let Some(error) = fatal_worker_error {
        return Err(error);
    }
    let cancelled = cancelled_error.is_some() || batch_cancel.load(Ordering::Relaxed);

    indexed_outcomes.sort_unstable_by_key(|(index, _)| *index);
    let outcomes = indexed_outcomes.into_iter().map(|(_, item)| item).collect();

    Ok((
        TranscodeTracksResult {
            completed: completed as i64,
            failed: failed as i64,
            skipped: skipped as i64,
            outcomes,
        },
        cancelled,
    ))
}

async fn write_tags_and_cover(
    source_meta: SourceTagSnapshot,
    tmp_path: &Path,
    request: &TranscodeFileRequest,
    preset: &TranscodePreset,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(bool, bool), TranscodeError> {
    let mut merged = source_meta.properties;
    if let Some(overrides) = &request.tag_overrides {
        for (key, values) in overrides {
            merged.insert(key.clone(), values.clone());
        }
    }
    let pictures = if preset.carries_cover {
        source_meta
            .pictures
            .into_iter()
            .map(|picture| TaglibPictureInput {
                data: picture.data,
                mime_type: Some(picture.mime_type),
                description: Some(picture.description),
                picture_type: Some(picture.picture_type),
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let cover_carried = preset.carries_cover && !pictures.is_empty();
    let tmp = tmp_path.to_path_buf();
    let version = request.id3v2_version;
    let pictures_for_write = if pictures.is_empty() {
        None
    } else {
        Some(pictures)
    };
    let written = tokio::task::spawn_blocking(move || {
        taglib.write_metadata(&tmp, Some(&merged), pictures_for_write.as_deref(), version)
    })
    .await
    .map_err(|error| TranscodeError::failed(error.to_string()))?;
    match written {
        Ok(written) => Ok((written.unsaved_fields.is_empty(), cover_carried)),
        Err(error)
            if matches!(
                error.kind(),
                TaglibErrorKind::Crashed | TaglibErrorKind::Timeout
            ) =>
        {
            Err(TranscodeError::failed(error.to_string()))
        }
        Err(_) => Ok((false, false)),
    }
}

async fn transcode_one_track(
    track: &TrackDetail,
    request: &TranscodeTracksRequest,
) -> Result<TranscodeFileOutput, TranscodeError> {
    let stem = track.row.cue_track_no.map(|number| {
        let title = track
            .row
            .title
            .clone()
            .unwrap_or_else(|| file_stem_name(Path::new(&track.row.path)));
        format!("{number:02} - {title}").replace(['\\', '/'], "_")
    });
    let time_range = track.row.cue_start_ms.map(|start| TimeRange {
        start_ms: start,
        end_ms: track.row.cue_end_ms.filter(|end| *end > start),
    });
    let tag_overrides = track.row.cue_path.as_ref().map(|_| {
        let mut tags = track.tags.clone();
        if let Some(title) = &track.row.title {
            tags.insert("TITLE".to_owned(), vec![title.clone()]);
        }
        if let Some(artist) = &track.row.artist {
            tags.insert("ARTIST".to_owned(), vec![artist.clone()]);
        }
        if let Some(album) = &track.row.album {
            tags.insert("ALBUM".to_owned(), vec![album.clone()]);
        }
        if let Some(album_artist) = &track.row.album_artist {
            tags.insert("ALBUMARTIST".to_owned(), vec![album_artist.clone()]);
        }
        if let Some(genre) = &track.row.genre {
            tags.insert("GENRE".to_owned(), vec![genre.clone()]);
        }
        if let Some(year) = track.row.year {
            tags.entry("DATE".to_owned())
                .or_insert_with(|| vec![year.to_string()]);
        }
        if let Some(track_no) = track.row.track_no {
            tags.insert("TRACKNUMBER".to_owned(), vec![track_no.to_string()]);
        }
        if let Some(track_total) = track.row.track_total {
            tags.insert("TRACKTOTAL".to_owned(), vec![track_total.to_string()]);
        }
        if let Some(comment) = &track.comment {
            tags.insert("COMMENT".to_owned(), vec![comment.clone()]);
        }
        tags
    });
    transcode_file_with_taglib(
        &TranscodeFileRequest {
            source_path: PathBuf::from(&track.row.path),
            dest_dir: request.dest_dir.clone(),
            preset_id: request.preset_id,
            stem,
            id3v2_version: None,
            time_range,
            tag_overrides,
            cancel: request.cancel.clone(),
            ffmpeg_path: None,
        },
        request
            .taglib
            .clone()
            .unwrap_or_else(default_taglib_executor),
    )
    .await
}

/// Owns a spawned ffmpeg together with `held`, a resource the child may still be using (its
/// staging output file).
///
/// `held` is released only after the child has been killed (if still running) and reaped, so
/// the OS has closed every handle ffmpeg had on it. [`ReapGuard::reap`] does that on every
/// normal exit path. If the future driving the child is dropped instead (an aborted task),
/// `Drop` signals the child and moves both into a runtime task that waits before dropping
/// `held`; tokio's `kill_on_drop` alone would signal without waiting.
struct ReapGuard<T: Send + 'static> {
    child: Option<Child>,
    held: Option<T>,
}

impl<T: Send + 'static> ReapGuard<T> {
    fn new(child: Child, held: T) -> Self {
        Self {
            child: Some(child),
            held: Some(held),
        }
    }

    fn child(&mut self) -> &mut Child {
        self.child.as_mut().expect("child is reaped only by `reap`")
    }

    /// Kills the child unless it already exited, waits for it, and then releases `held`.
    ///
    /// The wait is deliberately unbounded: SIGKILL / `TerminateProcess` cannot be ignored, and
    /// releasing `held` earlier would unlink a file the child may still have open.
    async fn reap(mut self) -> T {
        // The child stays in the guard until `wait` returns: if this future is dropped
        // mid-wait, `Drop` still hands child and `held` to a reaper task together.
        if let Some(child) = self.child.as_mut() {
            // Fails harmlessly when the child has already exited.
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        self.child = None;
        self.held.take().expect("held value is released once")
    }
}

impl<T: Send + 'static> Drop for ReapGuard<T> {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let held = self.held.take();
        let _ = child.start_kill();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = child.wait().await;
                drop(held);
            });
        }
        // Outside a runtime (or while it shuts down and drops new tasks) the child cannot be
        // awaited; it has been signalled, and dropping it hands it to tokio's orphan reaper.
    }
}

/// Runs ffmpeg to completion and returns `staged` once the child has exited and been reaped.
///
/// `staged` is whatever the child may hold open (the staging output file); see [`ReapGuard`].
async fn run_ffmpeg<T: Send + 'static>(
    ffmpeg: &Path,
    args: &[String],
    cancel: Option<&Arc<AtomicBool>>,
    staged: T,
) -> Result<T, TranscodeError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(TranscodeError::cancelled("Transcode aborted before launch"));
    }
    let child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| TranscodeError::io(format!("Failed to spawn ffmpeg: {error}")))?;
    let mut guard = ReapGuard::new(child, staged);
    let mut stderr = guard.child().stderr.take().expect("piped stderr");
    let drain = async move {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 2048];
        // Keep reading until EOF. Stopping at 8192 leaves a verbose ffmpeg blocked
        // on a full stderr pipe while we wait for it to exit.
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if buffer.len() < 8192 {
                        let room = 8192usize.saturating_sub(buffer.len());
                        buffer.extend_from_slice(&chunk[..count.min(room)]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    };
    let finished = {
        let child = guard.child();
        let finished = async { tokio::join!(child.wait(), drain) };
        tokio::pin!(finished);
        loop {
            tokio::select! {
                biased;
                outcome = &mut finished => break Some(outcome),
                _ = tokio::time::sleep(Duration::from_millis(5)), if cancel.is_some() => {
                    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                        break None;
                    }
                }
            }
        }
    };
    // Reap before anything else: on cancel this kills the child (the stderr drain was dropped
    // with `finished`, so an inherited pipe cannot stall us); otherwise it is a no-op wait.
    let staged = guard.reap().await;
    let Some((status, stderr_text)) = finished else {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    };
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    }
    let status = status
        .map_err(|error| TranscodeError::io(format!("Failed to wait for ffmpeg: {error}")))?;
    if status.success() {
        Ok(staged)
    } else {
        let detail = stderr_text.trim();
        if detail.is_empty() {
            Err(TranscodeError::failed(format!(
                "ffmpeg exited ({})",
                status.code().unwrap_or(-1)
            )))
        } else {
            Err(TranscodeError::failed(detail))
        }
    }
}

struct ReservedOutput {
    path: PathBuf,
    _claim: TemporaryOutput,
}

mod output_locks;

fn reserve_transcode_output(
    dest_dir: &Path,
    stem: &str,
    ext: &str,
    source_abs: &Path,
    suffixes: &mut std::ops::Range<usize>,
) -> Result<ReservedOutput, TranscodeError> {
    let lock = output_locks::output_lock(dest_dir);
    let _reservation = lock.lock().unwrap_or_else(|error| error.into_inner());
    for index in suffixes {
        let filename = if index == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({index}).{ext}")
        };
        let candidate = dest_dir.join(&filename);
        if candidate == source_abs {
            continue;
        }
        // Reserve a hidden sibling so scans cannot see an incomplete audio file.
        let claim = dest_dir.join(format!(".{filename}.rv-reserve"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&claim)
        {
            Ok(_) => {
                let claim = TemporaryOutput(claim);
                // A previous job may have published and released this claim.
                match std::fs::symlink_metadata(&candidate) {
                    Ok(_) => continue,
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(TranscodeError::io(error.to_string())),
                }
                return Ok(ReservedOutput {
                    path: candidate,
                    _claim: claim,
                });
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(TranscodeError::io(error.to_string())),
        }
    }
    Err(TranscodeError::io(format!(
        "Unable to find free output filename in {}",
        path_to_string(dest_dir)
    )))
}

fn outcome(
    track: &TrackDetail,
    output_path: Option<String>,
    status: TranscodeOutcomeStatus,
    error_message: Option<String>,
) -> TranscodeOutcome {
    TranscodeOutcome {
        track_id: track.row.id,
        source_path: track.row.path.clone(),
        output_path,
        status,
        error_message,
    }
}

fn map_scope(error: ScopeError) -> TranscodeError {
    match error {
        ScopeError::Empty => TranscodeError::invalid_input("trackIds must not be empty"),
        ScopeError::MissingTracks => {
            TranscodeError::io("One or more requested tracks do not exist in library")
        }
        ScopeError::NotMember {
            track_id,
            worklist_id,
        } => TranscodeError::io(format!("Track {track_id} is not in worklist {worklist_id}")),
        ScopeError::Database(error) => TranscodeError::from(error),
    }
}

fn preset(
    id: TranscodePresetId,
    container: &str,
    codec: &str,
    extension: &str,
    bitrate_kbps: Option<i64>,
    variable_bitrate: bool,
    lossless: bool,
    carries_cover: bool,
) -> TranscodePreset {
    TranscodePreset {
        id,
        container: container.to_owned(),
        codec: codec.to_owned(),
        extension: extension.to_owned(),
        bitrate_kbps,
        variable_bitrate,
        lossless,
        carries_cover,
    }
}

fn presets() -> &'static [TranscodePreset] {
    use std::sync::OnceLock;
    static PRESETS: OnceLock<Vec<TranscodePreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        vec![
            preset(
                TranscodePresetId::Mp3Cbr320,
                "mp3",
                "mp3",
                "mp3",
                Some(320),
                false,
                false,
                true,
            ),
            preset(
                TranscodePresetId::Mp3Vbr0,
                "mp3",
                "mp3",
                "mp3",
                None,
                true,
                false,
                true,
            ),
            preset(
                TranscodePresetId::Aac256,
                "mp4",
                "aac",
                "m4a",
                Some(256),
                false,
                false,
                true,
            ),
            preset(
                TranscodePresetId::Alac,
                "mp4",
                "alac",
                "m4a",
                None,
                true,
                true,
                true,
            ),
            preset(
                TranscodePresetId::Flac,
                "flac",
                "flac",
                "flac",
                None,
                true,
                true,
                true,
            ),
            preset(
                TranscodePresetId::Opus160,
                "ogg",
                "opus",
                "opus",
                Some(160),
                true,
                false,
                false,
            ),
            preset(
                TranscodePresetId::Wav,
                "wav",
                "pcm",
                "wav",
                None,
                false,
                true,
                false,
            ),
        ]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcode_publication_uses_collision_suffix_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let temporary = dir.path().join(".temp.mp3");
        let source = dir.path().join("same.mp3");
        let occupied = dir.path().join("same (1).mp3");
        std::fs::write(&source, "source").unwrap();
        std::fs::write(&occupied, "another output").unwrap();
        let reserve =
            || reserve_transcode_output(dir.path(), "same", "mp3", &source, &mut (0..10_000));
        let first = reserve().unwrap();
        let second = reserve().unwrap();
        assert_eq!(first.path, dir.path().join("same (2).mp3"));
        assert_eq!(second.path, dir.path().join("same (3).mp3"));
        assert!(!first.path.exists());
        assert!(!second.path.exists());
        std::fs::write(&temporary, "finished").unwrap();
        rename_to_new_file(&temporary, &first.path).unwrap();
        assert_eq!(std::fs::read_to_string(&first.path).unwrap(), "finished");
        drop(second);
        assert_eq!(reserve().unwrap().path, dir.path().join("same (3).mp3"));
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "source");
        assert_eq!(
            std::fs::read_to_string(&occupied).unwrap(),
            "another output"
        );
    }

    #[test]
    fn hybrid_cue_slicing_places_sample_accurate_ss_and_to_after_input() {
        let mut pre = Vec::new();
        let mut post = Vec::new();
        append_time_range_args(
            &mut pre,
            &mut post,
            Some(&TimeRange {
                start_ms: 250,
                end_ms: Some(1_100),
            }),
        );
        assert!(pre.is_empty());
        assert_eq!(post, ["-ss", "0.250000", "-to", "1.100000"]);

        let mut pre = Vec::new();
        let mut post = Vec::new();
        append_time_range_args(
            &mut pre,
            &mut post,
            Some(&TimeRange {
                start_ms: 60_000,
                end_ms: Some(90_500),
            }),
        );
        assert_eq!(pre, ["-ss", "58.000000"]);
        assert_eq!(post, ["-ss", "2.000000", "-to", "32.500000"]);
    }

    /// Generous bound for waits that only fail when something hangs; never a speed assertion.
    const HANG_GUARD: Duration = Duration::from_secs(30);

    /// Runs `transcode_child_fixture` (this test binary) as a fake ffmpeg that opens `output`
    /// exclusively and blocks, and returns the task driving it plus the child's pid.
    async fn start_exclusive_writer_fixture(
        output: &Path,
        cancel: &Arc<AtomicBool>,
    ) -> (tokio::task::JoinHandle<Result<(), TranscodeError>>, u32) {
        let pid_path = output.with_extension("pid");
        let task = tokio::spawn({
            let cancel = cancel.clone();
            let staged = TemporaryOutput(output.to_path_buf());
            async move {
                let args = [
                    "--exact".into(),
                    "--nocapture".into(),
                    "transcoder::tests::transcode_child_fixture".into(),
                    path_to_string(&staged.0),
                ];
                run_ffmpeg(
                    &std::env::current_exe().unwrap(),
                    &args,
                    Some(&cancel),
                    staged,
                )
                .await
                .map(drop)
            }
        });
        let pid = tokio::time::timeout(HANG_GUARD, async {
            loop {
                if let Ok(text) = std::fs::read_to_string(&pid_path)
                    && let Ok(pid) = text.parse::<u32>()
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child opened the temporary output");
        (task, pid)
    }

    #[cfg(unix)]
    fn process_exists(pid: u32) -> bool {
        // `kill -0` still succeeds for an unreaped zombie, so failure means reaped.
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[tokio::test]
    async fn transcode_cancellation_reaps_child_before_removing_temporary_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join(".song.rv-tmp-test.mp3");
        let cancel = Arc::new(AtomicBool::new(false));
        let (task, _pid) = start_exclusive_writer_fixture(&output, &cancel).await;
        cancel.store(true, Ordering::Relaxed);
        let error = tokio::time::timeout(HANG_GUARD, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, TranscodeErrorCode::Cancelled);
        // `run_ffmpeg` owned the staging file and released it only after reaping the child,
        // so it is gone (and the child with it) by the time the call returns.
        assert!(!output.exists());
        #[cfg(unix)]
        assert!(!process_exists(_pid));
    }

    #[tokio::test]
    async fn transcode_cancel_by_dropping_the_future_reaps_before_unlinking() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join(".song.rv-tmp-test.mp3");
        let cancel = Arc::new(AtomicBool::new(false));
        let (task, _pid) = start_exclusive_writer_fixture(&output, &cancel).await;
        // Abort instead of raising the flag: `ReapGuard::drop` must still kill and wait for the
        // child before the staging file is unlinked.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(HANG_GUARD, async {
            while output.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the reaper task unlinks the staging file");
        // The file is dropped only after `wait` returned, so the child is already reaped.
        #[cfg(unix)]
        assert!(!process_exists(_pid));
    }

    #[test]
    fn transcode_child_fixture() {
        let args = std::env::args_os().collect::<Vec<_>>();
        if args.len() != 5
            || args[3] != "transcoder::tests::transcode_child_fixture"
            || !args[4].to_string_lossy().ends_with(".song.rv-tmp-test.mp3")
        {
            return;
        }
        let output = Path::new(&args[4]);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        let _file = options.open(output).unwrap();
        std::fs::write(output.with_extension("pid"), std::process::id().to_string()).unwrap();
        // Killed by the parent test; the cap only bounds a fixture orphaned by a failed test.
        std::thread::sleep(HANG_GUARD);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn transcode_cancel_does_not_wait_for_inherited_stderr_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let release = dir.path().join("release");
        // The fake ffmpeg exits at once, leaving a background job that keeps the stderr pipe
        // open until the test releases it (capped at ~30 s so it can never linger).
        let script = format!(
            "(i=0; while [ ! -e '{release}' ] && [ $i -lt 3000 ]; do sleep 0.01; i=$((i+1)); done) &\n\
             : > '{ready}'\n\
             exit 0\n",
            release = release.display(),
            ready = ready.display(),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn({
            let cancel = cancel.clone();
            async move {
                run_ffmpeg(
                    Path::new("/bin/sh"),
                    &["-c".into(), script],
                    Some(&cancel),
                    (),
                )
                .await
            }
        });
        tokio::time::timeout(HANG_GUARD, async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("fake ffmpeg started its stderr holder");
        cancel.store(true, Ordering::Relaxed);
        // The holder only lets go once `release` exists, which happens after this returns: a
        // `run_ffmpeg` that waited for stderr EOF would never finish.
        let result = tokio::time::timeout(HANG_GUARD, task).await;
        std::fs::write(&release, []).unwrap();
        let error = result
            .expect("cancel must not wait for inherited stderr to close")
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, TranscodeErrorCode::Cancelled);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn stderr_drain_completes_past_the_pipe_buffer_and_keeps_8192_bytes() {
        let result = tokio::time::timeout(
            HANG_GUARD,
            run_ffmpeg(
                Path::new("/bin/sh"),
                &[
                    "-c".to_owned(),
                    "head -c 65536 /dev/zero | tr '\\000' x >&2; exit 1".to_owned(),
                ],
                None,
                (),
            ),
        )
        .await
        .expect("stderr drain deadlocked");
        let error = result.expect_err("verbose fake ffmpeg should fail");
        assert_eq!(error.code, TranscodeErrorCode::TranscodeFailed);
        assert_eq!(error.message.len(), 8192);
        assert!(error.message.bytes().all(|byte| byte == b'x'));
    }
}

#[cfg(test)]
mod progress_tests;
