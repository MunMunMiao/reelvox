//! FFmpeg & pure-Rust transcode presets, `TranscodePresetConfig` template/conflict/DSP routing,
//! single-file transcode, and worklist batch transcode.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::time::Duration;

use rv_core::{
    DecoderPreferences, DspChainNode, DspPreset, DspProcessorConfig, EncoderPreferences,
    LoudnessNormMode, TrackDetail, TranscodeConflictPolicy, TranscodeDspSelection,
    TranscodeMasteringOptions, TranscodeNamingContext, TranscodeOutcome, TranscodeOutcomeStatus,
    TranscodeOutputDirPolicy, TranscodePreset, TranscodePresetConfig, TranscodePresetId,
    TranscodeStartParams, TranscodeTargetBitDepth, TranscodeTargetFormat, TranscodeTracksResult,
    VirtualSubtrackLocator, paths_collide_self_overwrite, render_transcode_relative_path,
};
use rv_db::{DatabaseError, LibraryDatabase, LibraryRepository};
use rv_taglib::{
    TaglibCallOptions, TaglibErrorKind, TaglibExecutor, TaglibPicture, TaglibPictureInput,
};
#[cfg(test)]
use tokio::io::AsyncReadExt;
use tokio::process::Child;
#[cfg(test)]
use tokio::process::Command;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::scope::{ScopeError, load_tracks_in_worklist};
use crate::support::{
    absolute_path, canonicalize, check_readable_file, file_stem_name, first_tag, path_to_string,
    rename_to_new_file, require_regular_file, sync_parent_dirs, sync_regular_file,
};
use crate::taglib_exec::default_taglib_executor;

mod output_locks;
mod pipeline;

/// Pre-input coarse seek margin (in milliseconds) for long CUE album images so FFmpeg
/// skips preceding minutes in O(1) while still decoding 2s of pre-roll for sample-accurate
/// post-`-i` `-ss` / `-to` trimming.
#[cfg(test)]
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

#[derive(Debug, Clone, Default)]
pub struct TranscodeFileRequest {
    pub source_path: PathBuf,
    pub dest_dir: Option<PathBuf>,
    pub preset_id: TranscodePresetId,
    /// Optional UI v2 user-configurable preset (overrides `preset_id`, `conflict_policy`,
    /// naming template, output dir policy, and offline DSP preset selection when `Some`).
    pub preset_config: Option<TranscodePresetConfig>,
    pub conflict_policy: TranscodeConflictPolicy,
    pub stem: Option<String>,
    /// Optional relative output path (from [`render_transcode_relative_path`]) including any
    /// template subdirectories; takes precedence over `stem` when `Some`.
    pub relative_output_path: Option<PathBuf>,
    pub id3v2_version: Option<i32>,
    pub time_range: Option<TimeRange>,
    pub tag_overrides: Option<BTreeMap<String, Vec<String>>>,
    pub cancel: Option<Arc<AtomicBool>>,
    pub ffmpeg_path: Option<PathBuf>,
    pub subtrack: Option<VirtualSubtrackLocator>,
    pub mastering: TranscodeMasteringOptions,
    pub encoder_preferences: EncoderPreferences,
    pub decoder_preferences: DecoderPreferences,
    pub fallback_cover_bytes: Option<Vec<u8>>,
    pub fallback_cover_mime: Option<String>,
    /// Explicit ordered 64-bit DSP nodes executed via [`rv_dsp::OfflineDspChain`] when
    /// `mastering.bake_active_dsp` is `true` (or fallback when `dsp_presets` is empty).
    pub dsp_nodes: Vec<DspChainNode>,
    /// Available saved [`DspPreset`] catalog used to resolve `TranscodeDspSelection::Preset`.
    pub dsp_presets: Vec<DspPreset>,
    pub integrated_lufs: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeFileOutput {
    pub output_path: PathBuf,
    pub preset_id: TranscodePresetId,
    pub format: TranscodeTargetFormat,
    pub tags_carried: bool,
    pub cover_carried: bool,
    pub skipped: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TranscodeTracksRequest {
    pub taglib: Option<Arc<dyn TaglibExecutor>>,
    pub worklist_id: i64,
    pub track_ids: Vec<i64>,
    pub dest_dir: Option<PathBuf>,
    pub preset_id: TranscodePresetId,
    pub preset_config: Option<TranscodePresetConfig>,
    pub conflict_policy: TranscodeConflictPolicy,
    pub cancel: Option<Arc<AtomicBool>>,
    pub mastering: TranscodeMasteringOptions,
    pub encoder_preferences: EncoderPreferences,
    pub decoder_preferences: DecoderPreferences,
    pub dsp_nodes: Vec<DspChainNode>,
    pub dsp_presets: Vec<DspPreset>,
    pub unknown_artist_fallback: Option<String>,
    pub unknown_album_fallback: Option<String>,
}

impl From<&TranscodeStartParams> for TranscodeTracksRequest {
    fn from(params: &TranscodeStartParams) -> Self {
        Self {
            taglib: None,
            worklist_id: params.worklist_id,
            track_ids: params.track_ids.clone(),
            dest_dir: params.dest_dir.as_ref().map(PathBuf::from),
            preset_id: params.preset_id,
            preset_config: None,
            conflict_policy: TranscodeConflictPolicy::default(),
            cancel: None,
            mastering: params.mastering.unwrap_or_default(),
            encoder_preferences: EncoderPreferences::default(),
            decoder_preferences: DecoderPreferences::default(),
            dsp_nodes: Vec::new(),
            dsp_presets: Vec::new(),
            unknown_artist_fallback: None,
            unknown_album_fallback: None,
        }
    }
}

/// Maps a legacy [`TranscodePresetId`] to [`TranscodeTargetFormat`].
pub const fn preset_id_to_target_format(id: TranscodePresetId) -> TranscodeTargetFormat {
    match id {
        TranscodePresetId::Flac => TranscodeTargetFormat::Flac,
        TranscodePresetId::Alac => TranscodeTargetFormat::Alac,
        TranscodePresetId::WavPack => TranscodeTargetFormat::WavPack,
        TranscodePresetId::Wav => TranscodeTargetFormat::WavRf64,
        TranscodePresetId::Aiff => TranscodeTargetFormat::Aiff,
        TranscodePresetId::W64 => TranscodeTargetFormat::Wave64,
        TranscodePresetId::Dsf => TranscodeTargetFormat::Dsf,
        TranscodePresetId::Aac256 => TranscodeTargetFormat::Aac,
        TranscodePresetId::Opus160 => TranscodeTargetFormat::Opus,
        TranscodePresetId::Mp3Cbr320 | TranscodePresetId::Mp3Vbr0 => TranscodeTargetFormat::Mp3,
    }
}

/// Maps a [`TranscodeTargetFormat`] to its closest [`TranscodePresetId`].
pub const fn target_format_to_preset_id(format: TranscodeTargetFormat) -> TranscodePresetId {
    match format {
        TranscodeTargetFormat::Flac => TranscodePresetId::Flac,
        TranscodeTargetFormat::Alac => TranscodePresetId::Alac,
        TranscodeTargetFormat::WavPack => TranscodePresetId::WavPack,
        TranscodeTargetFormat::WavRf64 => TranscodePresetId::Wav,
        TranscodeTargetFormat::Aiff => TranscodePresetId::Aiff,
        TranscodeTargetFormat::Wave64 => TranscodePresetId::W64,
        TranscodeTargetFormat::Dsf => TranscodePresetId::Dsf,
        TranscodeTargetFormat::Aac => TranscodePresetId::Aac256,
        TranscodeTargetFormat::Opus => TranscodePresetId::Opus160,
        TranscodeTargetFormat::Mp3 => TranscodePresetId::Mp3Cbr320,
    }
}

/// Resolves the ordered [`DspChainNode`] slice bound to `preset.dsp_selection` against `dsp_presets`.
pub fn resolve_preset_dsp_nodes<'a>(
    preset: &TranscodePresetConfig,
    dsp_presets: &'a [DspPreset],
) -> Result<&'a [DspChainNode], TranscodeError> {
    match &preset.dsp_selection {
        TranscodeDspSelection::Disabled => Ok(&[]),
        TranscodeDspSelection::Preset { preset_id } => dsp_presets
            .iter()
            .find(|p| p.id == *preset_id)
            .map(|p| p.nodes.as_slice())
            .ok_or_else(|| {
                TranscodeError::invalid_input(format!(
                    "Transcode DSP preset '{preset_id}' was not found"
                ))
            }),
    }
}

pub(super) fn resolve_request_dsp_nodes(
    request: &TranscodeFileRequest,
) -> Result<Vec<DspChainNode>, TranscodeError> {
    if let Some(cfg) = &request.preset_config {
        match &cfg.dsp_selection {
            TranscodeDspSelection::Disabled => Ok(Vec::new()),
            TranscodeDspSelection::Preset { preset_id } => {
                if let Some(found) = request.dsp_presets.iter().find(|p| p.id == *preset_id) {
                    Ok(found.nodes.clone())
                } else if !request.dsp_nodes.is_empty() && request.dsp_presets.is_empty() {
                    Ok(request.dsp_nodes.clone())
                } else {
                    Err(TranscodeError::invalid_input(format!(
                        "Transcode DSP preset '{preset_id}' was not found"
                    )))
                }
            }
        }
    } else if request.mastering.bake_active_dsp {
        Ok(request.dsp_nodes.clone())
    } else {
        Ok(Vec::new())
    }
}

/// Renders the relative output path (including template subdirectories and file extension) for a
/// [`TrackDetail`] under `preset` using [`rv_core::render_transcode_relative_path`].
pub fn render_track_transcode_relative_path(
    track: &TrackDetail,
    preset: &TranscodePresetConfig,
    unknown_artist: &str,
    unknown_album: &str,
) -> PathBuf {
    let subtrack = VirtualSubtrackLocator::from_track_key(&track.track_key).map(|(_, loc)| loc);
    let track_no = track
        .row
        .track_no
        .or(track.row.cue_track_no)
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| match subtrack {
            Some(
                VirtualSubtrackLocator::Sacd { track_no, .. }
                | VirtualSubtrackLocator::DffTrack { track_no },
            ) => Some(u32::from(track_no)),
            None => None,
        });
    let disc_no = track.row.disc_no.and_then(|n| u32::try_from(n).ok());
    let year_string = first_tag(&track.tags, "DATE")
        .map(str::to_owned)
        .or_else(|| track.row.year.map(|y| y.to_string()));
    let source_stem = file_stem_name(Path::new(&track.row.path));
    let sample_rate_hz = preset
        .target_sample_rate_hz
        .or_else(|| track.row.sample_rate.and_then(|sr| u32::try_from(sr).ok()));
    let bit_depth = preset
        .target_bit_depth
        .map(|bd| match bd {
            TranscodeTargetBitDepth::Int16 => 16_u8,
            TranscodeTargetBitDepth::Int24 => 24_u8,
            TranscodeTargetBitDepth::Float32 => 32_u8,
        })
        .or_else(|| track.row.bit_depth.and_then(|b| u8::try_from(b).ok()));

    let ctx = TranscodeNamingContext {
        track_no,
        disc_no,
        title: track.row.title.as_deref(),
        artist: track.row.artist.as_deref(),
        album_artist: track.row.album_artist.as_deref(),
        album: track.row.album.as_deref(),
        year_or_date: year_string.as_deref(),
        genre: track.row.genre.as_deref(),
        source_filename_stem: &source_stem,
        format: preset.format,
        sample_rate_hz,
        bit_depth,
        unknown_artist_fallback: unknown_artist,
        unknown_album_fallback: unknown_album,
    };
    render_transcode_relative_path(&preset.naming_template, &ctx)
}

/// Resolves the base output root directory for `source_abs` according to `explicit_dest_dir` or
/// `preset.output_dir`.
pub fn resolve_transcode_base_dir(
    source_abs: &Path,
    explicit_dest_dir: Option<&Path>,
    preset: Option<&TranscodePresetConfig>,
) -> PathBuf {
    if let Some(dir) = explicit_dest_dir {
        return absolute_path(dir);
    }
    if let Some(cfg) = preset {
        return match &cfg.output_dir {
            TranscodeOutputDirPolicy::SameAsSource => source_abs
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            TranscodeOutputDirPolicy::CustomDir { path } => {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    source_abs
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join("transcoded")
                } else {
                    absolute_path(Path::new(trimmed))
                }
            }
        };
    }
    source_abs
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("transcoded")
}

fn detect_case_sensitive_fs(source_abs: &Path) -> bool {
    if cfg!(windows) {
        return false;
    }
    let Some(name) = source_abs.file_name().and_then(|n| n.to_str()) else {
        return !cfg!(target_os = "macos");
    };
    let mut toggled = String::with_capacity(name.len());
    let mut changed = false;
    for ch in name.chars() {
        if !changed && ch.is_ascii_alphabetic() {
            if ch.is_ascii_lowercase() {
                toggled.push(ch.to_ascii_uppercase());
            } else {
                toggled.push(ch.to_ascii_lowercase());
            }
            changed = true;
        } else {
            toggled.push(ch);
        }
    }
    if !changed {
        return !cfg!(target_os = "macos");
    }
    let alt = source_abs.with_file_name(toggled);
    match (canonicalize(source_abs), canonicalize(&alt)) {
        (Ok(a), Ok(b)) => a != b,
        (Ok(_), Err(_)) => true,
        _ => !cfg!(target_os = "macos"),
    }
}

/// Returns `true` when `dest_candidate` points to the same underlying path as `source_abs`
/// (honoring case-insensitive filesystems via [`rv_core::paths_collide_self_overwrite`] as well as
/// canonical symlink resolution when `dest_candidate` already exists).
pub fn is_self_overwrite_collision(source_abs: &Path, dest_candidate: &Path) -> bool {
    let case_sensitive = detect_case_sensitive_fs(source_abs);
    if paths_collide_self_overwrite(source_abs, dest_candidate, case_sensitive) {
        return true;
    }
    if let (Ok(src_canon), Ok(dst_canon)) = (canonicalize(source_abs), canonicalize(dest_candidate))
        && paths_collide_self_overwrite(&src_canon, &dst_canon, case_sensitive)
    {
        return true;
    }
    false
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
        TranscodePresetId::WavPack => vec!["-c:a", "wavpack"],
        TranscodePresetId::Aiff => {
            if source_bit_depth.is_some_and(|depth| depth >= 24) {
                vec!["-c:a", "pcm_s24be"]
            } else {
                vec!["-c:a", "pcm_s16be"]
            }
        }
        TranscodePresetId::W64 => {
            if source_bit_depth.is_some_and(|depth| depth >= 24) {
                vec!["-c:a", "pcm_s24le"]
            } else {
                vec!["-c:a", "pcm_s16le"]
            }
        }
        TranscodePresetId::Dsf => Vec::new(),
    }
}

pub(super) struct SourceTagSnapshot {
    pub(super) properties: BTreeMap<String, Vec<String>>,
    pub(super) pictures: Vec<TaglibPicture>,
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
                properties: meta.properties,
                pictures: meta.pictures,
            })
        } else {
            let summary = taglib
                .read_tags_and_properties(&path, TaglibCallOptions::default())
                .ok()?;
            Some(SourceTagSnapshot {
                properties: summary.properties,
                pictures: Vec::new(),
            })
        }
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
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

fn render_standalone_preset_rel_path(
    source_abs: &Path,
    preset: &TranscodePresetConfig,
    tags: Option<&BTreeMap<String, Vec<String>>>,
) -> PathBuf {
    let empty = BTreeMap::new();
    let props = tags.unwrap_or(&empty);
    let parse_u32 = |key: &str| -> Option<u32> {
        first_tag(props, key).and_then(|s| {
            s.split('/')
                .next()
                .and_then(|part| part.trim().parse::<u32>().ok())
                .filter(|&n| n > 0)
        })
    };
    let stem = file_stem_name(source_abs);
    let bit_depth = preset.target_bit_depth.map(|bd| match bd {
        TranscodeTargetBitDepth::Int16 => 16_u8,
        TranscodeTargetBitDepth::Int24 => 24_u8,
        TranscodeTargetBitDepth::Float32 => 32_u8,
    });
    let ctx = TranscodeNamingContext {
        track_no: parse_u32("TRACKNUMBER").or_else(|| parse_u32("TRACK")),
        disc_no: parse_u32("DISCNUMBER").or_else(|| parse_u32("DISC")),
        title: first_tag(props, "TITLE"),
        artist: first_tag(props, "ARTIST"),
        album_artist: first_tag(props, "ALBUMARTIST"),
        album: first_tag(props, "ALBUM"),
        year_or_date: first_tag(props, "DATE").or_else(|| first_tag(props, "YEAR")),
        genre: first_tag(props, "GENRE"),
        source_filename_stem: &stem,
        format: preset.format,
        sample_rate_hz: preset.target_sample_rate_hz,
        bit_depth,
        unknown_artist_fallback: "Unknown Artist",
        unknown_album_fallback: "Unknown Album",
    };
    render_transcode_relative_path(&preset.naming_template, &ctx)
}

pub async fn transcode_file(
    request: &TranscodeFileRequest,
) -> Result<TranscodeFileOutput, TranscodeError> {
    transcode_file_with_taglib(request, default_taglib_executor(), None).await
}

async fn transcode_file_with_taglib(
    request: &TranscodeFileRequest,
    taglib: Arc<dyn TaglibExecutor>,
    db_tags_for_dsp: Option<BTreeMap<String, Vec<String>>>,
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

    let (target_format, effective_preset_id, extension, copy_tags, carries_cover, conflict_policy) =
        if let Some(cfg) = &request.preset_config {
            let preset_id = target_format_to_preset_id(cfg.format);
            let legacy = get_transcode_preset(preset_id);
            (
                cfg.format,
                preset_id,
                cfg.format.extension().to_owned(),
                cfg.copy_tags,
                cfg.copy_tags && cfg.embed_cover && legacy.carries_cover,
                cfg.conflict_policy,
            )
        } else {
            let preset = get_transcode_preset(request.preset_id);
            (
                preset_id_to_target_format(preset.id),
                preset.id,
                preset.extension,
                true,
                preset.carries_cover,
                request.conflict_policy,
            )
        };

    let is_sacd_iso = source_abs
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("iso"))
        || matches!(request.subtrack, Some(VirtualSubtrackLocator::Sacd { .. }));

    let need_upfront_tags = pipeline::should_bake_active_dsp(request)
        || (request.preset_config.is_some()
            && request.relative_output_path.is_none()
            && request.stem.is_none());

    let prefetched_snapshot = if need_upfront_tags {
        if is_sacd_iso {
            let source_for_sacd = source_abs.clone();
            let req_for_sacd = request.clone();
            tokio::task::spawn_blocking(move || {
                pipeline::build_sacd_source_snapshot(&source_for_sacd, &req_for_sacd)
            })
            .await
            .ok()
            .flatten()
        } else {
            read_source_snapshot(&source_abs, carries_cover, Arc::clone(&taglib)).await
        }
    } else {
        None
    };

    let merged_upfront_tags = if need_upfront_tags {
        let mut merged = db_tags_for_dsp.unwrap_or_default();
        if let Some(snapshot) = &prefetched_snapshot {
            for (k, v) in &snapshot.properties {
                merged.insert(k.clone(), v.clone());
            }
        }
        if let Some(overrides) = &request.tag_overrides {
            for (k, v) in overrides {
                merged.insert(k.clone(), v.clone());
            }
        }
        Some(merged)
    } else {
        None
    };

    let base_dest_dir = resolve_transcode_base_dir(
        &source_abs,
        request.dest_dir.as_deref(),
        request.preset_config.as_ref(),
    );

    let (dest_dir, chosen_stem) = if let Some(rel) = &request.relative_output_path {
        let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
        let stem = rel
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_stem_name(&source_abs));
        (base_dest_dir.join(rel_parent), stem)
    } else if let Some(explicit_stem) = &request.stem {
        let trimmed = explicit_stem
            .trim_matches(rv_core::is_ecmascript_whitespace)
            .to_owned();
        if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') {
            return Err(TranscodeError::invalid_input(format!(
                "Invalid output stem: {trimmed}"
            )));
        }
        (base_dest_dir, trimmed)
    } else if let Some(cfg) = &request.preset_config {
        let rel = render_standalone_preset_rel_path(&source_abs, cfg, merged_upfront_tags.as_ref());
        let rel_parent = rel.parent().unwrap_or_else(|| Path::new(""));
        let stem = rel
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_stem_name(&source_abs));
        (base_dest_dir.join(rel_parent), stem)
    } else {
        let stem = file_stem_name(&source_abs)
            .trim_matches(rv_core::is_ecmascript_whitespace)
            .to_owned();
        if stem.is_empty() || stem.contains('/') || stem.contains('\\') {
            return Err(TranscodeError::invalid_input(format!(
                "Invalid output stem: {stem}"
            )));
        }
        (base_dest_dir, stem)
    };

    let direct_candidate = dest_dir.join(format!("{chosen_stem}.{extension}"));
    match conflict_policy {
        TranscodeConflictPolicy::Overwrite => {
            if is_self_overwrite_collision(&source_abs, &direct_candidate) {
                return Err(TranscodeError::invalid_input(format!(
                    "Self-overwrite protection: refusing to overwrite source audio file ({})",
                    path_to_string(&direct_candidate)
                )));
            }
        }
        TranscodeConflictPolicy::SkipExisting => {
            if is_self_overwrite_collision(&source_abs, &direct_candidate)
                || std::fs::symlink_metadata(&direct_candidate).is_ok()
            {
                return Ok(TranscodeFileOutput {
                    output_path: direct_candidate,
                    preset_id: effective_preset_id,
                    format: target_format,
                    tags_carried: false,
                    cover_carried: false,
                    skipped: true,
                });
            }
        }
        TranscodeConflictPolicy::AppendNumber => {}
    }

    // Open decoder and validate codec/mastering/DSP plan BEFORE reserving or creating temp files
    // (e.g., so PCM -> DSF fails with InvalidInput and leaves zero temp/reserve files).
    let prepared = {
        let source_for_open = source_abs.clone();
        let req_for_open = request.clone();
        let dsp_tags_for_open = merged_upfront_tags.clone();
        tokio::task::spawn_blocking(move || {
            pipeline::prepare_transcode_pipeline(
                &source_for_open,
                &req_for_open,
                dsp_tags_for_open.as_ref(),
            )
        })
        .await
        .map_err(|error| TranscodeError::failed(format!("Transcode open failed: {error}")))??
    };

    std::fs::create_dir_all(&dest_dir).map_err(|error| TranscodeError::io(error.to_string()))?;

    let mut source_snapshot = if !copy_tags {
        None
    } else if need_upfront_tags {
        prefetched_snapshot
    } else if is_sacd_iso {
        let source_for_sacd = source_abs.clone();
        let req_for_sacd = request.clone();
        tokio::task::spawn_blocking(move || {
            pipeline::build_sacd_source_snapshot(&source_for_sacd, &req_for_sacd)
        })
        .await
        .ok()
        .flatten()
    } else {
        read_source_snapshot(&source_abs, carries_cover, Arc::clone(&taglib)).await
    };
    if copy_tags {
        if carries_cover {
            if let Some(snapshot) = &mut source_snapshot {
                if snapshot.pictures.is_empty() {
                    snapshot.pictures = pipeline::fallback_pictures(&source_abs, request);
                }
            } else if request.tag_overrides.is_some()
                || request.fallback_cover_bytes.is_some()
                || !pipeline::fallback_pictures(&source_abs, request).is_empty()
            {
                source_snapshot = Some(SourceTagSnapshot {
                    properties: BTreeMap::new(),
                    pictures: pipeline::fallback_pictures(&source_abs, request),
                });
            }
        } else if source_snapshot.is_none() && request.tag_overrides.is_some() {
            source_snapshot = Some(SourceTagSnapshot {
                properties: BTreeMap::new(),
                pictures: Vec::new(),
            });
        }
    }

    let mut suffixes = 0..10_000;
    let mut output = match reserve_transcode_output_with_policy(
        &dest_dir,
        &chosen_stem,
        &extension,
        &source_abs,
        conflict_policy,
        &mut suffixes,
    )? {
        ReservationOutcome::Reserved(res) => res,
        ReservationOutcome::SkipExisting(existing_path) => {
            return Ok(TranscodeFileOutput {
                output_path: existing_path,
                preset_id: effective_preset_id,
                format: target_format,
                tags_carried: false,
                cover_carried: false,
                skipped: true,
            });
        }
    };

    let staged = TemporaryOutput(dest_dir.join(format!(
        ".{chosen_stem}.rv-tmp-{}.{extension}",
        Uuid::new_v4(),
    )));

    let staged = pipeline::execute_prepared_pipeline(prepared, request, staged).await?;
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
        Some(snapshot) if copy_tags => {
            write_tags_and_cover(snapshot, tmp_path, request, carries_cover, taglib).await?
        }
        _ => (false, false),
    };
    if request
        .cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        return Err(TranscodeError::cancelled("Transcode aborted"));
    }

    let publish_outcome =
        tokio::task::spawn_blocking(move || -> Result<(PathBuf, bool), TranscodeError> {
            sync_regular_file(&staged.0).map_err(|error| TranscodeError::io(error.to_string()))?;
            match conflict_policy {
                TranscodeConflictPolicy::Overwrite => {
                    if is_self_overwrite_collision(&source_abs, &output.path) {
                        return Err(TranscodeError::invalid_input(
                            "Self-overwrite protection: refusing to overwrite source audio file",
                        ));
                    }
                    replace_existing_file(&staged.0, &output.path)
                        .map_err(|error| TranscodeError::io(error.to_string()))?;
                    sync_parent_dirs([output.path.as_path()]);
                    Ok((output.path, false))
                }
                TranscodeConflictPolicy::SkipExisting => {
                    match rename_to_new_file(&staged.0, &output.path) {
                        Ok(()) => {
                            sync_parent_dirs([output.path.as_path()]);
                            Ok((output.path, false))
                        }
                        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                            Ok((output.path, true))
                        }
                        Err(error) => Err(TranscodeError::io(error.to_string())),
                    }
                }
                TranscodeConflictPolicy::AppendNumber => {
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
                    Ok((output.path, false))
                }
            }
        })
        .await
        .map_err(|error| TranscodeError::io(format!("Transcode publish failed: {error}")))??;

    let (output_path, skipped) = publish_outcome;
    Ok(TranscodeFileOutput {
        output_path,
        preset_id: effective_preset_id,
        format: target_format,
        tags_carried: if skipped { false } else { tags_carried },
        cover_carried: if skipped { false } else { cover_carried },
        skipped,
    })
}

fn replace_existing_file(staged: &Path, dest: &Path) -> std::io::Result<()> {
    match std::fs::rename(staged, dest) {
        Ok(()) => Ok(()),
        Err(_err) if cfg!(windows) => {
            let _ = std::fs::remove_file(dest);
            std::fs::rename(staged, dest)
        }
        Err(err) => Err(err),
    }
}

/// A hidden staging or reservation file, unlinked on drop unless it was renamed away first.
#[derive(Default)]
pub(super) struct TemporaryOutput(pub(super) PathBuf);

impl Drop for TemporaryOutput {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            remove_released_file(&self.0);
        }
    }
}

/// Unlinks a file this process has finished writing; an already-missing file is fine.
fn remove_released_file(path: &Path) {
    #[cfg(windows)]
    {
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
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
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

fn nodes_use_loudness(nodes: &[DspChainNode]) -> bool {
    nodes.iter().filter(|n| n.enabled).any(|node| {
        matches!(
            &node.processor,
            DspProcessorConfig::Loudness(cfg) if cfg.mode != LoudnessNormMode::Off
        )
    })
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
    let resolved_preset_nodes = match &request.preset_config {
        Some(cfg) => match &cfg.dsp_selection {
            TranscodeDspSelection::Disabled => &[][..],
            TranscodeDspSelection::Preset { preset_id } => {
                if let Some(found) = request.dsp_presets.iter().find(|p| p.id == *preset_id) {
                    found.nodes.as_slice()
                } else if !request.dsp_nodes.is_empty() && request.dsp_presets.is_empty() {
                    request.dsp_nodes.as_slice()
                } else {
                    return Err(TranscodeError::invalid_input(format!(
                        "Transcode DSP preset '{preset_id}' was not found"
                    )));
                }
            }
        },
        None if request.mastering.bake_active_dsp => request.dsp_nodes.as_slice(),
        None => &[][..],
    };
    let need_forensics_lufs = nodes_use_loudness(resolved_preset_nodes);

    let (rows, lufs_by_track) = {
        let handle = handle.clone();
        let (worklist_id, track_ids) = (request.worklist_id, request.track_ids.clone());
        tokio::task::spawn_blocking(move || -> Result<_, TranscodeError> {
            let rows =
                load_tracks_in_worklist(&handle, worklist_id, &track_ids).map_err(map_scope)?;
            let lufs_by_track: BTreeMap<i64, f32> = if need_forensics_lufs {
                LibraryRepository::new(handle)
                    .get_track_forensics_batch(&track_ids)
                    .map_err(TranscodeError::from)?
                    .into_iter()
                    .filter_map(|(id, rep)| rep.integrated_lufs.map(|lufs| (id, lufs)))
                    .collect()
            } else {
                BTreeMap::new()
            };
            Ok((rows, lufs_by_track))
        })
        .await
        .map_err(|error| TranscodeError::io(format!("Transcode track load failed: {error}")))??
    };
    transcode_loaded_tracks_internal(rows, request, &lufs_by_track, |update| {
        progress(update.processed, update.active_path.clone());
    })
    .await
}

/// Runs a preflighted track snapshot across up to four concurrent workers, emitting detailed progress.
pub async fn transcode_loaded_tracks_with_progress(
    rows: Vec<TrackDetail>,
    request: &TranscodeTracksRequest,
    progress: impl FnMut(&TranscodeBatchUpdate),
) -> Result<(TranscodeTracksResult, bool), TranscodeError> {
    transcode_loaded_tracks_internal(rows, request, &BTreeMap::new(), progress).await
}

async fn transcode_loaded_tracks_internal(
    rows: Vec<TrackDetail>,
    request: &TranscodeTracksRequest,
    lufs_by_track: &BTreeMap<i64, f32>,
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

    let handle_worker =
        |res: Result<Result<(usize, TranscodeOutcome), TranscodeError>, tokio::task::JoinError>,
         active_paths: &mut BTreeMap<usize, String>,
         indexed_outcomes: &mut Vec<(usize, TranscodeOutcome)>,
         completed: &mut usize,
         failed: &mut usize,
         skipped: &mut usize,
         cancelled_error: &mut Option<TranscodeError>,
         fatal_worker_error: &mut Option<TranscodeError>,
         progress: &mut dyn FnMut(&TranscodeBatchUpdate)|
         -> bool {
            match res {
                Ok(Ok(done)) => {
                    active_paths.remove(&done.0);
                    emit_done(
                        done,
                        indexed_outcomes,
                        completed,
                        failed,
                        skipped,
                        active_paths,
                        progress,
                    );
                    true
                }
                Ok(Err(err)) => {
                    batch_cancel.store(true, Ordering::Relaxed);
                    cancelled_error.get_or_insert(err);
                    false
                }
                Err(join_error) => {
                    batch_cancel.store(true, Ordering::Relaxed);
                    fatal_worker_error.get_or_insert_with(|| {
                        TranscodeError::io(format!("Transcode worker failed: {join_error}"))
                    });
                    false
                }
            }
        };

    for (index, track) in rows.into_iter().enumerate() {
        if batch_cancel.load(Ordering::Relaxed) {
            cancelled_error
                .get_or_insert_with(|| TranscodeError::cancelled("Batch transcode aborted"));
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
            let Some(res) = tasks.join_next().await else {
                break;
            };
            if handle_worker(
                res,
                &mut active_paths,
                &mut indexed_outcomes,
                &mut completed,
                &mut failed,
                &mut skipped,
                &mut cancelled_error,
                &mut fatal_worker_error,
                &mut progress,
            ) {
                tokio::task::yield_now().await;
            } else {
                break;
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
        let cached_lufs = lufs_by_track.get(&track.row.id).copied();
        tasks.spawn(async move {
            match transcode_one_track(&track, &req_clone, cached_lufs).await {
                Ok(output) if output.skipped => Ok((
                    index,
                    outcome(
                        &track,
                        Some(path_to_string(&output.output_path)),
                        TranscodeOutcomeStatus::Skipped,
                        Some("destination file already exists".to_owned()),
                    ),
                )),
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

    while let Some(res) = tasks.join_next().await {
        if handle_worker(
            res,
            &mut active_paths,
            &mut indexed_outcomes,
            &mut completed,
            &mut failed,
            &mut skipped,
            &mut cancelled_error,
            &mut fatal_worker_error,
            &mut progress,
        ) {
            tokio::task::yield_now().await;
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
    carries_cover: bool,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(bool, bool), TranscodeError> {
    let mut merged = source_meta.properties;
    if let Some(overrides) = &request.tag_overrides {
        for (key, values) in overrides {
            merged.insert(key.clone(), values.clone());
        }
    }
    let pictures = if carries_cover {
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
    let cover_carried = carries_cover && !pictures.is_empty();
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
    integrated_lufs: Option<f32>,
) -> Result<TranscodeFileOutput, TranscodeError> {
    let subtrack = VirtualSubtrackLocator::from_track_key(&track.track_key).map(|(_, loc)| loc);
    let (relative_output_path, stem) = if let Some(cfg) = &request.preset_config {
        let unknown_artist = request
            .unknown_artist_fallback
            .as_deref()
            .unwrap_or("Unknown Artist");
        let unknown_album = request
            .unknown_album_fallback
            .as_deref()
            .unwrap_or("Unknown Album");
        (
            Some(render_track_transcode_relative_path(
                track,
                cfg,
                unknown_artist,
                unknown_album,
            )),
            None,
        )
    } else {
        let stem = track
            .row
            .cue_track_no
            .or_else(|| {
                subtrack.map(|loc| {
                    track.row.track_no.unwrap_or(match loc {
                        VirtualSubtrackLocator::Sacd { track_no, .. }
                        | VirtualSubtrackLocator::DffTrack { track_no } => i64::from(track_no),
                    })
                })
            })
            .map(|number| {
                let title = track
                    .row
                    .title
                    .clone()
                    .unwrap_or_else(|| file_stem_name(Path::new(&track.row.path)));
                format!("{number:02} - {title}").replace(['\\', '/'], "_")
            });
        (None, stem)
    };

    let time_range = track.row.cue_start_ms.map(|start| TimeRange {
        start_ms: start,
        end_ms: track.row.cue_end_ms.filter(|end| *end > start),
    });
    let needs_virtual_tags = track.row.cue_path.is_some()
        || subtrack.is_some()
        || matches!(track.row.container.as_str(), "sacd-iso" | "dsdiff");
    let tag_overrides = needs_virtual_tags.then(|| {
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
        if let Some(disc_no) = track.row.disc_no {
            tags.insert("DISCNUMBER".to_owned(), vec![disc_no.to_string()]);
        }
        if let Some(disc_total) = track.row.disc_total {
            tags.insert("DISCTOTAL".to_owned(), vec![disc_total.to_string()]);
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
            preset_config: request.preset_config.clone(),
            conflict_policy: request.conflict_policy,
            stem,
            relative_output_path,
            id3v2_version: None,
            time_range,
            tag_overrides,
            cancel: request.cancel.clone(),
            ffmpeg_path: None,
            subtrack,
            mastering: request.mastering,
            encoder_preferences: request.encoder_preferences,
            decoder_preferences: request.decoder_preferences,
            fallback_cover_bytes: None,
            fallback_cover_mime: None,
            dsp_nodes: request.dsp_nodes.clone(),
            dsp_presets: request.dsp_presets.clone(),
            integrated_lufs,
        },
        request
            .taglib
            .clone()
            .unwrap_or_else(default_taglib_executor),
        (!track.tags.is_empty()).then(|| track.tags.clone()),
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
pub(super) struct ReapGuard<T: Default + Send + 'static> {
    child: Option<Child>,
    held: T,
}

impl<T: Default + Send + 'static> ReapGuard<T> {
    pub(super) fn new(child: Child, held: T) -> Self {
        Self {
            child: Some(child),
            held,
        }
    }

    pub(super) fn child(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    /// Kills the child unless it already exited, waits for it, and then releases `held`.
    pub(super) async fn reap(mut self) -> T {
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        self.child = None;
        std::mem::take(&mut self.held)
    }
}

impl<T: Default + Send + 'static> Drop for ReapGuard<T> {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let held = std::mem::take(&mut self.held);
        let _ = child.start_kill();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = child.wait().await;
                drop(held);
            });
        }
    }
}

/// Runs ffmpeg to completion and returns `staged` once the child has exited and been reaped.
#[cfg(test)]
async fn run_ffmpeg<T: Default + Send + 'static>(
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
    let Some(mut stderr) = guard.child().and_then(|c| c.stderr.take()) else {
        let _ = guard.reap().await;
        return Err(TranscodeError::io("ffmpeg missing piped stderr"));
    };
    let drain = async move {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 2048];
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
        let Some(child) = guard.child() else {
            return Err(TranscodeError::failed("ffmpeg child missing before wait"));
        };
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

enum ReservationOutcome {
    Reserved(ReservedOutput),
    SkipExisting(PathBuf),
}

fn reserve_transcode_output_with_policy(
    dest_dir: &Path,
    stem: &str,
    ext: &str,
    source_abs: &Path,
    conflict_policy: TranscodeConflictPolicy,
    suffixes: &mut std::ops::Range<usize>,
) -> Result<ReservationOutcome, TranscodeError> {
    match conflict_policy {
        TranscodeConflictPolicy::AppendNumber => {
            reserve_transcode_output(dest_dir, stem, ext, source_abs, suffixes)
                .map(ReservationOutcome::Reserved)
        }
        TranscodeConflictPolicy::Overwrite => {
            let lock = output_locks::output_lock(dest_dir);
            let _reservation = lock.lock().unwrap_or_else(|error| error.into_inner());
            let filename = format!("{stem}.{ext}");
            let candidate = dest_dir.join(&filename);
            if is_self_overwrite_collision(source_abs, &candidate) {
                return Err(TranscodeError::invalid_input(format!(
                    "Self-overwrite protection: refusing to overwrite source audio file ({})",
                    path_to_string(&candidate)
                )));
            }
            let claim_path = dest_dir.join(format!(".{filename}.{}.rv-reserve", Uuid::new_v4()));
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&claim_path)
                .map_err(|error| TranscodeError::io(error.to_string()))?;
            Ok(ReservationOutcome::Reserved(ReservedOutput {
                path: candidate,
                _claim: TemporaryOutput(claim_path),
            }))
        }
        TranscodeConflictPolicy::SkipExisting => {
            let lock = output_locks::output_lock(dest_dir);
            let _reservation = lock.lock().unwrap_or_else(|error| error.into_inner());
            let filename = format!("{stem}.{ext}");
            let candidate = dest_dir.join(&filename);
            if is_self_overwrite_collision(source_abs, &candidate)
                || std::fs::symlink_metadata(&candidate).is_ok()
            {
                return Ok(ReservationOutcome::SkipExisting(candidate));
            }
            let claim_path = dest_dir.join(format!(".{filename}.rv-reserve"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&claim_path)
            {
                Ok(_) => {
                    let claim = TemporaryOutput(claim_path);
                    match std::fs::symlink_metadata(&candidate) {
                        Ok(_) => Ok(ReservationOutcome::SkipExisting(candidate)),
                        Err(error) if error.kind() == ErrorKind::NotFound => {
                            Ok(ReservationOutcome::Reserved(ReservedOutput {
                                path: candidate,
                                _claim: claim,
                            }))
                        }
                        Err(error) => Err(TranscodeError::io(error.to_string())),
                    }
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    Ok(ReservationOutcome::SkipExisting(candidate))
                }
                Err(error) => Err(TranscodeError::io(error.to_string())),
            }
        }
    }
}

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
        if candidate == source_abs || is_self_overwrite_collision(source_abs, &candidate) {
            continue;
        }
        let claim = dest_dir.join(format!(".{filename}.rv-reserve"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&claim)
        {
            Ok(_) => {
                let claim = TemporaryOutput(claim);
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

fn presets() -> &'static [TranscodePreset] {
    use TranscodePresetId as Id;
    use std::sync::OnceLock;
    static PRESETS: OnceLock<Vec<TranscodePreset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        [
            (
                Id::Mp3Cbr320,
                "mp3",
                "mp3",
                "mp3",
                Some(320),
                false,
                false,
                true,
            ),
            (Id::Mp3Vbr0, "mp3", "mp3", "mp3", None, true, false, true),
            (
                Id::Aac256,
                "mp4",
                "aac",
                "m4a",
                Some(256),
                false,
                false,
                true,
            ),
            (Id::Alac, "mp4", "alac", "m4a", None, true, true, true),
            (Id::Flac, "flac", "flac", "flac", None, true, true, true),
            (
                Id::Opus160,
                "ogg",
                "opus",
                "opus",
                Some(160),
                true,
                false,
                false,
            ),
            (Id::Wav, "wav", "pcm", "wav", None, false, true, false),
            (
                Id::WavPack,
                "wavpack",
                "wavpack",
                "wv",
                None,
                true,
                true,
                true,
            ),
            (Id::Dsf, "dsf", "dsd", "dsf", None, false, true, true),
            (Id::Aiff, "aiff", "pcm", "aiff", None, false, true, true),
            (Id::W64, "w64", "pcm", "w64", None, false, true, false),
        ]
        .into_iter()
        .map(
            |(
                id,
                container,
                codec,
                extension,
                bitrate_kbps,
                variable_bitrate,
                lossless,
                carries_cover,
            )| {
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
            },
        )
        .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_codec::{AudioStreamEncoder, SampleBuffer, open_wav_rf64_encoder};
    use rv_core::{
        AudioSampleFormat, AudioStreamSpec, CrossfeedDspConfig, CrossfeedPreset, DitherMode,
        GainLimiterConfig, ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
        TranscodeBitrateMode, TranscodeEncoderChoice,
    };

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
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        tokio::time::timeout(HANG_GUARD, async {
            while output.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the reaper task unlinks the staging file");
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
        std::thread::sleep(HANG_GUARD);
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn transcode_cancel_does_not_wait_for_inherited_stderr_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let release = dir.path().join("release");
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

    fn write_test_wav(path: &Path, left_amp: f64, right_amp: f64) {
        let sr = 44_100_u32;
        let frames = 4_410_usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let s = (std::f64::consts::TAU * 1_000.0 * (f as f64) / f64::from(sr)).sin();
            samples.push((s * left_amp * 32_767.0).round() as i16);
            samples.push((s * right_amp * 32_767.0).round() as i16);
        }
        let mut enc: Box<dyn AudioStreamEncoder> = open_wav_rf64_encoder(
            path,
            AudioStreamSpec {
                sample_rate: sr,
                channels: 2,
                bits_per_sample: Some(16),
                sample_format: AudioSampleFormat::S16,
            },
        )
        .unwrap();
        enc.write_block(&SampleBuffer::S16(samples)).unwrap();
        enc.finalize().unwrap();
    }

    #[tokio::test]
    async fn preset_config_supports_naming_template_conflict_policies_self_overwrite_guard_and_offline_dsp_preset()
     {
        let dir = tempfile::tempdir().unwrap();
        let src_wav = dir.path().join("source.wav");
        write_test_wav(&src_wav, 0.5, 0.0);

        let base_flac_preset = || TranscodePresetConfig {
            id: "flac-test".to_owned(),
            name: "FLAC Test".to_owned(),
            show_in_context_menu: true,
            format: TranscodeTargetFormat::Flac,
            encoder: TranscodeEncoderChoice::PureRust,
            bitrate_mode: TranscodeBitrateMode::Cbr,
            bitrate_kbps: 256,
            vbr_quality: 2,
            compression_level: 5,
            target_sample_rate_hz: None,
            target_bit_depth: None,
            dither_mode: DitherMode::Tpdf,
            dsp_selection: TranscodeDspSelection::Disabled,
            output_dir: TranscodeOutputDirPolicy::SameAsSource,
            naming_template: "{track}. {title}".to_owned(),
            conflict_policy: TranscodeConflictPolicy::AppendNumber,
            copy_tags: true,
            embed_cover: true,
        };

        // 1. Self-overwrite protection refuses Overwrite when output resolves to source file.
        let self_overwrite_preset = TranscodePresetConfig {
            id: "self-overwrite".to_owned(),
            name: "Self Overwrite".to_owned(),
            format: TranscodeTargetFormat::WavRf64,
            encoder: TranscodeEncoderChoice::PureRust,
            output_dir: TranscodeOutputDirPolicy::SameAsSource,
            naming_template: "{filename}".to_owned(),
            conflict_policy: TranscodeConflictPolicy::Overwrite,
            ..base_flac_preset()
        };
        let err = transcode_file(&TranscodeFileRequest {
            source_path: src_wav.clone(),
            preset_config: Some(self_overwrite_preset),
            ..Default::default()
        })
        .await
        .expect_err("self-overwrite must be rejected");
        assert_eq!(err.code, TranscodeErrorCode::InvalidInput);
        assert!(err.message.contains("Self-overwrite"));

        // 2. Naming template subdirectory expansion + Offline DSP Preset baking.
        let out_root = dir.path().join("rendered");
        let dsp_preset = DspPreset {
            id: "master-chain".to_owned(),
            name: "Master Chain".to_owned(),
            nodes: vec![
                DspChainNode {
                    id: "peq-1".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                        preamp_db: -3.0,
                        auto_preamp: false,
                        bands: vec![PeqBandConfig {
                            enabled: true,
                            kind: PeqFilterKind::Peaking,
                            freq_hz: 1_000.0,
                            gain_db: 3.0,
                            q: 1.0,
                            channel: PeqChannelTarget::StereoLinked,
                        }],
                        ..ParametricEqConfig::default()
                    }),
                },
                DspChainNode {
                    id: "xf-1".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::Crossfeed(CrossfeedDspConfig {
                        preset: CrossfeedPreset::JanMeier,
                        ..CrossfeedDspConfig::default()
                    }),
                },
                DspChainNode {
                    id: "lim-1".to_owned(),
                    enabled: true,
                    processor: DspProcessorConfig::GainLimiter(GainLimiterConfig {
                        input_gain_db: 0.0,
                        ceiling_dbtp: -1.0,
                        oversample_4x: true,
                    }),
                },
            ],
        };

        let mut flac_preset = base_flac_preset();
        flac_preset.encoder = TranscodeEncoderChoice::PureRust;
        flac_preset.output_dir = TranscodeOutputDirPolicy::CustomDir {
            path: path_to_string(&out_root),
        };
        flac_preset.naming_template = "{album_artist}/{album}/{track}. {title}".to_owned();
        flac_preset.conflict_policy = TranscodeConflictPolicy::SkipExisting;
        flac_preset.dsp_selection = TranscodeDspSelection::Preset {
            preset_id: "master-chain".to_owned(),
        };

        let tag_overrides = BTreeMap::from([
            ("ALBUMARTIST".to_owned(), vec!["Miles Davis".to_owned()]),
            ("ALBUM".to_owned(), vec!["Kind of Blue".to_owned()]),
            ("TRACKNUMBER".to_owned(), vec!["1/5".to_owned()]),
            ("TITLE".to_owned(), vec!["So What".to_owned()]),
        ]);

        let first = transcode_file(&TranscodeFileRequest {
            source_path: src_wav.clone(),
            preset_config: Some(flac_preset.clone()),
            tag_overrides: Some(tag_overrides.clone()),
            dsp_presets: vec![dsp_preset.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(!first.skipped);
        assert_eq!(
            first.output_path,
            out_root
                .join("Miles Davis")
                .join("Kind of Blue")
                .join("01. So What.flac")
        );
        assert!(first.output_path.is_file());

        // Verify crossfeed baked audio into the Right channel (source Right was silent).
        let mut dec = rv_codec::DecoderRegistry::open(
            &rv_codec::LogicalTrackSource::from_path(&first.output_path),
            &rv_codec::CodecOpenOptions::default(),
        )
        .unwrap()
        .decoder;
        let mut buf = SampleBuffer::S16(Vec::new());
        let mut sum_r = 0.0_f64;
        while dec.read_chunk(&mut buf).unwrap() > 0 {
            if let SampleBuffer::S16(samples) = &buf {
                for &[_l, r] in samples.as_chunks::<2>().0 {
                    let rf = f64::from(r) / 32_768.0;
                    sum_r += rf * rf;
                }
            }
        }
        assert!(sum_r > 1e-3, "expected crossfeed energy on Right channel");

        // 3. SkipExisting skips when destination already exists.
        let second = transcode_file(&TranscodeFileRequest {
            source_path: src_wav.clone(),
            preset_config: Some(flac_preset.clone()),
            tag_overrides: Some(tag_overrides.clone()),
            dsp_presets: vec![dsp_preset.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(second.skipped);
        assert_eq!(second.output_path, first.output_path);

        // 4. AppendNumber appends ` (1)` when destination already exists.
        let mut append_preset = flac_preset.clone();
        append_preset.conflict_policy = TranscodeConflictPolicy::AppendNumber;
        let third = transcode_file(&TranscodeFileRequest {
            source_path: src_wav.clone(),
            preset_config: Some(append_preset),
            tag_overrides: Some(tag_overrides.clone()),
            dsp_presets: vec![dsp_preset.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(!third.skipped);
        assert_eq!(
            third.output_path,
            out_root
                .join("Miles Davis")
                .join("Kind of Blue")
                .join("01. So What (1).flac")
        );

        // 5. Overwrite replaces a distinct existing output file cleanly.
        let mut overwrite_preset = flac_preset;
        overwrite_preset.conflict_policy = TranscodeConflictPolicy::Overwrite;
        overwrite_preset.dsp_selection = TranscodeDspSelection::Disabled;
        let fourth = transcode_file(&TranscodeFileRequest {
            source_path: src_wav,
            preset_config: Some(overwrite_preset),
            tag_overrides: Some(tag_overrides),
            ..Default::default()
        })
        .await
        .unwrap();
        assert!(!fourth.skipped);
        assert_eq!(fourth.output_path, first.output_path);
    }
}

#[cfg(test)]
mod progress_tests;
