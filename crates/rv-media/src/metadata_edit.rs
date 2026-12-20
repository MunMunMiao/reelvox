//! In-place tag and cover edits with per-path write locks and atomic undo restores.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Weak};

use base64::Engine;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};
use base64::{alphabet, engine::DecodePaddingMode};
use rv_core::{
    ApplyEditsResult, CoverEdit, EditBatchDiff, EditBatchDiffItem, EditSource, FieldAction,
    FieldDiff, TagValuePolicy, TrackDetail, TrackEditPlan, UndoBatchResult, UnsavedWarning,
    VirtualSubtrackLocator, is_ecmascript_whitespace, validate_tag_value,
};
use rv_db::{
    DatabaseError, LibraryDatabase, LibraryRepository, NewTrack, OptionalExtension, cover_hash,
};
use rv_taglib::{TaglibError, TaglibErrorKind, TaglibExecutor, TaglibMetadata, TaglibPictureInput};
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

use crate::cue::{
    CueError, CueErrorCode, CueFieldPatch, CueSheet, CueTrackPatch, EmbeddedCueAudioMeta,
    cue_sheet_to_new_tracks, decode_cue_buffer, is_embedded_cue_row, parse_cue_sheet_with_taglib,
    parse_embedded_cue_sheet, read_flac_binary_cuesheet, rewrite_cue_text,
    synthesize_cue_text_from_flac_block5, validate_cue_file_path,
};
use crate::lyrics::{
    SidecarWriteOp, decode_lyrics_bytes, read_sidecar_lrc_bytes, write_sidecar_lrc_atomic,
};
use crate::support::{
    dotted_extension, mtime_unix_secs, now_iso, open_regular_file, open_regular_file_with,
    ordinary_path, parse_int_pair, parse_year_prop, path_to_string, read_regular_file,
    require_regular_file, sync_parent_dirs_off_thread, sync_regular_file,
};

use crate::taglib_exec::default_taglib_executor;

const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;
const COVER_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditErrorCode {
    InvalidInput,
    NotFound,
    Permission,
    Io,
    Corrupt,
    Timeout,
    Unsupported,
    AlreadyUndone,
}

impl EditErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid-input",
            Self::NotFound => "not-found",
            Self::Permission => "permission",
            Self::Io => "io",
            Self::Corrupt => "corrupt",
            Self::Timeout => "timeout",
            Self::Unsupported => "unsupported",
            Self::AlreadyUndone => "already-undone",
        }
    }
}

/// Summary of completed writes committed to the database before a later item in the same
/// batch or undo operation failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PartialEditCommit {
    #[serde(rename_all = "camelCase")]
    Apply {
        batch_id: i64,
        updated_track_ids: Vec<i64>,
        unsaved_warnings: Vec<UnsavedWarning>,
    },
    #[serde(rename_all = "camelCase")]
    Undo {
        batch_id: i64,
        restored_track_ids: Vec<i64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct EditError {
    pub code: EditErrorCode,
    pub message: String,
    pub partial: Option<PartialEditCommit>,
}

impl EditError {
    pub fn new(code: EditErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            partial: None,
        }
    }

    pub fn invalid_input(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::InvalidInput, m)
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::NotFound, m)
    }
    pub fn permission(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::Permission, m)
    }
    pub fn io(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::Io, m)
    }
    pub fn corrupt(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::Corrupt, m)
    }
    pub fn timeout(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::Timeout, m)
    }
    pub fn unsupported(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::Unsupported, m)
    }
    pub fn already_undone(m: impl Into<String>) -> Self {
        Self::new(EditErrorCode::AlreadyUndone, m)
    }

    pub fn to_rpc_code(&self) -> rv_core::RpcErrorCode {
        use rv_core::RpcErrorCode;
        match self.code {
            EditErrorCode::InvalidInput => {
                if self.message.to_lowercase().contains("cover") {
                    RpcErrorCode::CoverInvalid
                } else {
                    RpcErrorCode::InvalidArgument
                }
            }
            EditErrorCode::NotFound => RpcErrorCode::NotFound,
            EditErrorCode::Permission => RpcErrorCode::PermissionDenied,
            EditErrorCode::Io => RpcErrorCode::IoError,
            EditErrorCode::Corrupt => RpcErrorCode::WriteFailed,
            EditErrorCode::Timeout => RpcErrorCode::Timeout,
            EditErrorCode::Unsupported => RpcErrorCode::InvalidArgument,
            EditErrorCode::AlreadyUndone => RpcErrorCode::Conflict,
        }
    }

    pub fn to_rpc_payload(&self) -> rv_core::RpcErrorPayload {
        let detail = self
            .partial
            .as_ref()
            .and_then(|partial| serde_json::to_string(partial).ok());
        rv_core::RpcErrorPayload::new(self.to_rpc_code(), self.message.clone(), detail)
    }
}

impl From<DatabaseError> for EditError {
    fn from(error: DatabaseError) -> Self {
        EditError::io(error.message)
    }
}

#[derive(Debug)]
pub struct WriteGate {
    locks: std::sync::Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>,
}

impl WriteGate {
    pub fn new() -> Self {
        Self {
            locks: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub async fn acquire_paths(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
    ) -> Vec<OwnedMutexGuard<()>> {
        let paths = paths.into_iter();
        // Case-only moves must share one lock with metadata edits and their undo.
        #[cfg(any(windows, test))]
        let paths = paths.map(|path| edit_lock_path(path, cfg!(windows)));
        let unique = paths.collect::<BTreeSet<_>>();
        let mutexes = {
            let mut map = self
                .locks
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            map.retain(|_, weak| weak.strong_count() > 0);
            let cap = map.capacity();
            let len = map.len();
            if cap > 256 && len * 4 < cap {
                map.shrink_to(len.max(64));
            }
            unique
                .into_iter()
                .map(|path| {
                    if let Some(existing) = map.get(&path).and_then(Weak::upgrade) {
                        existing
                    } else {
                        let fresh = Arc::new(tokio::sync::Mutex::new(()));
                        map.insert(path, Arc::downgrade(&fresh));
                        fresh
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut guards = Vec::with_capacity(mutexes.len());
        for mutex in mutexes {
            guards.push(mutex.lock_owned().await);
        }
        guards
    }
}

#[cfg(test)]
impl WriteGate {
    /// How many callers hold or wait for `path`'s lock, so a test can tell that its calls have
    /// queued behind it: the map keeps only a `Weak`, so `strong_count` is the active user count.
    pub(crate) async fn lock_users(&self, path: &Path) -> usize {
        let path = edit_lock_path(path.to_owned(), cfg!(windows));
        let map = self
            .locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        map.get(&path).map_or(0, Weak::strong_count)
    }

    pub(crate) fn tracked_path_count(&self) -> usize {
        self.locks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }
}

impl Default for WriteGate {
    fn default() -> Self {
        Self::new()
    }
}

pub static GLOBAL_WRITE_GATE: LazyLock<WriteGate> = LazyLock::new(WriteGate::new);

#[derive(Debug, Clone)]
pub struct ApplyEditsRequest {
    pub taglib: Option<Arc<dyn TaglibExecutor>>,
    pub source: EditSource,
    pub summary: String,
    pub data_dir: PathBuf,
    pub edits: Vec<TrackEditPlan>,
}

/// Read-only and write-capability flags for a track inspected in the unified
/// foobar2000-style single/multi-track Properties & Artwork editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackEditCapabilities {
    /// `true` when the track originates from a read-only container or virtual slice
    /// (`.iso` SACD, `.dff` DSDIFF, external `.cue` virtual track, `shorten`, missing file,
    /// or OS read-only file).
    pub is_read_only_source: bool,
    /// Whether tag fields may be saved for this track (external `.cue` sheets permit CUE-text
    /// tag writes when writable even though the audio slice itself is a virtual track).
    pub can_write_tags: bool,
    /// Whether embedded cover artwork may be written for this track.
    pub can_write_cover: bool,
    /// `true` for `.iso` SACD and `.dff` DSDIFF virtual subtracks.
    pub is_virtual_subtrack: bool,
    /// `true` for external or embedded `.cue` virtual subtracks.
    pub is_cue_virtual_track: bool,
    /// `true` specifically for embedded CUESHEET virtual subtracks.
    pub is_embedded_cue_track: bool,
    /// Static reason code when `is_read_only_source` or `!can_write_tags`.
    pub read_only_reason: Option<&'static str>,
}

/// Inspects whether `detail` is a read-only `.iso / .dff / CUE` virtual track or a writable
/// audio file for unified single/multi-track tag and artwork editing.
pub fn inspect_track_edit_capabilities(detail: &TrackDetail) -> TrackEditCapabilities {
    let subtrack = VirtualSubtrackLocator::from_track_key(&detail.track_key).map(|(_, loc)| loc);
    let container = detail.row.container.as_str();
    let is_sacd_iso =
        container == "sacd-iso" || matches!(subtrack, Some(VirtualSubtrackLocator::Sacd { .. }));
    let is_dsdiff =
        container == "dsdiff" || matches!(subtrack, Some(VirtualSubtrackLocator::DffTrack { .. }));
    let is_virtual_subtrack = is_sacd_iso || is_dsdiff || subtrack.is_some();
    let is_embedded_cue_track = detail
        .row
        .cue_path
        .as_deref()
        .is_some_and(|cp| is_embedded_cue_row(&detail.row.path, Some(cp)))
        && detail.row.cue_track_no.is_some();
    let is_external_cue_track = detail.row.cue_path.is_some() && !is_embedded_cue_track;
    let is_cue_virtual_track = is_embedded_cue_track || is_external_cue_track;

    if is_sacd_iso {
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: false,
            can_write_cover: false,
            is_virtual_subtrack: true,
            is_cue_virtual_track: false,
            is_embedded_cue_track: false,
            read_only_reason: Some("sacd-iso"),
        };
    }
    if is_dsdiff {
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: false,
            can_write_cover: false,
            is_virtual_subtrack: true,
            is_cue_virtual_track: false,
            is_embedded_cue_track: false,
            read_only_reason: Some("dsdiff"),
        };
    }
    if container == "shorten" {
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: false,
            can_write_cover: false,
            is_virtual_subtrack,
            is_cue_virtual_track,
            is_embedded_cue_track,
            read_only_reason: Some("shorten"),
        };
    }
    if detail.row.missing {
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: false,
            can_write_cover: false,
            is_virtual_subtrack,
            is_cue_virtual_track,
            is_embedded_cue_track,
            read_only_reason: Some("missing"),
        };
    }
    if !detail.row.writable || detail.row.scan_error {
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: false,
            can_write_cover: false,
            is_virtual_subtrack,
            is_cue_virtual_track,
            is_embedded_cue_track,
            read_only_reason: Some("read-only"),
        };
    }
    if is_external_cue_track {
        let cue_writable = detail.row.cue_path.as_deref().is_some_and(|cp| {
            let cue_p = Path::new(cp);
            if cue_p.exists() {
                ensure_writable(cue_p, true).is_ok()
            } else {
                detail.row.writable
            }
        });
        return TrackEditCapabilities {
            is_read_only_source: true,
            can_write_tags: cue_writable,
            can_write_cover: false,
            is_virtual_subtrack: false,
            is_cue_virtual_track: true,
            is_embedded_cue_track: false,
            read_only_reason: Some(if cue_writable {
                "cue-virtual-track"
            } else {
                "cue-read-only"
            }),
        };
    }

    let path = Path::new(&detail.row.path);
    let file_writable = if path.exists() {
        ensure_writable(path, false).is_ok()
    } else {
        detail.row.writable
    };
    let supports_cover = container != "w64";
    TrackEditCapabilities {
        is_read_only_source: !file_writable,
        can_write_tags: file_writable,
        can_write_cover: file_writable && supports_cover,
        is_virtual_subtrack,
        is_cue_virtual_track,
        is_embedded_cue_track,
        read_only_reason: (!file_writable).then_some("read-only"),
    }
}

/// Request for foobar2000-style unified single-track or multi-track tag and artwork editing.
#[derive(Debug, Clone)]
pub struct UnifiedMetadataEditRequest {
    pub taglib: Option<Arc<dyn TaglibExecutor>>,
    pub track_ids: Vec<i64>,
    /// Shared field actions across all selected tracks (`FieldAction::Keep` leaves each
    /// track's existing value untouched, preserving `<multiple values>` fields).
    pub shared_fields: BTreeMap<String, FieldAction>,
    /// Optional per-track field overrides (e.g., individual track numbers or titles edited in
    /// a multi-track Properties table), taking precedence over `shared_fields`.
    pub per_track_fields: BTreeMap<i64, BTreeMap<String, FieldAction>>,
    /// Shared cover artwork action (`None` or `Some(CoverEdit::Keep)` preserves existing covers).
    pub cover: Option<CoverEdit>,
    /// Optional explicit edit source (`None` auto-selects `UiSingle` for 1 track, `UiBatch` for >1).
    pub source: Option<EditSource>,
    pub summary: String,
    pub data_dir: PathBuf,
}

/// Expands foobar2000-style unified `shared_fields`, `per_track_fields`, and `cover` into
/// deduplicated per-track [`TrackEditPlan`] entries.
pub fn build_unified_track_edit_plans(
    track_ids: &[i64],
    shared_fields: &BTreeMap<String, FieldAction>,
    per_track_fields: &BTreeMap<i64, BTreeMap<String, FieldAction>>,
    cover: Option<&CoverEdit>,
) -> Vec<TrackEditPlan> {
    let mut normalized_shared = BTreeMap::new();
    for (raw_key, action) in shared_fields {
        let key = normalize_tag_key(raw_key);
        if !key.is_empty() && !matches!(action, FieldAction::Keep) {
            normalized_shared.insert(key, action.clone());
        }
    }
    let effective_cover = cover.filter(|c| !matches!(c, CoverEdit::Keep)).cloned();

    let mut seen = HashSet::with_capacity(track_ids.len());
    let mut plans = Vec::with_capacity(track_ids.len());
    for &track_id in track_ids {
        if !seen.insert(track_id) {
            continue;
        }
        let mut fields = normalized_shared.clone();
        if let Some(overrides) = per_track_fields.get(&track_id) {
            for (raw_key, action) in overrides {
                let key = normalize_tag_key(raw_key);
                if key.is_empty() {
                    continue;
                }
                if matches!(action, FieldAction::Keep) {
                    fields.remove(&key);
                } else {
                    fields.insert(key, action.clone());
                }
            }
        }
        plans.push(TrackEditPlan {
            track_id,
            fields,
            cover: effective_cover.clone(),
        });
    }
    plans
}

/// Applies foobar2000-style unified single-track or multi-track tag & cover edits under the
/// per-path write gate and atomic undo journal.
pub async fn apply_unified_metadata_edits(
    handle: &LibraryDatabase,
    request: &UnifiedMetadataEditRequest,
) -> Result<ApplyEditsResult, EditError> {
    apply_unified_metadata_edits_with_progress(handle, request, None).await
}

/// Progress-reporting variant of [`apply_unified_metadata_edits`].
pub async fn apply_unified_metadata_edits_with_progress(
    handle: &LibraryDatabase,
    request: &UnifiedMetadataEditRequest,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
) -> Result<ApplyEditsResult, EditError> {
    let edits = build_unified_track_edit_plans(
        &request.track_ids,
        &request.shared_fields,
        &request.per_track_fields,
        request.cover.as_ref(),
    );
    let source = request.source.unwrap_or(if edits.len() <= 1 {
        EditSource::UiSingle
    } else {
        EditSource::UiBatch
    });
    apply_track_edits_with_progress(
        handle,
        &ApplyEditsRequest {
            taglib: request.taglib.clone(),
            source,
            summary: request.summary.clone(),
            data_dir: request.data_dir.clone(),
            edits,
        },
        on_progress,
    )
    .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SidecarLrcSnapshot {
    pub path: String,
    /// `None` means the sidecar `.lrc` did not exist on disk.
    pub raw_base64: Option<String>,
    /// Short UTF-8 text preview (used for edit-history diff display).
    pub preview_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PictureBackupRef {
    file: String,
    mime_type: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    picture_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum TrackSnapshot {
    #[serde(rename = "file")]
    File {
        path: String,
        properties: BTreeMap<String, Vec<String>>,
        #[serde(rename = "hadCover")]
        had_cover: bool,
        #[serde(rename = "coverMime")]
        cover_mime: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "beforePictures"
        )]
        before_pictures: Option<Vec<PictureBackupRef>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "sidecarLrc"
        )]
        sidecar_lrc: Option<SidecarLrcSnapshot>,
    },
    #[serde(rename = "cue")]
    Cue {
        #[serde(rename = "cuePath")]
        cue_path: String,
        #[serde(rename = "cueTrackNo")]
        cue_track_no: i64,
        #[serde(rename = "rawBase64")]
        raw_base64: String,
        properties: BTreeMap<String, Vec<String>>,
    },
    #[serde(rename = "embeddedCue")]
    EmbeddedCue {
        path: String,
        #[serde(rename = "cueTrackNo")]
        cue_track_no: i64,
        #[serde(rename = "priorCuesheet")]
        prior_cuesheet: Option<Vec<String>>,
        properties: BTreeMap<String, Vec<String>>,
        #[serde(rename = "hadCover")]
        had_cover: bool,
        #[serde(rename = "coverMime")]
        cover_mime: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            rename = "beforePictures"
        )]
        before_pictures: Option<Vec<PictureBackupRef>>,
    },
    /// A pure `.lrc` sidecar edit (or a CUE track whose lyrics live only in its sidecar).
    #[serde(rename = "sidecarLrc")]
    SidecarLrc {
        path: String,
        #[serde(rename = "rawBase64")]
        raw_base64: Option<String>,
        #[serde(rename = "previewText")]
        preview_text: Option<String>,
    },
}

struct RecordedItem {
    track_id: i64,
    before: String,
    after: String,
    before_cover_file: Option<String>,
    backup_cover_files: Vec<String>,
}

struct EditBatchRow {
    id: i64,
    source: String,
    summary: String,
    created_at: String,
    undone_at: Option<String>,
}

struct EditItemRow {
    track_id: i64,
    before: String,
    after: String,
    before_cover_file: Option<String>,
}

pub use rv_core::normalize_tag_key;

pub fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
        return None;
    }
    if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

pub fn detect_id3v2_major_version(path: &Path) -> i32 {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "mp3" && ext != "dsf" && ext != "dff" {
        return 4;
    }
    let Ok(mut file) = open_regular_file(path) else {
        return 4;
    };
    let Ok(meta) = file.metadata() else {
        return 4;
    };
    if ext == "mp3" {
        let mut head = [0_u8; 10];
        let Ok(count) = file.read(&mut head) else {
            return 4;
        };
        if count >= 4 && &head[..3] == b"ID3" {
            return if head[3] == 3 { 3 } else { 4 };
        }
        return 4;
    }
    let tail_len = meta.len().min(64 * 1024);
    if tail_len < 10 {
        return 4;
    }
    if file
        .seek(SeekFrom::End(-i64::try_from(tail_len).unwrap_or(i64::MAX)))
        .is_err()
    {
        return 4;
    }
    let mut tail = vec![0_u8; usize::try_from(tail_len).unwrap_or(0)];
    let Ok(count) = file.read(&mut tail) else {
        return 4;
    };
    let slice = &tail[..count];
    if let Some(index) = find_last_slice(slice, b"ID3")
        && index + 3 < slice.len()
    {
        return if slice[index + 3] == 3 { 3 } else { 4 };
    }
    4
}

pub fn diff_property_maps(
    before: &BTreeMap<String, Vec<String>>,
    after: &BTreeMap<String, Vec<String>>,
) -> Vec<FieldDiff> {
    let mut keys = before
        .keys()
        .chain(after.keys())
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    let mut diffs = Vec::new();
    for key in keys {
        let before_values = before.get(&key).cloned().unwrap_or_default();
        let after_values = after.get(&key).cloned().unwrap_or_default();
        if before_values != after_values {
            diffs.push(FieldDiff {
                key,
                before: before_values,
                after: after_values,
            });
        }
    }
    diffs
}

pub async fn apply_track_edits(
    handle: &LibraryDatabase,
    request: &ApplyEditsRequest,
) -> Result<ApplyEditsResult, EditError> {
    apply_track_edits_with_progress(handle, request, None).await
}

/// Reports (processed, total) after each successful track edit, before the batch is journaled.
pub async fn apply_track_edits_with_progress(
    handle: &LibraryDatabase,
    request: &ApplyEditsRequest,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
) -> Result<ApplyEditsResult, EditError> {
    if request.edits.is_empty() {
        return Err(EditError::invalid_input(
            "Edit request must include at least one track",
        ));
    }
    // A UI edit stores no prose: history names it by its source, item count and the edited
    // title, localized when shown, so switching locale never leaves mixed-language rows.
    // An agent edit must say what it did.
    if request.source == EditSource::Agent
        && request
            .summary
            .trim_matches(is_ecmascript_whitespace)
            .is_empty()
    {
        return Err(EditError::invalid_input("Edit summary must not be empty"));
    }
    validate_field_values(&request.edits)?;

    let repo = LibraryRepository::new(handle.clone());
    let track_ids = request
        .edits
        .iter()
        .map(|edit| edit.track_id)
        .collect::<Vec<_>>();
    let undo_cover_dir = request.data_dir.join("undo-covers");
    let validated_details = {
        let (repo, dir, plans) = (repo.clone(), undo_cover_dir.clone(), request.edits.clone());
        edit_off_thread(move || {
            let details = repo.get_tracks(&track_ids)?;
            fs::create_dir_all(&dir).map_err(|error| {
                EditError::io(format!(
                    "Failed to create undo cover directory ({}): {error}",
                    path_to_string(&dir)
                ))
            })?;
            let detail_by_id = details
                .iter()
                .map(|detail| (detail.row.id, detail))
                .collect::<HashMap<_, _>>();
            let mut ordered = Vec::with_capacity(plans.len());
            for plan in &plans {
                let Some(&detail) = detail_by_id.get(&plan.track_id) else {
                    return Err(EditError::not_found(format!(
                        "Track {} not found",
                        plan.track_id
                    )));
                };
                validate_plan(detail, plan)?;
                ordered.push(detail.clone());
            }
            Ok(ordered)
        })
        .await?
    };
    let validated: Vec<(&TrackEditPlan, &TrackDetail)> =
        request.edits.iter().zip(&validated_details).collect();

    let lock_paths = validated
        .iter()
        .map(|(_, detail)| target_lock_path(detail))
        .collect::<Vec<_>>();
    let _guards = GLOBAL_WRITE_GATE.acquire_paths(lock_paths).await;

    let mut recorded = Vec::new();
    let mut updated_track_ids = Vec::new();
    let mut unsaved_warnings = Vec::new();
    let mut refreshed_rows = Vec::new();
    let mut cover_cache: Vec<(CoverEdit, Option<SharedPictures>)> = Vec::new();
    let undo_covers = UndoCoverFiles::new(undo_cover_dir);
    let taglib = request
        .taglib
        .clone()
        .unwrap_or_else(default_taglib_executor);
    let mut renamed_cue_sheets = Vec::new();
    let mut loop_error = None;

    let mut embedded_groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, (_, detail)) in validated.iter().enumerate() {
        if is_embedded_cue_row(&detail.row.path, detail.row.cue_path.as_deref())
            && detail.row.cue_track_no.is_some()
        {
            embedded_groups
                .entry(parallel_path_key(&detail.row.path))
                .or_default()
                .push(i);
        }
    }
    let mut processed_embedded_paths = HashSet::new();
    let mut completed_count = 0usize;

    let mut idx = 0usize;
    while idx < validated.len() {
        let (plan, detail) = validated[idx];
        if let Some(cue_path) = &detail.row.cue_path
            && detail.row.cue_track_no.is_some()
        {
            if is_embedded_cue_row(&detail.row.path, Some(cue_path.as_str())) {
                let path_key = parallel_path_key(&detail.row.path);
                if !processed_embedded_paths.insert(path_key.clone()) {
                    idx += 1;
                    continue;
                }
                let group_indices = &embedded_groups[&path_key];
                let group_items: Vec<(TrackEditPlan, TrackDetail)> = group_indices
                    .iter()
                    .map(|&i| (validated[i].0.clone(), validated[i].1.clone()))
                    .collect();
                let group_cover = group_items
                    .iter()
                    .rev()
                    .filter_map(|(p, _)| p.cover.as_ref())
                    .find(|c| !matches!(c, CoverEdit::Keep))
                    .cloned();
                let resolved_cover = match resolve_cover_cached(
                    &repo,
                    &mut cover_cache,
                    group_cover.as_ref(),
                    &taglib,
                )
                .await
                {
                    Ok(resolved) => resolved.cloned(),
                    Err(error) => {
                        loop_error = Some(error);
                        break;
                    }
                };
                let (undo_bg, taglib_bg) = (Arc::clone(&undo_covers), Arc::clone(&taglib));
                let step = edit_off_thread(move || {
                    apply_embedded_cue_group_sync(
                        &undo_bg,
                        &group_items,
                        resolved_cover.as_ref(),
                        &taglib_bg,
                    )
                })
                .await;
                match step {
                    Ok(applied) => {
                        if applied.replaced_cover {
                            let group_ids: HashSet<i64> =
                                applied.updated_track_ids.iter().copied().collect();
                            cover_cache.retain(|(c, _)| {
                                !matches!(c, CoverEdit::CopyFromTrack { source_track_id } if group_ids.contains(source_track_id))
                            });
                        }
                        if let Some(warn) = applied.unsaved_warning {
                            unsaved_warnings.push(warn);
                        }
                        refreshed_rows.extend(applied.refreshed_rows);
                        recorded.push(applied.recorded);
                        let group_len = applied.updated_track_ids.len();
                        updated_track_ids.extend(applied.updated_track_ids);
                        completed_count += group_len;
                        idx += 1;
                        if let Some(report) = &on_progress {
                            report(completed_count, validated.len());
                        }
                        continue;
                    }
                    Err(error) => {
                        loop_error = Some(error);
                        break;
                    }
                }
            }
            let step = apply_cue_edit(
                &mut recorded,
                &mut refreshed_rows,
                plan,
                detail,
                Arc::clone(&taglib),
            )
            .await;
            if let Err(error) = step {
                loop_error = Some(error);
                break;
            }
            renamed_cue_sheets.push(PathBuf::from(cue_path));
            updated_track_ids.push(detail.row.id);
            completed_count += 1;
            idx += 1;
            if let Some(report) = &on_progress {
                report(completed_count, validated.len());
            }
            continue;
        }

        // Batch maximal contiguous runs of distinct-path audio files with no intra-run
        // CopyFromTrack mutation dependency so TagLib reads/writes execute in parallel.
        let mut run_end = idx;
        let (mut run_paths, mut mutated_ids, mut copy_sources) =
            (HashSet::new(), HashSet::new(), HashSet::new());
        while run_end < validated.len() {
            let (p, d) = validated[run_end];
            let copy_src = match &p.cover {
                Some(CoverEdit::CopyFromTrack { source_track_id }) => Some(*source_track_id),
                _ => None,
            };
            let mutates = p
                .cover
                .as_ref()
                .is_some_and(|c| !matches!(c, CoverEdit::Keep));
            if (d.row.cue_path.is_some() && d.row.cue_track_no.is_some())
                || !run_paths.insert(parallel_path_key(&d.row.path))
                || copy_src.is_some_and(|src| mutated_ids.contains(&src))
                || (mutates && copy_sources.contains(&d.row.id))
            {
                break;
            }
            if let Some(src) = copy_src {
                copy_sources.insert(src);
            }
            if mutates {
                mutated_ids.insert(d.row.id);
            }
            run_end += 1;
        }

        let mut run_jobs = Vec::with_capacity(run_end - idx);
        let mut resolve_err = None;
        for &(p, d) in &validated[idx..run_end] {
            match resolve_cover_cached(&repo, &mut cover_cache, p.cover.as_ref(), &taglib).await {
                Ok(resolved) => run_jobs.push((p.clone(), d.clone(), resolved.cloned())),
                Err(error) => {
                    resolve_err = Some(error);
                    break;
                }
            }
        }

        let outcomes = if !run_jobs.is_empty() {
            let (undo_bg, taglib_bg, progress_cb) = (
                Arc::clone(&undo_covers),
                Arc::clone(&taglib),
                on_progress.clone(),
            );
            let (total_all, base_done) = (validated.len(), completed_count);
            edit_off_thread(move || {
                let workers = parallel_io_workers(run_jobs.len());
                Ok(run_parallel_indexed(
                    workers,
                    run_jobs,
                    |(plan, detail, resolved_cover)| {
                        apply_file_edit_sync(
                            &undo_bg,
                            &plan,
                            &detail,
                            resolved_cover.as_ref(),
                            &taglib_bg,
                        )
                    },
                    |done| {
                        if let Some(report) = &progress_cb {
                            report(base_done + done, total_all);
                        }
                    },
                ))
            })
            .await?
        } else {
            Vec::new()
        };

        let mut failed_in_run = None;
        for (offset, res) in outcomes.into_iter().enumerate() {
            let Some(res) = res else {
                continue;
            };
            let track_id = validated[idx + offset].1.row.id;
            match res {
                Ok(applied) => {
                    if applied.replaced_cover {
                        cover_cache.retain(|(c, _)| {
                            !matches!(c, CoverEdit::CopyFromTrack { source_track_id } if *source_track_id == track_id)
                        });
                    }
                    if let Some(warn) = applied.unsaved_warning {
                        unsaved_warnings.push(warn);
                    }
                    refreshed_rows.push(applied.refreshed_row);
                    recorded.push(applied.recorded);
                    updated_track_ids.push(track_id);
                    completed_count += 1;
                }
                Err(error) if failed_in_run.is_none() => failed_in_run = Some(error),
                Err(_) => {}
            }
        }
        if let Some(error) = failed_in_run.or(resolve_err) {
            loop_error = Some(error);
            break;
        }
        idx = run_end;
    }
    // Make the atomic CUE replacements durable before the database records them (audio
    // files are edited in place, which creates no directory entry).
    sync_parent_dirs_off_thread(renamed_cue_sheets).await;

    let committed = {
        let (handle, source, summary) = (handle.clone(), request.source, request.summary.clone());
        edit_off_thread(move || {
            let committed = record_edits(&handle, refreshed_rows, source, &summary, &recorded);
            if committed.is_err() {
                retire_cover_files(&recorded);
            }
            committed
        })
        .await
    };
    let batch_id = match committed {
        Ok(batch_id) => batch_id,
        Err(error) => return Err(loop_error.unwrap_or(error)),
    };
    if let Some(mut error) = loop_error {
        if let Some(batch_id) = batch_id {
            error.partial = Some(PartialEditCommit::Apply {
                batch_id,
                updated_track_ids,
                unsaved_warnings,
            });
        }
        return Err(error);
    }
    let Some(batch_id) = batch_id else {
        return Err(EditError::io("Edit batch recorded no items"));
    };
    Ok(ApplyEditsResult {
        batch_id,
        updated_track_ids,
        unsaved_warnings,
    })
}

/// Applies one track's planned lyrics write (embedded tags and/or a sidecar `.lrc`) under the
/// same per-path write gate and undo journal as every other metadata edit. Returns the batch id.
///
/// `_data_dir` is part of the edit API for symmetry with [`apply_track_edits`]; a lyrics edit
/// stores no cover backups, so it is unused.
pub(crate) async fn apply_single_track_lyrics_edit(
    handle: &LibraryDatabase,
    _data_dir: &Path,
    track_id: i64,
    embedded_fields: &BTreeMap<String, FieldAction>,
    sidecar_path: Option<&Path>,
    sidecar_op: &SidecarWriteOp,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<i64, EditError> {
    if embedded_fields.is_empty() && matches!(sidecar_op, SidecarWriteOp::Unchanged) {
        return Err(EditError::invalid_input("Lyrics edit includes no changes"));
    }
    if !embedded_fields.is_empty() {
        let plan = TrackEditPlan {
            track_id,
            fields: embedded_fields.clone(),
            cover: None,
        };
        validate_field_values(std::slice::from_ref(&plan))?;
    }
    let detail = {
        let repo = LibraryRepository::new(handle.clone());
        edit_off_thread(move || Ok(repo.get_tracks(&[track_id])?)).await?
    }
    .into_iter()
    .next()
    .ok_or_else(|| EditError::not_found(format!("Track {track_id} not found")))?;
    if !embedded_fields.is_empty()
        && detail.row.cue_path.is_some()
        && detail.row.cue_track_no.is_some()
    {
        return Err(EditError::unsupported(
            "CUE tracks do not have embedded lyrics",
        ));
    }
    let sidecar_target = if matches!(sidecar_op, SidecarWriteOp::Unchanged) {
        None
    } else {
        Some(
            sidecar_path
                .map(Path::to_path_buf)
                .ok_or_else(|| EditError::invalid_input("Missing sidecar .lrc path"))?,
        )
    };

    let mut lock_paths = Vec::new();
    if !embedded_fields.is_empty() {
        lock_paths.push(PathBuf::from(&detail.row.path));
    }
    if let Some(path) = &sidecar_target {
        lock_paths.push(path.clone());
    }
    let _guards = GLOBAL_WRITE_GATE.acquire_paths(lock_paths).await;

    let before_sidecar = match &sidecar_target {
        Some(path) => {
            let path = path.clone();
            edit_off_thread(move || {
                read_sidecar_lrc_bytes(&path).map_err(|error| EditError::io(error.message))
            })
            .await?
        }
        None => None,
    };
    let before_sidecar_snapshot = sidecar_target
        .as_deref()
        .map(|path| sidecar_before_snapshot(path, before_sidecar.as_deref()));

    let mut recorded = Vec::new();
    let mut refreshed_rows = Vec::new();
    let mut modified_sidecar = None;

    if !embedded_fields.is_empty() {
        let path = PathBuf::from(&detail.row.path);
        let (before_meta, id3v2_version) = {
            let path = path.clone();
            let taglib = Arc::clone(&taglib);
            edit_off_thread(move || {
                let meta = taglib.read_metadata(&path).map_err(map_taglib_error)?;
                Ok((meta, detect_id3v2_major_version(&path)))
            })
            .await?
        };
        let before_had_cover = !before_meta.pictures.is_empty();
        let before_mime = before_meta
            .pictures
            .first()
            .map(|picture| picture.mime_type.clone());
        let next_properties = compute_next_properties(&before_meta.properties, embedded_fields);
        let outcome =
            write_file_in_place(&path, &next_properties, None, id3v2_version, taglib).await?;
        if !outcome.unsaved_fields.is_empty() {
            return Err(EditError::io(format!(
                "Unable to save lyrics fields: {}",
                outcome.unsaved_fields.join(", ")
            )));
        }
        refreshed_rows.push(build_updated_track_row(
            &detail,
            &path,
            &outcome.after_meta,
            outcome.file_size,
            outcome.mtime,
        ));
        let after_had_cover = !outcome.after_meta.pictures.is_empty();
        let after_mime = outcome
            .after_meta
            .pictures
            .first()
            .map(|picture| picture.mime_type.clone());
        let after_sidecar_snapshot = if let (Some(target), op) = (&sidecar_target, sidecar_op) {
            apply_sidecar_op(target, op).await?;
            modified_sidecar = Some(target.clone());
            sidecar_after_snapshot(target, op)
        } else {
            None
        };
        recorded.push(RecordedItem {
            track_id,
            before: serde_json::to_string(&TrackSnapshot::File {
                path: detail.row.path.clone(),
                properties: before_meta.properties,
                had_cover: before_had_cover,
                cover_mime: before_mime,
                before_pictures: None,
                sidecar_lrc: before_sidecar_snapshot,
            })
            .map_err(|error| EditError::io(error.to_string()))?,
            after: serde_json::to_string(&TrackSnapshot::File {
                path: detail.row.path.clone(),
                properties: outcome.after_meta.properties,
                had_cover: after_had_cover,
                cover_mime: after_mime,
                before_pictures: None,
                sidecar_lrc: after_sidecar_snapshot,
            })
            .map_err(|error| EditError::io(error.to_string()))?,
            before_cover_file: None,
            backup_cover_files: Vec::new(),
        });
    } else if let Some(target) = &sidecar_target {
        apply_sidecar_op(target, sidecar_op).await?;
        modified_sidecar = Some(target.clone());
        let after = sidecar_after_snapshot(target, sidecar_op);
        recorded.push(RecordedItem {
            track_id,
            before: serde_json::to_string(&TrackSnapshot::SidecarLrc {
                path: path_to_string(target),
                raw_base64: before_sidecar_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.raw_base64.clone()),
                preview_text: before_sidecar_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.preview_text.clone()),
            })
            .map_err(|error| EditError::io(error.to_string()))?,
            after: serde_json::to_string(&TrackSnapshot::SidecarLrc {
                path: path_to_string(target),
                raw_base64: after
                    .as_ref()
                    .and_then(|snapshot| snapshot.raw_base64.clone()),
                preview_text: after
                    .as_ref()
                    .and_then(|snapshot| snapshot.preview_text.clone()),
            })
            .map_err(|error| EditError::io(error.to_string()))?,
            before_cover_file: None,
            backup_cover_files: Vec::new(),
        });
    }

    if let Some(path) = modified_sidecar {
        sync_parent_dirs_off_thread(vec![path]).await;
    }
    let committed = {
        let handle = handle.clone();
        edit_off_thread(move || {
            record_edits(&handle, refreshed_rows, EditSource::UiSingle, "", &recorded)
        })
        .await?
    };
    committed.ok_or_else(|| EditError::io("Lyrics edit recorded no items"))
}

async fn apply_sidecar_op(path: &Path, op: &SidecarWriteOp) -> Result<(), EditError> {
    if matches!(op, SidecarWriteOp::Unchanged) {
        return Ok(());
    }
    let path = path.to_path_buf();
    let op = op.clone();
    edit_off_thread(move || {
        let bytes = match &op {
            SidecarWriteOp::Unchanged => return Ok(()),
            SidecarWriteOp::Write(text) => Some(text.as_bytes()),
            SidecarWriteOp::Delete => None,
        };
        write_sidecar_lrc_atomic(&path, bytes).map_err(|error| EditError::io(error.message))
    })
    .await
}

fn sidecar_before_snapshot(path: &Path, bytes: Option<&[u8]>) -> SidecarLrcSnapshot {
    SidecarLrcSnapshot {
        path: path_to_string(path),
        raw_base64: bytes.map(|bytes| STANDARD.encode(bytes)),
        preview_text: bytes.and_then(|bytes| decode_lyrics_bytes(bytes).ok()),
    }
}

fn sidecar_after_snapshot(path: &Path, op: &SidecarWriteOp) -> Option<SidecarLrcSnapshot> {
    match op {
        SidecarWriteOp::Unchanged => None,
        SidecarWriteOp::Write(text) => Some(SidecarLrcSnapshot {
            path: path_to_string(path),
            raw_base64: Some(STANDARD.encode(text.as_bytes())),
            preview_text: Some(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned()),
        }),
        SidecarWriteOp::Delete => Some(SidecarLrcSnapshot {
            path: path_to_string(path),
            raw_base64: None,
            preview_text: None,
        }),
    }
}

/// Target artwork resolved once per edit request and shared by every track it is written to:
/// each write borrows this buffer on the blocking pool instead of copying it.
type SharedPictures = Arc<[TaglibPictureInput]>;

async fn resolve_cover_cached<'a>(
    repo: &LibraryRepository,
    cache: &'a mut Vec<(CoverEdit, Option<SharedPictures>)>,
    cover_edit: Option<&CoverEdit>,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<Option<&'a SharedPictures>, EditError> {
    let Some(cover_edit) = cover_edit else {
        return Ok(None);
    };
    if matches!(cover_edit, CoverEdit::Keep) {
        return Ok(None);
    }
    if let Some(pos) = cache.iter().position(|(cached, _)| cached == cover_edit) {
        return Ok(cache[pos].1.as_ref());
    }
    let resolved = resolve_target_cover(repo, Some(cover_edit), Arc::clone(taglib))
        .await?
        .map(SharedPictures::from);
    cache.push((cover_edit.clone(), resolved));
    Ok(cache.last().and_then(|(_, resolved)| resolved.as_ref()))
}

/// Undo backups of the artwork an edit replaces, written once per distinct image per edit
/// batch: an album whose tracks share a cover gets one backup file, which every track's undo
/// item references. Batches never share files, so undoing one batch cannot remove another's.
/// Reference-counted so parallel writers can safely share a backup and release on failure
/// without deleting a file another track still references.
struct UndoCoverFiles {
    dir: PathBuf,
    by_hash: std::sync::Mutex<HashMap<String, (String, usize)>>,
}

impl UndoCoverFiles {
    fn new(dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            dir,
            by_hash: std::sync::Mutex::new(HashMap::new()),
        })
    }

    /// Acquires a reference-counted backup file for `bytes`. Blocking I/O.
    fn backup(&self, bytes: &[u8]) -> Result<String, EditError> {
        let hash = cover_hash(bytes);
        let mut by_hash = self
            .by_hash
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some((existing, refs)) = by_hash.get_mut(&hash) {
            *refs += 1;
            return Ok(existing.clone());
        }
        let path = self.dir.join(format!("undo-{}.bin", Uuid::new_v4()));
        fs::write(&path, bytes)
            .map_err(|error| EditError::io(format!("Failed to store undo cover: {error}")))?;
        #[cfg(test)]
        crate::support::test_counters::undo_cover_written(&self.dir);
        let path = path_to_string(&path);
        by_hash.insert(hash, (path.clone(), 1));
        Ok(path)
    }

    /// Releases one item's reference to `path`, deleting the file only when no active or
    /// committed item in this batch still references it.
    fn release(&self, path: &str) {
        let remove_from_disk = {
            let mut by_hash = self
                .by_hash
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut dead_key = None;
            for (hash, (existing, refs)) in by_hash.iter_mut() {
                if existing == path {
                    *refs = refs.saturating_sub(1);
                    if *refs == 0 {
                        dead_key = Some(hash.clone());
                    }
                    break;
                }
            }
            if let Some(key) = dead_key {
                by_hash.remove(&key);
                true
            } else {
                false
            }
        };
        if remove_from_disk {
            let _ = fs::remove_file(path);
        }
    }
}

/// Runs synchronous SQLite or filesystem work of an edit on the blocking pool.
async fn edit_off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, EditError> + Send + 'static,
) -> Result<T, EditError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| EditError::io(format!("Edit worker failed: {error}")))?
}

/// Refreshes the edited rows and records the undo batch. Blocking.
fn record_edits(
    handle: &LibraryDatabase,
    refreshed_rows: Vec<NewTrack>,
    source: EditSource,
    summary: &str,
    recorded: &[RecordedItem],
) -> Result<Option<i64>, EditError> {
    if !refreshed_rows.is_empty() {
        let deduped = dedup_refreshed_rows(refreshed_rows);
        let repo = LibraryRepository::new(handle.clone());
        repo.upsert_tracks(&deduped)?;
        prune_obsolete_embedded_cue_keys(&repo, &deduped)?;
    }
    if recorded.is_empty() {
        return Ok(None);
    }
    insert_batch(handle, source, summary, recorded).map(Some)
}

fn prune_obsolete_embedded_cue_keys(
    repo: &LibraryRepository,
    refreshed: &[NewTrack],
) -> Result<(), EditError> {
    let mut keep_by_path: HashMap<&str, HashSet<&str>> = HashMap::new();
    for row in refreshed {
        if is_embedded_cue_row(&row.path, row.cue_path.as_deref()) {
            keep_by_path
                .entry(row.path.as_str())
                .or_default()
                .insert(row.track_key.as_str());
        }
    }
    for (path, keep_keys) in keep_by_path {
        let existing = repo.list_embedded_cue_track_keys(path)?;
        let obsolete: Vec<String> = existing
            .into_iter()
            .filter(|key| !keep_keys.contains(key.as_str()))
            .collect();
        if !obsolete.is_empty() {
            repo.remove_tracks_by_keys(&obsolete)?;
        }
    }
    Ok(())
}

fn dedup_refreshed_rows(rows: Vec<NewTrack>) -> Vec<NewTrack> {
    if rows.len() <= 1 {
        return rows;
    }
    let mut last_idx = HashMap::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        last_idx.insert(row.track_key.clone(), idx);
    }
    rows.into_iter()
        .enumerate()
        .filter_map(|(idx, row)| (last_idx.get(&row.track_key) == Some(&idx)).then_some(row))
        .collect()
}

fn retire_cover_files(recorded: &[RecordedItem]) {
    let mut paths = BTreeSet::new();
    for item in recorded {
        if let Some(cover_file) = &item.before_cover_file {
            paths.insert(cover_file.as_str());
        }
        for file in &item.backup_cover_files {
            paths.insert(file.as_str());
        }
    }
    for cover_file in paths {
        let _ = fs::remove_file(cover_file);
    }
}

pub fn get_edit_batch_diff(
    handle: &LibraryDatabase,
    batch_id: i64,
) -> Result<EditBatchDiff, EditError> {
    let batch = load_batch(handle, batch_id)?;
    let items = load_items(handle, batch_id, false)?;
    let mut diff_items = Vec::new();
    for row in items {
        let before = parse_snapshot(&row.before)?;
        let after = parse_snapshot(&row.after)?;
        let cover_changed = match &before {
            TrackSnapshot::File {
                had_cover,
                before_pictures,
                ..
            }
            | TrackSnapshot::EmbeddedCue {
                had_cover,
                before_pictures,
                ..
            } => snapshot_cover_changed(
                *had_cover,
                row.before_cover_file.as_deref(),
                before_pictures.as_deref(),
                &after,
            ),
            _ => false,
        };
        let path = match &before {
            TrackSnapshot::File { path, .. }
            | TrackSnapshot::EmbeddedCue { path, .. }
            | TrackSnapshot::SidecarLrc { path, .. } => path.clone(),
            TrackSnapshot::Cue { cue_path, .. } => cue_path.clone(),
        };
        let before_props = snapshot_properties(&before);
        let after_props = snapshot_properties(&after);
        diff_items.push(EditBatchDiffItem {
            track_id: row.track_id,
            path,
            diffs: diff_property_maps(&before_props, &after_props),
            cover_changed,
            title: edited_title(&before_props, &after_props),
        });
    }
    Ok(EditBatchDiff {
        batch_id: batch.id,
        source: parse_edit_source(&batch.source)?,
        summary: batch.summary,
        created_at: batch.created_at,
        undone_at: batch.undone_at,
        items: diff_items,
    })
}

pub async fn undo_edit_batch(
    handle: &LibraryDatabase,
    batch_id: i64,
) -> Result<UndoBatchResult, EditError> {
    undo_edit_batch_inner(handle, batch_id, None, None).await
}

/// Reports (processed, total) after each successful restore. The journal supplies the paths.
pub async fn undo_edit_batch_with_progress(
    handle: &LibraryDatabase,
    batch_id: i64,
    _data_dir: &Path,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<UndoBatchResult, EditError> {
    undo_edit_batch_inner(handle, batch_id, on_progress, taglib).await
}

async fn undo_edit_batch_inner(
    handle: &LibraryDatabase,
    batch_id: i64,
    on_progress: Option<Arc<dyn Fn(usize, usize) + Send + Sync>>,
    taglib: Option<Arc<dyn TaglibExecutor>>,
) -> Result<UndoBatchResult, EditError> {
    let taglib = taglib.unwrap_or_else(default_taglib_executor);
    let already_undone =
        move || EditError::already_undone(format!("Edit batch {batch_id} has already been undone"));
    let items = {
        let handle = handle.clone();
        edit_off_thread(move || {
            if load_batch(&handle, batch_id)?.undone_at.is_some() {
                return Err(already_undone());
            }
            load_items(&handle, batch_id, true)
        })
        .await?
    };
    let lock_paths = items
        .iter()
        .filter_map(|row| parse_snapshot(&row.before).ok())
        .flat_map(|snapshot| match snapshot {
            TrackSnapshot::File {
                path, sidecar_lrc, ..
            } => {
                let mut paths = vec![PathBuf::from(path)];
                if let Some(sidecar) = sidecar_lrc {
                    paths.push(PathBuf::from(sidecar.path));
                }
                paths
            }
            TrackSnapshot::Cue { cue_path, .. } => vec![PathBuf::from(cue_path)],
            TrackSnapshot::EmbeddedCue { path, .. } | TrackSnapshot::SidecarLrc { path, .. } => {
                vec![PathBuf::from(path)]
            }
        })
        .collect::<Vec<_>>();
    let _guards = GLOBAL_WRITE_GATE.acquire_paths(lock_paths).await;
    let details_by_id: HashMap<i64, TrackDetail> = {
        let handle = handle.clone();
        let item_track_ids: Vec<i64> = items.iter().map(|row| row.track_id).collect();
        edit_off_thread(move || {
            if load_batch(&handle, batch_id)?.undone_at.is_some() {
                return Err(already_undone());
            }
            Ok(LibraryRepository::new(handle)
                .get_tracks(&item_track_ids)?
                .into_iter()
                .map(|detail| (detail.row.id, detail))
                .collect())
        })
        .await?
    };
    let mut restored_track_ids = Vec::new();
    let mut retired_cover_files = BTreeSet::new();
    let mut all_refreshed_rows = Vec::with_capacity(items.len());
    let mut replaced_paths = Vec::with_capacity(items.len());
    let mut loop_error = None;
    let cover_read_cache = Arc::new(std::sync::Mutex::new(HashMap::<String, Arc<Vec<u8>>>::new()));
    let mut idx = 0usize;
    while idx < items.len() {
        // Parse consecutive distinct-path pure-file snapshots without sidecars, then run the
        // blocking filesystem precheck off the Tokio worker pool before parallel restore.
        let mut candidates = Vec::new();
        let mut run_paths = HashSet::new();
        for row in &items[idx..] {
            let Ok(before) = parse_snapshot(&row.before) else {
                break;
            };
            let TrackSnapshot::File {
                ref path,
                ref sidecar_lrc,
                ..
            } = before
            else {
                break;
            };
            let Ok(after) = parse_snapshot(&row.after) else {
                break;
            };
            if sidecar_lrc.is_some() || !run_paths.insert(parallel_path_key(path)) {
                break;
            }
            candidates.push((
                row.track_id,
                before,
                after,
                row.before_cover_file.clone(),
                details_by_id.get(&row.track_id).cloned(),
            ));
        }

        let parsed_run = if candidates.len() >= 2 {
            edit_off_thread(move || {
                let valid_len = candidates
                    .iter()
                    .take_while(|(_, before, after, before_cover_file, _)| {
                        let TrackSnapshot::File {
                            path,
                            had_cover,
                            before_pictures,
                            ..
                        } = before
                        else {
                            return false;
                        };
                        undo_file_precheck(
                            path,
                            *had_cover,
                            before_pictures.as_deref(),
                            before_cover_file.as_deref(),
                            after,
                        )
                    })
                    .count();
                candidates.truncate(valid_len);
                Ok(candidates)
            })
            .await?
        } else {
            Vec::new()
        };

        if parsed_run.len() >= 2 {
            let run_len = parsed_run.len();
            let (taglib_bg, cache_bg, progress_cb) = (
                Arc::clone(&taglib),
                Arc::clone(&cover_read_cache),
                on_progress.clone(),
            );
            let (total_all, base_done) = (items.len(), idx);
            let outcomes = edit_off_thread(move || {
                let workers = parallel_io_workers(run_len);
                Ok(run_parallel_indexed(
                    workers,
                    parsed_run,
                    |(track_id, before, after, before_cover_file, detail)| {
                        let TrackSnapshot::File {
                            path,
                            properties,
                            had_cover,
                            cover_mime,
                            before_pictures,
                            ..
                        } = before
                        else {
                            unreachable!("filtered to TrackSnapshot::File");
                        };
                        let refreshed = restore_file_snapshot_sync(
                            FileRestore {
                                path: &path,
                                properties: &properties,
                                had_cover,
                                cover_mime: cover_mime.as_deref(),
                                before_pictures: before_pictures.as_deref(),
                                before_cover_file: before_cover_file.as_deref(),
                                after: &after,
                            },
                            detail.as_ref(),
                            &taglib_bg,
                            Some(&cache_bg),
                        )?;
                        Ok((
                            track_id,
                            path,
                            before_cover_file,
                            before_pictures,
                            refreshed,
                        ))
                    },
                    |done| {
                        if let Some(report) = &progress_cb {
                            report(base_done + done, total_all);
                        }
                    },
                ))
            })
            .await?;

            let mut failed_in_run = None;
            for res in outcomes.into_iter().flatten() {
                match res {
                    Ok((track_id, path, before_cover_file, before_pictures, refreshed)) => {
                        if let Some(row) = refreshed {
                            all_refreshed_rows.push(row);
                        }
                        collect_retired_covers(
                            &mut retired_cover_files,
                            before_cover_file.as_deref(),
                            before_pictures.as_deref(),
                        );
                        replaced_paths.push(PathBuf::from(path));
                        restored_track_ids.push(track_id);
                    }
                    Err(error) if failed_in_run.is_none() => failed_in_run = Some(error),
                    Err(_) => {}
                }
            }
            if let Some(error) = failed_in_run {
                loop_error = Some(error);
                break;
            }
            idx += run_len;
            continue;
        }

        let row = &items[idx];
        let step = async {
            let before = parse_snapshot(&row.before)?;
            let after = parse_snapshot(&row.after)?;
            let detail = details_by_id.get(&row.track_id);
            match before {
                TrackSnapshot::Cue {
                    cue_path,
                    raw_base64,
                    ..
                } => {
                    restore_cue_bytes(
                        &cue_path,
                        &raw_base64,
                        &mut all_refreshed_rows,
                        Arc::clone(&taglib),
                    )
                    .await?;
                    replaced_paths.push(PathBuf::from(cue_path));
                }
                TrackSnapshot::EmbeddedCue {
                    path,
                    prior_cuesheet,
                    had_cover,
                    cover_mime,
                    before_pictures,
                    ..
                } => {
                    restore_embedded_cue_snapshot(
                        EmbeddedCueRestore {
                            path: &path,
                            prior_cuesheet: prior_cuesheet.as_deref(),
                            had_cover,
                            cover_mime: cover_mime.as_deref(),
                            before_pictures: before_pictures.as_deref(),
                            before_cover_file: row.before_cover_file.as_deref(),
                            after: &after,
                        },
                        detail,
                        &mut all_refreshed_rows,
                        Arc::clone(&taglib),
                    )
                    .await?;
                    collect_retired_covers(
                        &mut retired_cover_files,
                        row.before_cover_file.as_deref(),
                        before_pictures.as_deref(),
                    );
                    replaced_paths.push(PathBuf::from(path));
                }
                TrackSnapshot::File {
                    path,
                    properties,
                    had_cover,
                    cover_mime,
                    before_pictures,
                    sidecar_lrc,
                } => {
                    restore_file_snapshot(
                        FileRestore {
                            path: &path,
                            properties: &properties,
                            had_cover,
                            cover_mime: cover_mime.as_deref(),
                            before_pictures: before_pictures.as_deref(),
                            before_cover_file: row.before_cover_file.as_deref(),
                            after: &after,
                        },
                        detail,
                        &mut all_refreshed_rows,
                        Arc::clone(&taglib),
                    )
                    .await?;
                    collect_retired_covers(
                        &mut retired_cover_files,
                        row.before_cover_file.as_deref(),
                        before_pictures.as_deref(),
                    );
                    if let Some(sidecar) = &sidecar_lrc {
                        restore_sidecar(&sidecar.path, sidecar.raw_base64.as_deref()).await?;
                        replaced_paths.push(PathBuf::from(&sidecar.path));
                    }
                    replaced_paths.push(PathBuf::from(path));
                }
                TrackSnapshot::SidecarLrc {
                    path, raw_base64, ..
                } => {
                    restore_sidecar(&path, raw_base64.as_deref()).await?;
                    replaced_paths.push(PathBuf::from(path));
                }
            }
            restored_track_ids.push(row.track_id);
            Ok::<(), EditError>(())
        }
        .await;
        if let Err(error) = step {
            loop_error = Some(error);
            break;
        }
        idx += 1;
        if let Some(report) = &on_progress {
            report(idx, items.len());
        }
    }
    // Every restore is an atomic rename; make them durable before the database records them.
    sync_parent_dirs_off_thread(replaced_paths).await;
    // Keep completed restores indexed in one batched transaction, even if a later item fails;
    // only a fully restored batch is marked undone and has its cover backups removed.
    let loop_failed = loop_error.is_some();
    let finished = {
        let handle = handle.clone();
        edit_off_thread(move || {
            if !all_refreshed_rows.is_empty() {
                let deduped = dedup_refreshed_rows(all_refreshed_rows);
                let repo = LibraryRepository::new(handle.clone());
                repo.upsert_tracks(&deduped)?;
                prune_obsolete_embedded_cue_keys(&repo, &deduped)?;
            }
            if loop_failed {
                return Ok(());
            }
            let changes = handle.with_transaction(|tx| {
                Ok(tx
                    .prepare_cached(
                        r#"UPDATE "edit_batches" SET "undone_at" = ?1 WHERE "id" = ?2 AND "undone_at" IS NULL"#,
                    )?
                    .execute((now_iso(), batch_id))?)
            })?;
            if changes != 1 {
                return Err(already_undone());
            }
            for cover_file in retired_cover_files {
                let _ = fs::remove_file(cover_file);
            }
            Ok(())
        })
        .await
    };
    if let Some(mut error) = loop_error {
        if finished.is_ok() && !restored_track_ids.is_empty() {
            error.partial = Some(PartialEditCommit::Undo {
                batch_id,
                restored_track_ids,
            });
        }
        return Err(error);
    }
    finished?;
    Ok(UndoBatchResult {
        batch_id,
        restored_track_ids,
    })
}

/// [`TagValuePolicy::Raw`] for every value an edit sets, so no caller (UI, RPC, agent
/// tools) can write what the tag editors reject. Undo restores skip this: they put back
/// whatever the file held before.
fn validate_field_values(edits: &[TrackEditPlan]) -> Result<(), EditError> {
    for plan in edits {
        for (raw_key, action) in &plan.fields {
            let FieldAction::Set { values } = action else {
                continue;
            };
            let key = normalize_tag_key(raw_key);
            for value in values {
                validate_tag_value(&key, value, TagValuePolicy::Raw).map_err(|error| {
                    EditError::invalid_input(format!("Track {} {key}: {error}", plan.track_id))
                })?;
            }
        }
    }
    Ok(())
}

fn validate_plan(detail: &TrackDetail, plan: &TrackEditPlan) -> Result<(), EditError> {
    if !detail.row.writable
        || matches!(
            detail.row.container.as_str(),
            "shorten" | "sacd-iso" | "dsdiff"
        )
        || VirtualSubtrackLocator::from_track_key(&detail.track_key).is_some()
    {
        return Err(EditError::unsupported(format!(
            "Container {} does not support tag writing",
            detail.row.container
        )));
    }
    if let Some(cue_path) = &detail.row.cue_path
        && !is_embedded_cue_row(&detail.row.path, Some(cue_path.as_str()))
    {
        let path = Path::new(cue_path);
        if !path.exists() {
            return Err(EditError::io(format!(
                "Backing CUE file does not exist: {cue_path}"
            )));
        }
        ensure_writable(path, true)?;
        if let Some(cover) = &plan.cover
            && !matches!(cover, CoverEdit::Keep)
        {
            return Err(EditError::unsupported(
                "CUE sheets do not support embedded cover artwork edits",
            ));
        }
        return Ok(());
    }
    let path = Path::new(&detail.row.path);
    if detail.row.missing || !path.exists() {
        return Err(EditError::io(format!(
            "Audio file does not exist on disk: {}",
            detail.row.path
        )));
    }
    ensure_writable(path, false)
}

fn ensure_writable(path: &Path, cue: bool) -> Result<(), EditError> {
    match open_regular_file_with(path, OpenOptions::new().read(true).write(true)) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            if cue {
                Err(EditError::permission(format!(
                    "CUE file is not writable ({}): {error}",
                    path_to_string(path)
                )))
            } else {
                Err(EditError::permission(format!(
                    "Audio file is read-only ({}): {error}",
                    path_to_string(path)
                )))
            }
        }
        Err(error) => Err(EditError::io(format!(
            "Cannot access file ({}): {error}",
            path_to_string(path)
        ))),
    }
}

pub(crate) fn target_lock_path(detail: &TrackDetail) -> PathBuf {
    PathBuf::from(detail.row.cue_path.as_deref().unwrap_or(&detail.row.path))
}

#[cfg(any(windows, test))]
pub(crate) fn edit_lock_path(path: PathBuf, fold_case: bool) -> PathBuf {
    match path
        .to_str()
        .map(crate::support::ordinary_windows_path_text)
    {
        Some(ordinary) if fold_case => ordinary.to_lowercase().into(),
        Some(std::borrow::Cow::Owned(ordinary)) => ordinary.into(),
        _ if fold_case => path.as_os_str().to_ascii_lowercase().into(),
        _ => path,
    }
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The sheet parsed from a staged CUE file, as it reads once renamed over `cue_path`.
///
/// The staged file is a sibling of `cue_path` holding the same bytes, so its FILE references
/// resolve identically and only the sheet's own path differs. Parsing the renamed file again
/// would repeat the TagLib read (and cover hash) of every backing audio file.
fn renamed_cue_sheet(mut staged: CueSheet, cue_path: &Path) -> Result<CueSheet, CueError> {
    staged.cue_path = path_to_string(&validate_cue_file_path(cue_path)?);
    Ok(staged)
}

async fn stage_and_publish_cue(
    cue_path: &str,
    tmp_prefix: &str,
    bytes: Vec<u8>,
    allow_missing_target: bool,
    wrap_all_as_io: bool,
    err_prefix: &str,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<CueSheet, EditError> {
    let wrap = |error: EditError| {
        if wrap_all_as_io || error.code == EditErrorCode::Io {
            EditError::io(format!("{err_prefix} ({cue_path}): {}", error.message))
        } else {
            error
        }
    };
    let cue_owned = cue_path.to_owned();
    let prefix_owned = tmp_prefix.to_owned();
    let tmp_guard = edit_off_thread(move || {
        let tmp_guard = TempFileGuard::new(Path::new(&cue_owned).with_file_name(format!(
            "{prefix_owned}-{}-{}.cue",
            std::process::id(),
            Uuid::new_v4()
        )));
        fs::write(&tmp_guard.path, &bytes).map_err(|e| EditError::io(e.to_string()))?;
        Ok(tmp_guard)
    })
    .await
    .map_err(wrap)?;
    let staged_sheet = match parse_cue_sheet_with_taglib(&tmp_guard.path, taglib)
        .await
        .map_err(map_cue_error)
    {
        Ok(sheet) => sheet,
        Err(error) => {
            let _ = edit_off_thread(move || {
                drop(tmp_guard);
                Ok(())
            })
            .await;
            return Err(wrap(error));
        }
    };
    let cue_owned = cue_path.to_owned();
    edit_off_thread(move || {
        let mut tmp_guard = tmp_guard;
        sync_regular_file(&tmp_guard.path).map_err(|e| EditError::io(e.to_string()))?;
        match fs::metadata(&cue_owned) {
            Ok(meta) => fs::set_permissions(&tmp_guard.path, meta.permissions())
                .map_err(|e| EditError::io(e.to_string()))?,
            Err(e) if allow_missing_target && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(EditError::io(e.to_string())),
        }
        fs::rename(&tmp_guard.path, &cue_owned).map_err(|e| EditError::io(e.to_string()))?;
        tmp_guard.disarm();
        renamed_cue_sheet(staged_sheet, Path::new(&cue_owned)).map_err(map_cue_error)
    })
    .await
    .map_err(wrap)
}

async fn apply_cue_edit(
    recorded: &mut Vec<RecordedItem>,
    refreshed_rows: &mut Vec<NewTrack>,
    plan: &TrackEditPlan,
    detail: &TrackDetail,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(), EditError> {
    let cue_path = detail.row.cue_path.clone().unwrap_or_default();
    let cue_track_no = detail.row.cue_track_no.unwrap_or(0);
    let patch = build_cue_patch(&plan.fields);
    let (before_bytes, next_text) = {
        let cue_path = cue_path.clone();
        edit_off_thread(move || {
            let before_bytes = read_regular_file(Path::new(&cue_path))
                .map_err(|e| EditError::io(format!("Failed to read CUE ({cue_path}): {e}")))?;
            let decoded = decode_cue_buffer(&before_bytes).map_err(map_cue_error)?;
            let next_text =
                rewrite_cue_text(&decoded.text, cue_track_no, &patch).map_err(map_cue_error)?;
            Ok((before_bytes, next_text))
        })
        .await?
    };
    let final_sheet = stage_and_publish_cue(
        &cue_path,
        ".rv-edit-cue",
        next_text.as_bytes().to_vec(),
        false,
        false,
        "Failed atomic CUE write",
        taglib,
    )
    .await?;
    let refreshed = cue_sheet_to_new_tracks(&final_sheet);
    let after_props = refreshed
        .iter()
        .find(|row| row.cue_track_no == Some(cue_track_no))
        .map(|row| row.tags.clone())
        .unwrap_or_else(|| detail.tags.clone());
    refreshed_rows.extend(refreshed);
    recorded.push(RecordedItem {
        track_id: detail.row.id,
        before: snapshot_json(&TrackSnapshot::Cue {
            cue_path: cue_path.clone(),
            cue_track_no,
            raw_base64: STANDARD.encode(&before_bytes),
            properties: detail.tags.clone(),
        })?,
        after: snapshot_json(&TrackSnapshot::Cue {
            cue_path,
            cue_track_no,
            raw_base64: STANDARD.encode(next_text.as_bytes()),
            properties: after_props,
        })?,
        before_cover_file: None,
        backup_cover_files: Vec::new(),
    });
    Ok(())
}

struct AppliedFileItem {
    recorded: RecordedItem,
    unsaved_warning: Option<UnsavedWarning>,
    refreshed_row: NewTrack,
    replaced_cover: bool,
}

struct AppliedEmbeddedCueGroup {
    recorded: RecordedItem,
    unsaved_warning: Option<UnsavedWarning>,
    refreshed_rows: Vec<NewTrack>,
    updated_track_ids: Vec<i64>,
    replaced_cover: bool,
}

fn find_cuesheet_property(properties: &BTreeMap<String, Vec<String>>) -> Option<Vec<String>> {
    properties
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("CUESHEET"))
        .and_then(|(_, values)| {
            values
                .iter()
                .any(|v| !v.trim_matches(is_ecmascript_whitespace).is_empty())
                .then(|| values.clone())
        })
}

fn replace_cuesheet_property(
    properties: &BTreeMap<String, Vec<String>>,
    next_cuesheet: Option<&[String]>,
) -> BTreeMap<String, Vec<String>> {
    let mut next = properties.clone();
    let existing_keys: Vec<String> = next
        .keys()
        .filter(|key| key.eq_ignore_ascii_case("CUESHEET"))
        .cloned()
        .collect();
    for key in existing_keys {
        next.remove(&key);
    }
    if let Some(values) = next_cuesheet {
        next.insert("CUESHEET".to_owned(), values.to_vec());
    }
    next
}

fn embedded_cue_audio_meta(meta: &TaglibMetadata) -> EmbeddedCueAudioMeta {
    let first_pic = meta.pictures.iter().find(|p| !p.data.is_empty());
    EmbeddedCueAudioMeta {
        duration_ms: meta.length_ms.max(0),
        container: meta.container.clone(),
        codec: meta.codec.clone(),
        bitrate: (meta.bitrate > 0).then_some(i64::from(meta.bitrate)),
        sample_rate: (meta.sample_rate > 0).then_some(i64::from(meta.sample_rate)),
        channels: (meta.channels > 0).then_some(i64::from(meta.channels)),
        bit_depth: (meta.bits_per_sample > 0).then_some(i64::from(meta.bits_per_sample)),
        has_cover: !meta.pictures.is_empty(),
        cover_hash: first_pic.map(|p| cover_hash(&p.data)),
    }
}

fn is_flac_path_or_container(path: &Path, container: &str) -> bool {
    container.eq_ignore_ascii_case("flac")
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("flac"))
}

fn apply_embedded_cue_group_sync(
    undo_covers: &UndoCoverFiles,
    group: &[(TrackEditPlan, TrackDetail)],
    resolved_cover: Option<&SharedPictures>,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<AppliedEmbeddedCueGroup, EditError> {
    let first_detail = &group[0].1;
    let path = PathBuf::from(&first_detail.row.path);
    let before_meta = taglib.read_metadata(&path).map_err(map_taglib_error)?;
    let id3v2_version = detect_id3v2_major_version(&path);

    let prior_cuesheet = find_cuesheet_property(&before_meta.properties);
    let mut updated_cue_text = if let Some(values) = &prior_cuesheet {
        values
            .iter()
            .find(|v| !v.trim_matches(is_ecmascript_whitespace).is_empty())
            .cloned()
            .ok_or_else(|| EditError::invalid_input("Embedded CUESHEET property is empty"))?
    } else if is_flac_path_or_container(&path, &before_meta.container) {
        let block = read_flac_binary_cuesheet(&path)
            .map_err(map_cue_error)?
            .ok_or_else(|| {
                EditError::invalid_input("FLAC file contains no embedded CUESHEET or Block 5")
            })?;
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("audio.flac");
        let sample_rate = u32::try_from(before_meta.sample_rate).unwrap_or(44_100);
        synthesize_cue_text_from_flac_block5(file_name, sample_rate, &block)
    } else {
        return Err(EditError::invalid_input(
            "Audio file contains no embedded CUESHEET",
        ));
    };

    for (plan, detail) in group {
        let track_no = detail
            .row
            .cue_track_no
            .ok_or_else(|| EditError::invalid_input("Missing embedded CUE track number"))?;
        let patch = build_cue_patch(&plan.fields);
        updated_cue_text =
            rewrite_cue_text(&updated_cue_text, track_no, &patch).map_err(map_cue_error)?;
    }

    let mut refs = Vec::new();
    let mut acquired_files = Vec::new();
    if resolved_cover.is_some() {
        for picture in before_meta.pictures.iter().filter(|p| !p.data.is_empty()) {
            match undo_covers.backup(&picture.data) {
                Ok(file) => {
                    acquired_files.push(file.clone());
                    refs.push(PictureBackupRef {
                        file,
                        mime_type: picture.mime_type.clone(),
                        description: picture.description.clone(),
                        picture_type: picture.picture_type.clone(),
                    });
                }
                Err(error) => {
                    for file in &acquired_files {
                        undo_covers.release(file);
                    }
                    return Err(error);
                }
            }
        }
    }
    let before_pictures = (!refs.is_empty()).then_some(refs);
    let before_primary = before_meta.pictures.iter().find(|p| !p.data.is_empty());
    let before_cover_file = before_pictures
        .as_ref()
        .and_then(|pics| pics.first())
        .map(|pic| pic.file.clone());
    let backup_cover_files = before_pictures
        .as_ref()
        .map(|pics| {
            pics.iter()
                .map(|p| p.file.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let next_cuesheet_values = vec![updated_cue_text.clone()];
    let next_properties =
        replace_cuesheet_property(&before_meta.properties, Some(&next_cuesheet_values));
    let outcome = match write_file_in_place_sync(
        &path,
        &next_properties,
        resolved_cover.map(|c| c.as_ref()),
        id3v2_version,
        taglib,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            for file in &acquired_files {
                undo_covers.release(file);
            }
            return Err(error);
        }
    };

    let after_cue_values = find_cuesheet_property(&outcome.after_meta.properties)
        .unwrap_or_else(|| next_cuesheet_values.clone());
    let after_cue_text = after_cue_values
        .first()
        .cloned()
        .unwrap_or(updated_cue_text);
    let audio_meta = embedded_cue_audio_meta(&outcome.after_meta);
    let final_sheet = parse_embedded_cue_sheet(
        &path,
        outcome.file_size,
        outcome.mtime,
        &audio_meta,
        &after_cue_text,
    )
    .map_err(map_cue_error)?;
    let mut refreshed_rows = cue_sheet_to_new_tracks(&final_sheet);
    let writable = first_detail.row.writable;
    for row in &mut refreshed_rows {
        row.writable = writable;
    }

    let rep_track_no = first_detail.row.cue_track_no.unwrap_or(1);
    let after_props = refreshed_rows
        .iter()
        .find(|row| row.cue_track_no == Some(rep_track_no))
        .map(|row| row.tags.clone())
        .unwrap_or_else(|| first_detail.tags.clone());
    let unsaved_warning = (!outcome.unsaved_fields.is_empty()).then_some(UnsavedWarning {
        track_id: first_detail.row.id,
        fields: outcome.unsaved_fields,
    });

    let recorded = RecordedItem {
        track_id: first_detail.row.id,
        before: snapshot_json(&TrackSnapshot::EmbeddedCue {
            path: first_detail.row.path.clone(),
            cue_track_no: rep_track_no,
            prior_cuesheet,
            properties: first_detail.tags.clone(),
            had_cover: !before_meta.pictures.is_empty(),
            cover_mime: before_primary.map(|p| p.mime_type.clone()),
            before_pictures,
        })?,
        after: snapshot_json(&TrackSnapshot::EmbeddedCue {
            path: first_detail.row.path.clone(),
            cue_track_no: rep_track_no,
            prior_cuesheet: Some(after_cue_values),
            properties: after_props,
            had_cover: !outcome.after_meta.pictures.is_empty(),
            cover_mime: outcome
                .after_meta
                .pictures
                .first()
                .map(|p| p.mime_type.clone()),
            before_pictures: None,
        })?,
        before_cover_file,
        backup_cover_files,
    };

    Ok(AppliedEmbeddedCueGroup {
        recorded,
        unsaved_warning,
        refreshed_rows,
        updated_track_ids: group.iter().map(|(_, detail)| detail.row.id).collect(),
        replaced_cover: resolved_cover.is_some(),
    })
}

fn parallel_path_key(path: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

fn parallel_io_workers(item_count: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4);
    item_count.min(cpus.clamp(2, 12))
}

fn run_parallel_indexed<T: Send, R: Send>(
    workers: usize,
    items: Vec<T>,
    f: impl Fn(T) -> Result<R, EditError> + Sync,
    on_done: impl Fn(usize) + Sync,
) -> Vec<Option<Result<R, EditError>>> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    let len = items.len();
    if workers <= 1 || len <= 1 {
        let mut out = Vec::with_capacity(len);
        for (i, item) in items.into_iter().enumerate() {
            let res = f(item);
            let ok = res.is_ok();
            out.push(Some(res));
            if ok {
                on_done(i + 1);
            } else {
                break;
            }
        }
        return out;
    }
    let queue = Mutex::new(items.into_iter().enumerate());
    let results = Mutex::new(
        (0..len)
            .map(|_| None)
            .collect::<Vec<Option<Result<R, EditError>>>>(),
    );
    let aborted = AtomicBool::new(false);
    let progress_mu = Mutex::new(0usize);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    if aborted.load(Ordering::Acquire) {
                        break;
                    }
                    let next = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                    let Some((i, item)) = next else {
                        break;
                    };
                    let res = f(item);
                    let ok = res.is_ok();
                    if !ok {
                        aborted.store(true, Ordering::Release);
                    }
                    results.lock().unwrap_or_else(|p| p.into_inner())[i] = Some(res);
                    if ok {
                        let mut done = progress_mu.lock().unwrap_or_else(|p| p.into_inner());
                        *done += 1;
                        on_done(*done);
                    }
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(|p| p.into_inner())
}

fn apply_file_edit_sync(
    undo_covers: &UndoCoverFiles,
    plan: &TrackEditPlan,
    detail: &TrackDetail,
    resolved_cover: Option<&SharedPictures>,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<AppliedFileItem, EditError> {
    let path = PathBuf::from(&detail.row.path);
    let before_meta = taglib.read_metadata(&path).map_err(map_taglib_error)?;
    let id3v2_version = detect_id3v2_major_version(&path);
    let mut refs = Vec::new();
    let mut acquired_files = Vec::new();
    if resolved_cover.is_some() {
        for picture in before_meta.pictures.iter().filter(|p| !p.data.is_empty()) {
            match undo_covers.backup(&picture.data) {
                Ok(file) => {
                    acquired_files.push(file.clone());
                    refs.push(PictureBackupRef {
                        file,
                        mime_type: picture.mime_type.clone(),
                        description: picture.description.clone(),
                        picture_type: picture.picture_type.clone(),
                    });
                }
                Err(error) => {
                    for file in &acquired_files {
                        undo_covers.release(file);
                    }
                    return Err(error);
                }
            }
        }
    }
    let before_pictures = (!refs.is_empty()).then_some(refs);
    let next_properties = compute_next_properties(&before_meta.properties, &plan.fields);
    let before_primary = before_meta.pictures.iter().find(|p| !p.data.is_empty());
    let before_cover_file = before_pictures
        .as_ref()
        .and_then(|pics| pics.first())
        .map(|pic| pic.file.clone());
    let backup_cover_files = before_pictures
        .as_ref()
        .map(|pics| {
            pics.iter()
                .map(|p| p.file.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let outcome = match write_file_in_place_sync(
        &path,
        &next_properties,
        resolved_cover.map(|c| c.as_ref()),
        id3v2_version,
        taglib,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            for file in &acquired_files {
                undo_covers.release(file);
            }
            return Err(error);
        }
    };
    let unsaved_warning = (!outcome.unsaved_fields.is_empty()).then_some(UnsavedWarning {
        track_id: detail.row.id,
        fields: outcome.unsaved_fields,
    });
    let refreshed_row = build_updated_track_row(
        detail,
        &path,
        &outcome.after_meta,
        outcome.file_size,
        outcome.mtime,
    );
    let recorded = RecordedItem {
        track_id: detail.row.id,
        before: snapshot_json(&TrackSnapshot::File {
            path: detail.row.path.clone(),
            properties: before_meta.properties,
            had_cover: !before_meta.pictures.is_empty(),
            cover_mime: before_primary.map(|p| p.mime_type.clone()),
            before_pictures,
            sidecar_lrc: None,
        })?,
        after: snapshot_json(&TrackSnapshot::File {
            path: detail.row.path.clone(),
            properties: outcome.after_meta.properties,
            had_cover: !outcome.after_meta.pictures.is_empty(),
            cover_mime: outcome
                .after_meta
                .pictures
                .first()
                .map(|p| p.mime_type.clone()),
            before_pictures: None,
            sidecar_lrc: None,
        })?,
        before_cover_file,
        backup_cover_files,
    };
    Ok(AppliedFileItem {
        recorded,
        unsaved_warning,
        refreshed_row,
        replaced_cover: resolved_cover.is_some(),
    })
}

fn write_file_in_place_sync(
    target: &Path,
    properties: &BTreeMap<String, Vec<String>>,
    pictures: Option<&[TaglibPictureInput]>,
    id3v2_version: i32,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<WriteOutcome, EditError> {
    fs::symlink_metadata(target).map_err(|error| EditError::io(error.to_string()))?;
    target
        .metadata()
        .and_then(require_regular_file)
        .map_err(|error| EditError::io(error.to_string()))?;
    let (unsaved, after_meta) = taglib
        .write_metadata_and_read(target, Some(properties), pictures, Some(id3v2_version))
        .map_err(map_taglib_error)?;
    let stat = fs::metadata(target).map_err(|error| EditError::io(error.to_string()))?;
    Ok(WriteOutcome {
        after_meta,
        unsaved_fields: unsaved.unsaved_fields,
        file_size: i64::try_from(stat.len()).unwrap_or(i64::MAX),
        mtime: mtime_unix_secs(&stat),
    })
}

struct WriteOutcome {
    after_meta: TaglibMetadata,
    unsaved_fields: Vec<String>,
    file_size: i64,
    mtime: i64,
}

fn map_taglib_error(error: TaglibError) -> EditError {
    let message = error.to_string();
    match error.kind() {
        TaglibErrorKind::Crashed => EditError::corrupt(message),
        TaglibErrorKind::Timeout => EditError::timeout(message),
        _ => EditError::io(message),
    }
}

/// Writes the tags (and the shared artwork, if any) in place and reads the result back, all
/// on the blocking pool.
async fn write_file_in_place(
    target_path: &Path,
    properties: &BTreeMap<String, Vec<String>>,
    pictures: Option<SharedPictures>,
    id3v2_version: i32,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<WriteOutcome, EditError> {
    let target = target_path.to_path_buf();
    let properties = properties.clone();
    tokio::task::spawn_blocking(move || {
        write_file_in_place_sync(
            &target,
            &properties,
            pictures.as_deref(),
            id3v2_version,
            &taglib,
        )
    })
    .await
    .map_err(|error| EditError::io(error.to_string()))?
}

fn restore_file_atomically_and_verify_sync(
    target: &Path,
    properties: &BTreeMap<String, Vec<String>>,
    pictures: Option<&[TaglibPictureInput]>,
    id3v2_version: i32,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<WriteOutcome, EditError> {
    let inner = (|| {
        let stat =
            fs::symlink_metadata(target).map_err(|error| EditError::io(error.to_string()))?;
        #[cfg(unix)]
        let mode_bits = {
            use std::os::unix::fs::PermissionsExt;
            stat.permissions().mode()
        };
        #[cfg(not(unix))]
        let _ = stat;
        let ext = dotted_extension(target);
        let mut tmp_guard = TempFileGuard::new(target.with_file_name(format!(
            ".rv-edit-{}-{}{ext}",
            std::process::id(),
            Uuid::new_v4()
        )));
        target
            .metadata()
            .and_then(require_regular_file)
            .and_then(|_| fs::copy(target, &tmp_guard.path))
            .map_err(|error| EditError::io(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                &tmp_guard.path,
                fs::Permissions::from_mode(mode_bits | 0o200),
            )
            .map_err(|error| EditError::io(error.to_string()))?;
        }
        let (unsaved, after_meta) = taglib
            .write_metadata_and_read(
                &tmp_guard.path,
                Some(properties),
                pictures,
                Some(id3v2_version),
            )
            .map_err(map_taglib_error)?;
        if !unsaved.unsaved_fields.is_empty() {
            return Err(EditError::io(format!(
                "Unable to restore fields: {}",
                unsaved.unsaved_fields.join(", "),
            )));
        }
        sync_regular_file(&tmp_guard.path).map_err(|error| EditError::io(error.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_guard.path, fs::Permissions::from_mode(mode_bits))
                .map_err(|error| EditError::io(error.to_string()))?;
        }
        fs::rename(&tmp_guard.path, target).map_err(|error| EditError::io(error.to_string()))?;
        tmp_guard.disarm();
        let after_stat = fs::metadata(target).map_err(|error| EditError::io(error.to_string()))?;
        Ok::<_, EditError>(WriteOutcome {
            after_meta,
            unsaved_fields: unsaved.unsaved_fields,
            file_size: i64::try_from(after_stat.len()).unwrap_or(i64::MAX),
            mtime: mtime_unix_secs(&after_stat),
        })
    })();
    inner.map_err(|mut error| {
        error.message = format!(
            "Failed atomic metadata write for {}: {}",
            path_to_string(target),
            error.message
        );
        error
    })
}

#[cfg(all(test, unix))]
async fn restore_file_atomically_and_verify(
    target_path: &Path,
    properties: &BTreeMap<String, Vec<String>>,
    pictures: Option<&[TaglibPictureInput]>,
    id3v2_version: i32,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<WriteOutcome, EditError> {
    let target = target_path.to_path_buf();
    let properties = properties.clone();
    let pictures = pictures.map(<[TaglibPictureInput]>::to_vec);
    tokio::task::spawn_blocking(move || {
        restore_file_atomically_and_verify_sync(
            &target,
            &properties,
            pictures.as_deref(),
            id3v2_version,
            &taglib,
        )
    })
    .await
    .map_err(|error| EditError::io(error.to_string()))
    .and_then(|inner| inner)
}

async fn resolve_target_cover(
    repo: &LibraryRepository,
    cover_edit: Option<&CoverEdit>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<Option<Vec<TaglibPictureInput>>, EditError> {
    let bytes = match cover_edit {
        None | Some(CoverEdit::Keep) => return Ok(None),
        Some(CoverEdit::Clear) => return Ok(Some(Vec::new())),
        Some(CoverEdit::SetBase64 { base64 }) => decode_cover_base64(base64)?,
        Some(CoverEdit::SetFile { path }) => {
            let path = path.clone();
            edit_off_thread(move || {
                let mut bytes = Vec::new();
                open_regular_file(Path::new(&path))
                    .and_then(|file| {
                        file.take((MAX_COVER_BYTES + 1) as u64)
                            .read_to_end(&mut bytes)
                    })
                    .map_err(|error| {
                        EditError::io(format!("Cannot read cover image file ({path}): {error}"))
                    })?;
                Ok(bytes)
            })
            .await?
        }
        Some(CoverEdit::CopyFromTrack { source_track_id }) => {
            let repo = repo.clone();
            let source_track_id = *source_track_id;
            edit_off_thread(move || {
                let source = repo
                    .get_tracks(&[source_track_id])?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        EditError::not_found(format!(
                            "Source track {source_track_id} for cover copy not found"
                        ))
                    })?;
                let meta = taglib
                    .read_metadata(Path::new(&source.row.path))
                    .map_err(map_taglib_error)?;
                let picture = meta
                    .pictures
                    .into_iter()
                    .find(|picture| !picture.data.is_empty())
                    .ok_or_else(|| {
                        EditError::invalid_input(format!(
                            "Source track {source_track_id} has no embedded cover"
                        ))
                    })?;
                Ok(picture.data)
            })
            .await?
        }
    };
    let Some(mime) = detect_image_mime(&bytes) else {
        return Err(EditError::invalid_input(
            "Cover must be a valid PNG, JPEG, or WebP image <= 16 MiB",
        ));
    };
    Ok(Some(vec![TaglibPictureInput {
        data: bytes,
        mime_type: Some(mime.to_owned()),
        description: Some(String::new()),
        picture_type: Some("Front Cover".to_owned()),
    }]))
}

fn decode_cover_base64(text: &str) -> Result<Vec<u8>, EditError> {
    let max_encoded = MAX_COVER_BYTES.div_ceil(3) * 4;
    let mut encoded: Vec<u8> = text
        .bytes()
        .take_while(|&byte| byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' => Some(byte),
            byte if byte.is_ascii_alphanumeric() => Some(byte),
            _ => None,
        })
        .take(max_encoded + 1)
        .collect();
    if encoded.len() > max_encoded {
        return Err(EditError::invalid_input("Cover exceeds 16 MiB"));
    }
    if encoded.len() % 4 == 1 {
        encoded.pop();
    }
    COVER_BASE64.decode(encoded).map_err(|error| {
        EditError::invalid_input(format!("Cover base64 could not be decoded: {error}"))
    })
}

fn compute_next_properties(
    before: &BTreeMap<String, Vec<String>>,
    fields: &BTreeMap<String, FieldAction>,
) -> BTreeMap<String, Vec<String>> {
    let mut next = before.clone();
    for (raw_key, action) in fields {
        let key = normalize_tag_key(raw_key);
        if key.is_empty() || matches!(action, FieldAction::Keep) {
            continue;
        }
        let aliases = next
            .keys()
            .filter(|existing| normalize_tag_key(existing) == key && existing.as_str() != key)
            .cloned()
            .collect::<Vec<_>>();
        for alias in aliases {
            next.remove(&alias);
        }
        match action {
            FieldAction::Keep => {}
            FieldAction::Clear => {
                next.remove(&key);
            }
            FieldAction::Set { values } => {
                let clean = values
                    .iter()
                    .filter(|value| !value.is_empty())
                    .cloned()
                    .collect::<Vec<_>>();
                if clean.is_empty() {
                    next.remove(&key);
                } else {
                    next.insert(key, clean);
                }
            }
        }
    }
    next
}

fn map_cue_error(error: CueError) -> EditError {
    match error.code {
        // Rejected patch text, undecodable bytes, a sheet we cannot parse, or a FILE
        // path that escapes the sheet are input failures. They must not look like disk IO.
        CueErrorCode::InvalidPatch
        | CueErrorCode::InvalidEncoding
        | CueErrorCode::Parse
        | CueErrorCode::PathEscape => EditError::invalid_input(error.message),
        CueErrorCode::Io | CueErrorCode::Probe => EditError::io(error.message),
    }
}

fn build_cue_patch(fields: &BTreeMap<String, FieldAction>) -> CueTrackPatch {
    let convert = |key: &str| -> Option<CueFieldPatch> {
        let (_, action) = fields
            .iter()
            .find(|(raw, _)| normalize_tag_key(raw) == key)?;
        Some(match action {
            FieldAction::Keep => CueFieldPatch::Keep,
            FieldAction::Clear => CueFieldPatch::Clear,
            FieldAction::Set { values } => {
                let joined = values
                    .iter()
                    .filter(|value| !value.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ");
                if joined.is_empty() {
                    CueFieldPatch::Clear
                } else {
                    CueFieldPatch::Set(joined)
                }
            }
        })
    };
    CueTrackPatch {
        title: convert("TITLE"),
        artist: convert("ARTIST"),
        album: convert("ALBUM"),
        album_artist: convert("ALBUMARTIST"),
        genre: convert("GENRE"),
        year: convert("DATE"),
    }
}

fn build_updated_track_row(
    existing: &TrackDetail,
    target_path: &Path,
    meta: &TaglibMetadata,
    file_size: i64,
    mtime: i64,
) -> NewTrack {
    let props = &meta.properties;
    let first = |k: &str| props.get(k).and_then(|v| v.first()).cloned();
    let joined = |k: &str| {
        props
            .get(k)
            .map(|v| {
                v.iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|s| !s.is_empty())
    };
    let first_pic = meta.pictures.iter().find(|p| !p.data.is_empty());
    let (track_no, track_total) =
        parse_int_pair(props, "TRACKNUMBER", &["TRACKTOTAL", "TOTALTRACKS"]);
    let (disc_no, disc_total) = parse_int_pair(props, "DISCNUMBER", &["DISCTOTAL", "TOTALDISCS"]);
    NewTrack {
        path: path_to_string(target_path),
        track_key: existing.track_key.clone(),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: file_size,
        mtime,
        container: meta.container.clone(),
        codec: meta.codec.clone(),
        duration_ms: meta.length_ms.max(0),
        bitrate: (meta.bitrate > 0).then_some(i64::from(meta.bitrate)),
        sample_rate: (meta.sample_rate > 0).then_some(i64::from(meta.sample_rate)),
        channels: (meta.channels > 0).then_some(i64::from(meta.channels)),
        bit_depth: (meta.bits_per_sample > 0).then_some(i64::from(meta.bits_per_sample)),
        title: first("TITLE"),
        artist: joined("ARTIST"),
        album: first("ALBUM"),
        album_artist: first("ALBUMARTIST"),
        genre: joined("GENRE"),
        year: parse_year_prop(props),
        track_no,
        track_total,
        disc_no,
        disc_total,
        comment: first("COMMENT"),
        has_cover: !meta.pictures.is_empty(),
        cover_hash: first_pic.map(|p| cover_hash(&p.data)),
        tags: props.clone(),
        writable: existing.row.writable,
        scan_error: None,
    }
}

/// Reassigns edit-journal rows from a merged track onto its surviving target.
///
/// `rv-media` owns `edit_batches`/`edit_items` (decision #28); keeping this helper here confines
/// all edit-journal SQL to `metadata_edit.rs`.
#[cfg(any(windows, test))]
pub(crate) fn repoint_edit_items_on_merge(
    tx: &rv_db::Connection,
    from_track_id: i64,
    into_track_id: i64,
) -> rv_db::DbResult<()> {
    tx.prepare_cached(r#"UPDATE "edit_items" SET "track_id" = ?2 WHERE "track_id" = ?1"#)?
        .execute((from_track_id, into_track_id))?;
    Ok(())
}

fn insert_batch(
    handle: &LibraryDatabase,
    source: EditSource,
    summary: &str,
    items: &[RecordedItem],
) -> Result<i64, EditError> {
    let now = now_iso();
    let source_text = edit_source_text(source);
    Ok(handle.with_transaction(|tx| {
        tx.prepare_cached(
            r#"INSERT INTO "edit_batches" ("source", "summary", "created_at", "undone_at") VALUES (?1, ?2, ?3, NULL)"#,
        )?
        .execute((source_text, summary, &now))?;
        let batch_id = tx.last_insert_rowid();
        let mut insert_item = tx.prepare_cached(
            r#"INSERT INTO "edit_items" ("batch_id", "track_id", "before", "after", "before_cover_file") VALUES (?1, ?2, ?3, ?4, ?5)"#,
        )?;
        for item in items {
            insert_item.execute((
                batch_id,
                item.track_id,
                &item.before,
                &item.after,
                &item.before_cover_file,
            ))?;
        }
        Ok(batch_id)
    })?)
}

fn load_batch(handle: &LibraryDatabase, batch_id: i64) -> Result<EditBatchRow, EditError> {
    let row = handle.with_conn(|conn| {
        Ok(conn
            .prepare_cached(
                r#"SELECT "id", "source", "summary", "created_at", "undone_at" FROM "edit_batches" WHERE "id" = ?1 LIMIT 1"#,
            )?
            .query_row(
                [batch_id],
                |row| {
                    Ok(EditBatchRow {
                        id: row.get(0)?,
                        source: row.get(1)?,
                        summary: row.get(2)?,
                        created_at: row.get(3)?,
                        undone_at: row.get(4)?,
                    })
                },
            )
            .optional()?)
    })?;
    row.ok_or_else(|| EditError::not_found(format!("Edit batch {batch_id} not found")))
}

fn load_items(
    handle: &LibraryDatabase,
    batch_id: i64,
    descending: bool,
) -> Result<Vec<EditItemRow>, EditError> {
    let sql = if descending {
        r#"SELECT "id", "batch_id", "track_id", "before", "after", "before_cover_file" FROM "edit_items" WHERE "batch_id" = ?1 ORDER BY "id" DESC"#
    } else {
        r#"SELECT "id", "batch_id", "track_id", "before", "after", "before_cover_file" FROM "edit_items" WHERE "batch_id" = ?1 ORDER BY "id" ASC"#
    };
    Ok(handle.with_conn(|conn| {
        let mut statement = conn.prepare_cached(sql)?;
        let rows = statement
            .query_map([batch_id], |row| {
                Ok(EditItemRow {
                    track_id: row.get(2)?,
                    before: row.get(3)?,
                    after: row.get(4)?,
                    before_cover_file: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })?)
}

/// The first non-empty `TITLE` of `after`, else of `before` (an edit that cleared the title
/// is still named by the title it removed).
pub(crate) fn edited_title(
    before: &BTreeMap<String, Vec<String>>,
    after: &BTreeMap<String, Vec<String>>,
) -> Option<String> {
    let first = |properties: &BTreeMap<String, Vec<String>>| {
        properties
            .get("TITLE")?
            .iter()
            .find(|value| !value.trim_matches(is_ecmascript_whitespace).is_empty())
            .cloned()
    };
    first(after).or_else(|| first(before))
}

fn snapshot_json(snapshot: &TrackSnapshot) -> Result<String, EditError> {
    serde_json::to_string(snapshot).map_err(|e| EditError::io(e.to_string()))
}

fn snapshot_cover_changed(
    had_cover: bool,
    before_cover_file: Option<&str>,
    before_pictures: Option<&[PictureBackupRef]>,
    after: &TrackSnapshot,
) -> bool {
    let after_cover = match after {
        TrackSnapshot::File { had_cover, .. } | TrackSnapshot::EmbeddedCue { had_cover, .. } => {
            *had_cover
        }
        _ => return false,
    };
    had_cover != after_cover || before_cover_file.is_some() || before_pictures.is_some()
}

fn collect_retired_covers(
    retired: &mut BTreeSet<String>,
    before_cover_file: Option<&str>,
    before_pictures: Option<&[PictureBackupRef]>,
) {
    if let Some(file) = before_cover_file {
        retired.insert(file.to_owned());
    }
    if let Some(pics) = before_pictures {
        retired.extend(pics.iter().map(|p| p.file.clone()));
    }
}

fn parse_snapshot(raw: &str) -> Result<TrackSnapshot, EditError> {
    serde_json::from_str(raw)
        .map_err(|error| EditError::io(format!("Invalid edit snapshot: {error}")))
}

/// Properties recorded by a snapshot, with the virtual `SIDECAR_LRC` key standing in for a
/// sidecar `.lrc` edit so edit history shows it like any tag change.
fn snapshot_properties(snapshot: &TrackSnapshot) -> BTreeMap<String, Vec<String>> {
    match snapshot {
        TrackSnapshot::File {
            properties,
            sidecar_lrc,
            ..
        } => {
            let mut props = properties.clone();
            push_sidecar_preview(&mut props, sidecar_lrc.as_ref());
            props
        }
        TrackSnapshot::Cue { properties, .. } | TrackSnapshot::EmbeddedCue { properties, .. } => {
            properties.clone()
        }
        TrackSnapshot::SidecarLrc { preview_text, .. } => {
            let mut props = BTreeMap::new();
            if let Some(preview) = preview_text {
                props.insert("SIDECAR_LRC".to_owned(), vec![preview.clone()]);
            }
            props
        }
    }
}

fn push_sidecar_preview(
    properties: &mut BTreeMap<String, Vec<String>>,
    sidecar: Option<&SidecarLrcSnapshot>,
) {
    if let Some(preview) = sidecar.and_then(|sidecar| sidecar.preview_text.as_ref()) {
        properties.insert("SIDECAR_LRC".to_owned(), vec![preview.clone()]);
    }
}

fn edit_source_text(source: EditSource) -> &'static str {
    match source {
        EditSource::UiSingle => "ui_single",
        EditSource::UiBatch => "ui_batch",
        EditSource::Agent => "agent",
    }
}

fn parse_edit_source(raw: &str) -> Result<EditSource, EditError> {
    match raw {
        "ui_single" => Ok(EditSource::UiSingle),
        "ui_batch" => Ok(EditSource::UiBatch),
        "agent" => Ok(EditSource::Agent),
        other => Err(EditError::io(format!("Unknown edit source: {other}"))),
    }
}

async fn restore_cue_bytes(
    cue_path: &str,
    raw_base64: &str,
    refreshed_rows: &mut Vec<NewTrack>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(), EditError> {
    let bytes = STANDARD
        .decode(raw_base64)
        .map_err(|error| EditError::io(format!("Invalid CUE snapshot: {error}")))?;
    let sheet = stage_and_publish_cue(
        cue_path,
        ".rv-undo-cue",
        bytes,
        true,
        true,
        "Failed restoring CUE sheet",
        taglib,
    )
    .await?;
    refreshed_rows.extend(cue_sheet_to_new_tracks(&sheet));
    Ok(())
}

struct FileRestore<'a> {
    path: &'a str,
    properties: &'a BTreeMap<String, Vec<String>>,
    had_cover: bool,
    cover_mime: Option<&'a str>,
    before_pictures: Option<&'a [PictureBackupRef]>,
    before_cover_file: Option<&'a str>,
    after: &'a TrackSnapshot,
}

fn undo_file_precheck(
    path: &str,
    had_cover: bool,
    before_pictures: Option<&[PictureBackupRef]>,
    before_cover_file: Option<&str>,
    after: &TrackSnapshot,
) -> bool {
    let target = Path::new(path);
    if fs::symlink_metadata(target).is_err() || !fs::metadata(target).is_ok_and(|m| m.is_file()) {
        return false;
    }
    if !snapshot_cover_changed(had_cover, before_cover_file, before_pictures, after) {
        return true;
    }
    if let Some(refs) = before_pictures
        && !refs.is_empty()
    {
        return refs
            .iter()
            .all(|r| fs::metadata(&r.file).is_ok_and(|m| m.is_file()));
    }
    if let Some(file) = before_cover_file {
        return fs::metadata(file).is_ok_and(|m| m.is_file());
    }
    !had_cover
}

fn read_cached_cover_bytes(
    file: &str,
    target_path: &str,
    missing_err: bool,
    cache: Option<&std::sync::Mutex<HashMap<String, Arc<Vec<u8>>>>>,
) -> Result<Vec<u8>, EditError> {
    if let Some(cache) = cache
        && let Some(bytes) = cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(file)
            .cloned()
    {
        return Ok((*bytes).clone());
    }
    let bytes = read_regular_file(Path::new(file)).map_err(|error| {
        if missing_err && error.kind() == std::io::ErrorKind::NotFound {
            EditError::io(format!("Missing undo cover backup for {target_path}"))
        } else {
            EditError::io(error.to_string())
        }
    })?;
    if let Some(cache) = cache {
        cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(file.to_owned(), Arc::new(bytes.clone()));
    }
    Ok(bytes)
}

struct CoverRestoreParams<'a> {
    path: &'a str,
    had_cover: bool,
    cover_mime: Option<&'a str>,
    before_pictures: Option<&'a [PictureBackupRef]>,
    before_cover_file: Option<&'a str>,
    after: &'a TrackSnapshot,
}

fn resolve_restore_pictures(
    params: CoverRestoreParams<'_>,
    cover_cache: Option<&std::sync::Mutex<HashMap<String, Arc<Vec<u8>>>>>,
) -> Result<Option<Vec<TaglibPictureInput>>, EditError> {
    let cover_changed = snapshot_cover_changed(
        params.had_cover,
        params.before_cover_file,
        params.before_pictures,
        params.after,
    );
    if !cover_changed {
        return Ok(None);
    }
    if let Some(refs) = params.before_pictures
        && !refs.is_empty()
    {
        let mut restored = Vec::with_capacity(refs.len());
        for pic_ref in refs {
            let bytes = read_cached_cover_bytes(&pic_ref.file, params.path, true, cover_cache)?;
            let mime = if !pic_ref.mime_type.is_empty() {
                pic_ref.mime_type.clone()
            } else {
                detect_image_mime(&bytes).unwrap_or("image/png").to_owned()
            };
            let picture_type = if !pic_ref.picture_type.is_empty() {
                pic_ref.picture_type.clone()
            } else {
                "Front Cover".to_owned()
            };
            restored.push(TaglibPictureInput {
                data: bytes,
                mime_type: Some(mime),
                description: Some(pic_ref.description.clone()),
                picture_type: Some(picture_type),
            });
        }
        Ok(Some(restored))
    } else if let Some(cover_file) = params.before_cover_file
        && Path::new(cover_file).exists()
    {
        let bytes = read_cached_cover_bytes(cover_file, params.path, false, cover_cache)?;
        let mime = params
            .cover_mime
            .or_else(|| detect_image_mime(&bytes))
            .unwrap_or("image/png")
            .to_owned();
        Ok(Some(vec![TaglibPictureInput {
            data: bytes,
            mime_type: Some(mime),
            description: Some(String::new()),
            picture_type: Some("Front Cover".to_owned()),
        }]))
    } else if params.had_cover {
        Err(EditError::io(format!(
            "Missing undo cover backup for {}",
            params.path
        )))
    } else {
        Ok(Some(Vec::new()))
    }
}

fn restore_file_snapshot_sync(
    restore: FileRestore<'_>,
    detail: Option<&TrackDetail>,
    taglib: &Arc<dyn TaglibExecutor>,
    cover_cache: Option<&std::sync::Mutex<HashMap<String, Arc<Vec<u8>>>>>,
) -> Result<Option<NewTrack>, EditError> {
    let id3v2_version = detect_id3v2_major_version(Path::new(restore.path));
    let pictures = resolve_restore_pictures(
        CoverRestoreParams {
            path: restore.path,
            had_cover: restore.had_cover,
            cover_mime: restore.cover_mime,
            before_pictures: restore.before_pictures,
            before_cover_file: restore.before_cover_file,
            after: restore.after,
        },
        cover_cache,
    )?;
    let outcome = restore_file_atomically_and_verify_sync(
        Path::new(restore.path),
        restore.properties,
        pictures.as_deref(),
        id3v2_version,
        taglib,
    )?;
    Ok(detail.map(|detail| {
        build_updated_track_row(
            detail,
            &ordinary_path(PathBuf::from(restore.path)),
            &outcome.after_meta,
            outcome.file_size,
            outcome.mtime,
        )
    }))
}

struct EmbeddedCueRestore<'a> {
    path: &'a str,
    prior_cuesheet: Option<&'a [String]>,
    had_cover: bool,
    cover_mime: Option<&'a str>,
    before_pictures: Option<&'a [PictureBackupRef]>,
    before_cover_file: Option<&'a str>,
    after: &'a TrackSnapshot,
}

fn restore_embedded_cue_snapshot_sync(
    restore: EmbeddedCueRestore<'_>,
    detail: Option<&TrackDetail>,
    taglib: &Arc<dyn TaglibExecutor>,
) -> Result<Vec<NewTrack>, EditError> {
    let target = ordinary_path(PathBuf::from(restore.path));
    fs::symlink_metadata(&target).map_err(|error| EditError::io(error.to_string()))?;
    target
        .metadata()
        .and_then(require_regular_file)
        .map_err(|error| EditError::io(error.to_string()))?;

    let pictures = resolve_restore_pictures(
        CoverRestoreParams {
            path: restore.path,
            had_cover: restore.had_cover,
            cover_mime: restore.cover_mime,
            before_pictures: restore.before_pictures,
            before_cover_file: restore.before_cover_file,
            after: restore.after,
        },
        None,
    )?;

    let current_meta = taglib.read_metadata(&target).map_err(map_taglib_error)?;
    let restored_props =
        replace_cuesheet_property(&current_meta.properties, restore.prior_cuesheet);
    let id3v2_version = detect_id3v2_major_version(&target);
    let outcome = restore_file_atomically_and_verify_sync(
        &target,
        &restored_props,
        pictures.as_deref(),
        id3v2_version,
        taglib,
    )?;

    let restored_cue_text = find_cuesheet_property(&outcome.after_meta.properties)
        .and_then(|values| {
            values
                .into_iter()
                .find(|v| !v.trim_matches(is_ecmascript_whitespace).is_empty())
        })
        .or_else(|| {
            if !is_flac_path_or_container(&target, &outcome.after_meta.container) {
                return None;
            }
            read_flac_binary_cuesheet(&target)
                .ok()
                .flatten()
                .map(|block| {
                    let file_name = target
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("audio.flac");
                    let sample_rate =
                        u32::try_from(outcome.after_meta.sample_rate).unwrap_or(44_100);
                    synthesize_cue_text_from_flac_block5(file_name, sample_rate, &block)
                })
        });

    let Some(cue_text) = restored_cue_text else {
        return Ok(Vec::new());
    };
    let audio_meta = embedded_cue_audio_meta(&outcome.after_meta);
    let sheet = parse_embedded_cue_sheet(
        &target,
        outcome.file_size,
        outcome.mtime,
        &audio_meta,
        &cue_text,
    )
    .map_err(map_cue_error)?;
    let mut rows = cue_sheet_to_new_tracks(&sheet);
    let writable = detail.map_or(outcome.after_meta.container != "shorten", |d| {
        d.row.writable
    });
    for row in &mut rows {
        row.writable = writable;
    }
    Ok(rows)
}

async fn restore_embedded_cue_snapshot(
    restore: EmbeddedCueRestore<'_>,
    detail: Option<&TrackDetail>,
    refreshed_rows: &mut Vec<NewTrack>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(), EditError> {
    let path = restore.path.to_owned();
    let prior_cuesheet = restore.prior_cuesheet.map(<[String]>::to_vec);
    let had_cover = restore.had_cover;
    let cover_mime = restore.cover_mime.map(str::to_owned);
    let before_pictures = restore.before_pictures.map(<[PictureBackupRef]>::to_vec);
    let before_cover_file = restore.before_cover_file.map(str::to_owned);
    let after = restore.after.clone();
    let detail = detail.cloned();
    let rows = edit_off_thread(move || {
        restore_embedded_cue_snapshot_sync(
            EmbeddedCueRestore {
                path: &path,
                prior_cuesheet: prior_cuesheet.as_deref(),
                had_cover,
                cover_mime: cover_mime.as_deref(),
                before_pictures: before_pictures.as_deref(),
                before_cover_file: before_cover_file.as_deref(),
                after: &after,
            },
            detail.as_ref(),
            &taglib,
        )
    })
    .await?;
    refreshed_rows.extend(rows);
    Ok(())
}

async fn restore_file_snapshot(
    restore: FileRestore<'_>,
    detail: Option<&TrackDetail>,
    refreshed_rows: &mut Vec<NewTrack>,
    taglib: Arc<dyn TaglibExecutor>,
) -> Result<(), EditError> {
    let path = restore.path.to_owned();
    let properties = restore.properties.clone();
    let had_cover = restore.had_cover;
    let cover_mime = restore.cover_mime.map(str::to_owned);
    let before_pictures = restore.before_pictures.map(<[PictureBackupRef]>::to_vec);
    let before_cover_file = restore.before_cover_file.map(str::to_owned);
    let after = restore.after.clone();
    let detail = detail.cloned();
    let refreshed = edit_off_thread(move || {
        restore_file_snapshot_sync(
            FileRestore {
                path: &path,
                properties: &properties,
                had_cover,
                cover_mime: cover_mime.as_deref(),
                before_pictures: before_pictures.as_deref(),
                before_cover_file: before_cover_file.as_deref(),
                after: &after,
            },
            detail.as_ref(),
            &taglib,
            None,
        )
    })
    .await?;
    if let Some(row) = refreshed {
        refreshed_rows.push(row);
    }
    Ok(())
}

/// Restores a sidecar `.lrc` from an undo snapshot: exact bytes when recorded, or deletion when
/// the batch created it.
async fn restore_sidecar(path: &str, raw_base64: Option<&str>) -> Result<(), EditError> {
    let bytes =
        match raw_base64 {
            Some(encoded) => Some(STANDARD.decode(encoded).map_err(|error| {
                EditError::io(format!("Invalid sidecar .lrc snapshot: {error}"))
            })?),
            None => None,
        };
    let path = PathBuf::from(path);
    edit_off_thread(move || {
        write_sidecar_lrc_atomic(&path, bytes.as_deref())
            .map_err(|error| EditError::io(error.message))
    })
    .await
}

fn find_last_slice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    (!needle.is_empty())
        .then(|| haystack.windows(needle.len()).rposition(|w| w == needle))
        .flatten()
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn normal_edit_preserves_inode_with_an_open_reader() {
    use std::os::unix::fs::MetadataExt;

    use crate::tests::common::{Scratch, dummy_track, open_db, write_sine_wav};

    let scratch = Scratch::new();
    let path = scratch.path("track.wav");
    write_sine_wav(&path, 44_100, 300);
    let link = scratch.path("linked.wav");
    fs::hard_link(&path, &link).unwrap();
    let mut reader = fs::File::open(&path).unwrap();
    let before = reader.metadata().unwrap();
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());
    let track = dummy_track(path.to_str().unwrap());
    let ids = repo.upsert_tracks(std::slice::from_ref(&track)).unwrap();
    let track_id = ids.track_ids_by_key[&track.track_key];
    let applied = apply_track_edits(
        &db,
        &ApplyEditsRequest {
            taglib: None,
            source: EditSource::UiSingle,
            summary: "in-place edit".into(),
            data_dir: scratch.path("data"),
            edits: vec![TrackEditPlan {
                track_id,
                fields: BTreeMap::from([(
                    "TITLE".into(),
                    FieldAction::Set {
                        values: vec!["Updated title".into()],
                    },
                )]),
                cover: None,
            }],
        },
    )
    .await
    .unwrap();

    assert_eq!(applied.updated_track_ids, vec![track_id]);
    let after = fs::metadata(&path).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.mode(), after.mode());
    assert_eq!((before.uid(), before.gid()), (after.uid(), after.gid()));
    let mut read_back = Vec::new();
    reader.read_to_end(&mut read_back).unwrap();
    assert_eq!(read_back, fs::read(&path).unwrap());
    assert_eq!(read_back, fs::read(&link).unwrap());
    assert_eq!(
        rv_taglib::read_audio_metadata(&path).unwrap().properties["TITLE"],
        vec!["Updated title"]
    );
    assert_eq!(
        repo.get_tracks(&[track_id]).unwrap()[0]
            .row
            .title
            .as_deref(),
        Some("Updated title")
    );
}

#[cfg(all(test, unix))]
#[test]
fn metadata_reads_reject_fifo_audio_and_covers_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("audio.mp3");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        assert_eq!(detect_id3v2_major_version(&fifo), 4);
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let path = path_to_string(&fifo);
                let repo = LibraryRepository::new(LibraryDatabase::open_in_memory().unwrap());
                let error = resolve_target_cover(
                    &repo,
                    Some(&CoverEdit::SetFile { path: path.clone() }),
                    default_taglib_executor(),
                )
                .await
                .unwrap_err();
                assert!(error.message.contains("not a regular file"));

                let after = TrackSnapshot::File {
                    path: path.clone(),
                    properties: BTreeMap::new(),
                    had_cover: false,
                    cover_mime: None,
                    before_pictures: None,
                    sidecar_lrc: None,
                };
                let error = restore_file_snapshot(
                    FileRestore {
                        path: &path,
                        properties: &BTreeMap::new(),
                        had_cover: true,
                        cover_mime: None,
                        before_pictures: None,
                        before_cover_file: Some(&path),
                        after: &after,
                    },
                    None,
                    &mut Vec::new(),
                    default_taglib_executor(),
                )
                .await
                .unwrap_err();
                assert!(error.message.contains("not a regular file"));

                let error = write_file_in_place(
                    &fifo,
                    &BTreeMap::new(),
                    None,
                    4,
                    default_taglib_executor(),
                )
                .await
                .err()
                .unwrap();
                assert!(error.message.contains("not a regular file"));

                let error = restore_file_atomically_and_verify(
                    &fifo,
                    &BTreeMap::new(),
                    None,
                    4,
                    default_taglib_executor(),
                )
                .await
                .err()
                .unwrap();
                assert!(error.message.contains("not a regular file"));
            });
        send.send(()).unwrap();
    });
    // Hang guard: a read that blocked on the FIFO would never return.
    receive
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("metadata reads must not block on a FIFO");
    reader.join().unwrap();
}

#[cfg(test)]
#[test]
fn undo_cover_files_keeps_shared_backup_until_all_holders_release() {
    let dir = tempfile::tempdir().unwrap();
    let covers = UndoCoverFiles::new(dir.path().to_path_buf());
    let image = b"\x89PNG\r\n\x1a\nshared-album-cover-bytes";
    let first = covers.backup(image).unwrap();
    let second = covers.backup(image).unwrap();
    assert_eq!(first, second, "identical cover bytes share one backup file");
    assert!(Path::new(&first).exists());

    // First holder fails and releases: backup MUST survive because second holder still references it.
    covers.release(&first);
    assert!(
        Path::new(&second).exists(),
        "shared undo backup must survive when one concurrent writer fails"
    );

    // Second holder also releases: backup is now unreferenced and deleted cleanly.
    covers.release(&second);
    assert!(!Path::new(&second).exists());
}

#[cfg(test)]
#[tokio::test]
async fn unified_metadata_edits_and_read_only_virtual_track_capabilities() {
    use crate::tests::common::{Scratch, dummy_track, open_db, png_bytes, write_sine_wav};
    use rv_codec::{AudioStreamEncoder, SampleBuffer, open_flac_encoder};
    use rv_core::{AudioSampleFormat, AudioStreamSpec, SacdAreaKind};

    let scratch = Scratch::new();
    let db = open_db();
    let repo = LibraryRepository::new(db.clone());

    let make_flac = |name: &str, title: &str, artist: &str| -> PathBuf {
        let p = scratch.path(name);
        let mut enc: Box<dyn AudioStreamEncoder> = open_flac_encoder(
            &p,
            AudioStreamSpec {
                sample_rate: 44_100,
                channels: 2,
                bits_per_sample: Some(16),
                sample_format: AudioSampleFormat::S16,
            },
            5,
        )
        .unwrap();
        enc.write_block(&SampleBuffer::S16(vec![0_i16; 4_410 * 2]))
            .unwrap();
        enc.finalize().unwrap();
        let mut row = dummy_track(p.to_str().unwrap());
        row.container = "flac".to_owned();
        row.codec = "flac".to_owned();
        row.title = Some(title.to_owned());
        row.artist = Some(artist.to_owned());
        row.writable = true;
        rv_taglib::write_audio_metadata(
            &p,
            &rv_taglib::TaglibWriteOptions {
                properties: Some(BTreeMap::from([
                    ("TITLE".to_owned(), vec![title.to_owned()]),
                    ("ARTIST".to_owned(), vec![artist.to_owned()]),
                ])),
                pictures: None,
                id3v2_version: None,
            },
        )
        .unwrap();
        repo.upsert_tracks(&[row]).unwrap();
        p
    };

    let flac1 = make_flac("t1.flac", "Track One", "Artist A");
    let flac2 = make_flac("t2.flac", "Track Two", "Artist B");

    let iso_path = scratch.path("disc.iso");
    fs::write(&iso_path, b"SACD").unwrap();
    let mut iso_row = dummy_track(iso_path.to_str().unwrap());
    iso_row.track_key = VirtualSubtrackLocator::Sacd {
        area: SacdAreaKind::Stereo,
        track_no: 1,
    }
    .format_track_key(iso_path.to_str().unwrap());
    iso_row.container = "sacd-iso".to_owned();
    iso_row.codec = "dsd_msbf".to_owned();
    iso_row.writable = false;

    let dff_path = scratch.path("disc.dff");
    fs::write(&dff_path, b"FRM8").unwrap();
    let mut dff_row = dummy_track(dff_path.to_str().unwrap());
    dff_row.track_key = VirtualSubtrackLocator::DffTrack { track_no: 1 }
        .format_track_key(dff_path.to_str().unwrap());
    dff_row.container = "dsdiff".to_owned();
    dff_row.codec = "dsd_msbf".to_owned();
    dff_row.writable = false;

    let cue_wav = scratch.path("album.wav");
    write_sine_wav(&cue_wav, 44_100, 200);
    let cue_file = scratch.path("album.cue");
    fs::write(
        &cue_file,
        "FILE \"album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Cue 1\"\n    INDEX 01 00:00:00\n",
    )
    .unwrap();
    let mut cue_row = dummy_track(cue_wav.to_str().unwrap());
    cue_row.track_key = format!("cue:{}#1", cue_file.display());
    cue_row.cue_path = Some(path_to_string(&cue_file));
    cue_row.cue_track_no = Some(1);
    cue_row.cue_start_ms = Some(0);
    cue_row.writable = true;

    repo.upsert_tracks(&[iso_row, dff_row, cue_row]).unwrap();

    let all = repo.get_tracks(&[1, 2, 3, 4, 5]).unwrap();
    let by_path = |p: &Path, is_cue: bool| {
        all.iter()
            .find(|d| d.row.path == path_to_string(p) && d.row.cue_path.is_some() == is_cue)
            .cloned()
            .unwrap()
    };

    let d_flac1 = by_path(&flac1, false);
    let d_flac2 = by_path(&flac2, false);
    let d_iso = by_path(&iso_path, false);
    let d_dff = by_path(&dff_path, false);
    let d_cue = by_path(&cue_wav, true);

    let cap_flac = inspect_track_edit_capabilities(&d_flac1);
    assert!(!cap_flac.is_read_only_source);
    assert!(cap_flac.can_write_tags && cap_flac.can_write_cover);

    let cap_iso = inspect_track_edit_capabilities(&d_iso);
    assert!(cap_iso.is_read_only_source && cap_iso.is_virtual_subtrack);
    assert!(!cap_iso.can_write_tags && !cap_iso.can_write_cover);
    assert_eq!(cap_iso.read_only_reason, Some("sacd-iso"));

    let cap_dff = inspect_track_edit_capabilities(&d_dff);
    assert!(cap_dff.is_read_only_source && cap_dff.is_virtual_subtrack);
    assert!(!cap_dff.can_write_tags && !cap_dff.can_write_cover);
    assert_eq!(cap_dff.read_only_reason, Some("dsdiff"));

    let cap_cue = inspect_track_edit_capabilities(&d_cue);
    assert!(cap_cue.is_read_only_source && cap_cue.is_cue_virtual_track);
    assert!(cap_cue.can_write_tags && !cap_cue.can_write_cover);

    // Multi-track unified write: Keep TITLE (<multiple values>), Set ALBUM across both,
    // per-track override TRACKNUMBER, and SetBase64 cover across both!
    let cover_png = png_bytes();
    let res = apply_unified_metadata_edits(
        &db,
        &UnifiedMetadataEditRequest {
            taglib: None,
            track_ids: vec![d_flac1.row.id, d_flac2.row.id],
            shared_fields: BTreeMap::from([
                ("TITLE".to_owned(), FieldAction::Keep),
                (
                    "ALBUM".to_owned(),
                    FieldAction::Set {
                        values: vec!["Unified Album".to_owned()],
                    },
                ),
            ]),
            per_track_fields: BTreeMap::from([
                (
                    d_flac1.row.id,
                    BTreeMap::from([(
                        "TRACKNUMBER".to_owned(),
                        FieldAction::Set {
                            values: vec!["1".to_owned()],
                        },
                    )]),
                ),
                (
                    d_flac2.row.id,
                    BTreeMap::from([(
                        "TRACKNUMBER".to_owned(),
                        FieldAction::Set {
                            values: vec!["2".to_owned()],
                        },
                    )]),
                ),
            ]),
            cover: Some(CoverEdit::SetBase64 {
                base64: STANDARD.encode(&cover_png),
            }),
            source: None,
            summary: String::new(),
            data_dir: scratch.path("undo-data"),
        },
    )
    .await
    .unwrap();
    assert_eq!(res.updated_track_ids, vec![d_flac1.row.id, d_flac2.row.id]);

    let updated = repo.get_tracks(&[d_flac1.row.id, d_flac2.row.id]).unwrap();
    assert_eq!(updated[0].row.title.as_deref(), Some("Track One"));
    assert_eq!(updated[1].row.title.as_deref(), Some("Track Two"));
    assert_eq!(updated[0].row.album.as_deref(), Some("Unified Album"));
    assert_eq!(updated[1].row.album.as_deref(), Some("Unified Album"));
    assert_eq!(updated[0].row.track_no, Some(1));
    assert_eq!(updated[1].row.track_no, Some(2));
    assert!(updated[0].row.has_cover && updated[1].row.has_cover);

    // Read-only .iso / .dff tracks must be rejected by unified metadata edits.
    let err_iso = apply_unified_metadata_edits(
        &db,
        &UnifiedMetadataEditRequest {
            taglib: None,
            track_ids: vec![d_iso.row.id],
            shared_fields: BTreeMap::from([(
                "ALBUM".to_owned(),
                FieldAction::Set {
                    values: vec!["Nope".to_owned()],
                },
            )]),
            per_track_fields: BTreeMap::new(),
            cover: None,
            source: None,
            summary: String::new(),
            data_dir: scratch.path("undo-data"),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err_iso.code, EditErrorCode::Unsupported);
}
