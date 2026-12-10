//! Scanning, CUE sheets, metadata editing, probing, and transcoding.

#![forbid(unsafe_code)]

pub mod batch_rules;
pub mod binaries;
pub mod cue;
mod js_regex;
pub mod lyrics;
pub mod metadata_edit;
pub mod probe;
mod scan_writer;
pub mod scanner;
pub mod scope;
pub mod support;
mod taglib_exec;
pub mod transcoder;
pub mod walk;

pub use batch_rules::{
    AutoNumberError, BatchRuleError, InvalidFindPattern, MAX_PAD_WIDTH, apply_batch_edit,
    apply_batch_edit_with_progress, preview_batch_edit, validate_auto_number, validate_batch_rules,
    validate_find_pattern,
};
pub use binaries::{
    BinaryResolveError, BinaryResolveOptions, BundledMediaTool, ToolVersions,
    ffmpeg_supports_audio_encoder, get_tool_versions, probe_binary_version,
    probe_ffmpeg_audio_encoders, resolve_binary_filename, resolve_binary_triple,
    resolve_bundled_binary, resolve_ffmpeg_binary, resolve_ffprobe_binary,
};
pub use cue::{
    CueError, CueErrorCode, CueFieldPatch, CueSheet, CueTrack, CueTrackPatch, DecodedCueText,
    cue_sheet_to_new_tracks, decode_cue_buffer, is_cue_path, parse_cue_sheet,
    parse_cue_timestamp_ms, resolve_safe_backing_path, rewrite_cue_text, rewrite_cue_track,
    validate_cue_file_path,
};
pub use lyrics::{
    LoadedLyrics, LrcDisplayGroup, LrcDocument, LrcLine, LyricsError, LyricsErrorCode, LyricsKind,
    LyricsPluginSettings, LyricsReadSource, LyricsSaveBlockReason, LyricsSaveTarget,
    LyricsSourceKind, LyricsWritePlan, MAX_LYRICS_FILE_BYTES, SaveLyricsResult, SidecarWriteOp,
    TrackLyricsSnapshot, active_line_index, bake_offset_ms, build_display_groups,
    decode_lyrics_bytes, format_lrc, format_plain_text, has_valid_timestamps, load_track_lyrics,
    load_track_lyrics_with_taglib, parse_lyrics, plan_lyrics_write, save_track_lyrics,
    save_track_lyrics_with_taglib, sidecar_lrc_path, sort_lines_by_time, strip_timestamps,
};
pub use metadata_edit::{
    ApplyEditsRequest, EditError, EditErrorCode, GLOBAL_WRITE_GATE, PartialEditCommit, WriteGate,
    apply_track_edits, apply_track_edits_with_progress, detect_id3v2_major_version,
    detect_image_mime, diff_property_maps, get_edit_batch_diff, normalize_tag_key, undo_edit_batch,
    undo_edit_batch_with_progress,
};
pub use probe::{
    AudioProbeInfo, MediaProbeError, MediaProbeErrorCode, probe_audio_file, probe_media,
};
pub use scanner::{ScanError, ScanOptions, ScanProgress, import_library_paths, scan_library_root};
pub use scope::{ScopeError, load_tracks_by_ids, load_tracks_in_worklist, worklist_member_ids};
pub use transcoder::{
    TimeRange, TranscodeBatchUpdate, TranscodeError, TranscodeErrorCode, TranscodeFileOutput,
    TranscodeFileRequest, TranscodeTracksRequest, get_transcode_preset, list_transcode_presets,
    preset_codec_args, transcode_file, transcode_loaded_tracks_with_progress, transcode_tracks,
    transcode_tracks_with_progress,
};
pub use walk::{
    SUPPORTED_AUDIO_EXTENSIONS, WalkCandidate, WalkResult, is_supported_audio_filename,
    walk_import_paths, walk_root_directory,
};

#[cfg(test)]
#[path = "../../rv-taglib/taglib_worktree.rs"]
pub(crate) mod taglib_worktree;

#[cfg(test)]
mod tests;
