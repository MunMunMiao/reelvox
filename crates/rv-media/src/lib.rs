//! Scanning, CUE sheets, metadata editing, probing, and transcoding.

#![forbid(unsafe_code)]

pub mod batch_rules;
pub mod binaries;
pub mod cue;
pub mod flac_cuesheet;
pub mod forensics_runner;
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
pub mod watcher;

pub use batch_rules::{
    AutoNumberError, BatchRuleError, InvalidFindPattern, MAX_PAD_WIDTH, apply_batch_edit,
    apply_batch_edit_with_progress, preview_batch_edit, validate_auto_number, validate_batch_rules,
    validate_find_pattern,
};
pub use binaries::{
    BinaryResolveError, BinaryResolveOptions, BundledMediaTool, FfmpegCapabilities, ToolVersions,
    ffmpeg_supports_audio_encoder, get_tool_versions, probe_binary_version,
    probe_ffmpeg_audio_encoders, probe_ffmpeg_capabilities, resolve_binary_filename,
    resolve_binary_triple, resolve_bundled_binary, resolve_ffmpeg_binary, resolve_ffprobe_binary,
};
pub use cue::{
    CueError, CueErrorCode, CueFieldPatch, CueSheet, CueTrack, CueTrackPatch, DecodedCueText,
    EmbeddedCueAudioMeta, FlacBinaryCueSheet, FlacBinaryCueTrack, cue_sheet_to_new_tracks,
    decode_cue_buffer, is_cue_path, is_embedded_cue_row, parse_cue_sheet, parse_cue_timestamp_ms,
    parse_embedded_cue_sheet, read_flac_binary_cuesheet, resolve_safe_backing_path,
    rewrite_cue_text, rewrite_cue_track, synthesize_cue_text_from_flac_block5,
    validate_cue_file_path,
};
pub use forensics_runner::{
    FFMPEG_REQUIRED_PREFIX, ForensicsBatchRequest, ForensicsProgress, is_ffmpeg_required_report,
    run_forensics_batch,
};
pub use lyrics::{
    LoadedLyrics, LrcDisplayGroup, LrcDocument, LrcLine, LyricsError, LyricsErrorCode, LyricsKind,
    LyricsPluginSettings, LyricsReadSource, LyricsSaveBlockReason, LyricsSaveTarget,
    LyricsSourceKind, LyricsWritePlan, MAX_LYRICS_FILE_BYTES, SaveLyricsResult, SidecarWriteOp,
    TrackLyricsSnapshot, active_line_index, bake_offset_ms, build_display_groups,
    decode_lyrics_bytes, encode_lrc_bytes, format_lrc, format_lrc_with_precision,
    format_plain_text, has_valid_timestamps, load_track_lyrics, load_track_lyrics_with_taglib,
    parse_lyrics, plan_lyrics_write, plan_lyrics_write_with_settings,
    rewrite_lrc_timestamps_precision, save_track_lyrics, save_track_lyrics_with_settings,
    save_track_lyrics_with_settings_and_taglib, save_track_lyrics_with_taglib, sidecar_lrc_path,
    sidecar_lrc_path_for_virtual, sort_lines_by_time, strip_timestamps,
};
pub use metadata_edit::{
    ApplyEditsRequest, EditError, EditErrorCode, GLOBAL_WRITE_GATE, PartialEditCommit,
    TrackEditCapabilities, UnifiedMetadataEditRequest, WriteGate, apply_track_edits,
    apply_track_edits_with_progress, apply_unified_metadata_edits,
    apply_unified_metadata_edits_with_progress, build_unified_track_edit_plans,
    detect_id3v2_major_version, detect_image_mime, diff_property_maps, get_edit_batch_diff,
    inspect_track_edit_capabilities, normalize_tag_key, undo_edit_batch,
    undo_edit_batch_with_progress,
};
pub use probe::{
    AudioProbeInfo, MediaProbeError, MediaProbeErrorCode, probe_audio_file, probe_media,
    probe_rf64_w64_pure_rust,
};
pub use scanner::{ScanError, ScanOptions, ScanProgress, import_library_paths, scan_library_root};
pub use scope::{ScopeError, load_tracks_by_ids, load_tracks_in_worklist, worklist_member_ids};
pub use transcoder::{
    TimeRange, TranscodeBatchUpdate, TranscodeError, TranscodeErrorCode, TranscodeFileOutput,
    TranscodeFileRequest, TranscodeTracksRequest, get_transcode_preset,
    is_self_overwrite_collision, list_transcode_presets, preset_codec_args,
    preset_id_to_target_format, render_track_transcode_relative_path, resolve_preset_dsp_nodes,
    resolve_transcode_base_dir, target_format_to_preset_id, transcode_file,
    transcode_loaded_tracks_with_progress, transcode_tracks, transcode_tracks_with_progress,
};
pub use walk::{
    SUPPORTED_AUDIO_EXTENSIONS, WalkCandidate, WalkResult, is_supported_audio_filename,
    walk_import_paths, walk_root_directory,
};
pub use watcher::{
    WatchedFolderConfig, WatchedFolderSyncEvent, WatchedFolderWatcher,
    reconcile_all_watched_folders, reconcile_watched_folder_worklist,
};

#[cfg(test)]
#[path = "../../rv-taglib/taglib_worktree.rs"]
pub(crate) mod taglib_worktree;

#[cfg(test)]
mod tests;
