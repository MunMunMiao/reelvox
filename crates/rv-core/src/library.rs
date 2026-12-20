//! Library query, rows, and scan reports.

use crate::ids::{
    AttentionReason, FileFailureCode, LibraryView, ListField, MissingField, SearchColumn, SortDir,
    SortField, WorklistMode,
};
use crate::wire::wire_structs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Whether a paste keeps the tracks in their source worklist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PasteMode {
    Copy,
    /// Also removes the pasted tracks from `source_worklist_id` when it differs from the target.
    Cut,
}

/// How a checked reorder derives the new manual order from the live one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorklistReorder {
    /// `ordered_track_ids` lists every current member exactly once.
    #[serde(rename_all = "camelCase")]
    Exact { ordered_track_ids: Vec<i64> },
    /// The view showed `visible` (members, in display order) and wants `next_visible`, a
    /// permutation of it. Members that were not visible keep their slots.
    #[serde(rename_all = "camelCase")]
    Visible {
        visible: Vec<i64>,
        next_visible: Vec<i64>,
    },
    /// Undo/redo: snapshot members fill the slots they occupy in snapshot order; members
    /// added since the snapshot keep their slots and removed ones are ignored.
    #[serde(rename_all = "camelCase")]
    Restore { snapshot: Vec<i64> },
}

wire_structs! {
    #[derive(Copy)]
    plain eq pub struct SortSpec { field: SortField, dir: SortDir }
    #[derive(Default)]
    camel pub struct LibraryFilters {
        @opt format: String, @opt formats: Vec<String>, @opt codec: String,
        @opt path_prefix: String, @opt has_cover: bool, @opt min_bitrate: f64,
        @opt max_bitrate: f64, @opt min_year: i64, @opt max_year: i64,
        @opt missing_fields: Vec<MissingField>, @opt missing_tags: Vec<String>,
        @opt attention: Vec<AttentionReason>,
    }
    #[derive(Default)]
    camel pub struct LibraryQuery {
        @opt worklist_id: i64, @opt text: String, @opt search_fields: Vec<SearchColumn>,
        @opt view: LibraryView, @opt sort: SortSpec, @opt then_by: Vec<SortSpec>,
        @opt filters: LibraryFilters, @opt offset: i64, @opt limit: i64,
    }
    camel eq pub struct TrackRow {
        id: i64, @null title: String, @null artist: String, @null album: String,
        @null album_artist: String, codec: String, container: String, duration_ms: i64,
        @null bitrate: i64, @null sample_rate: i64, @null bit_depth: i64, @null channels: i64,
        @null genre: String, has_cover: bool, @null cover_hash: String, missing: bool,
        scan_error: bool, @null year: i64, @null track_no: i64, @null track_total: i64,
        @null disc_no: i64, @null disc_total: i64, @null cue_path: String, @null cue_track_no: i64,
        @null cue_start_ms: i64, @null cue_end_ms: i64, size_bytes: i64, mtime: i64,
        added_at: String, writable: bool, path: String,
    }
    camel eq pub struct TrackDetail {
        #[serde(flatten)] row: TrackRow, track_key: String, @null artist_key: String,
        @null artist_id: String, @null album_key: String, @null album_id: String,
        @null comment: String, tags: BTreeMap<String, Vec<String>>,
        @null scan_error_message: String, updated_at: String,
    }
    camel eq pub struct LibraryPage { rows: Vec<TrackRow>, total: i64 }
    #[derive(Copy)]
    camel eq pub struct ViewCounts {
        all: i64, needs_attention: i64, recently_added: i64, missing: i64,
    }
    plain eq pub struct ValueCount { value: String, count: i64 }
    #[derive(Copy)]
    camel eq pub struct MissingCounts {
        title: i64, artist: i64, album: i64, album_artist: i64,
        genre: i64, year: i64, track_no: i64, cover: i64,
    }
    camel eq pub struct Overview {
        total_tracks: i64, by_format: Vec<ValueCount>, missing: MissingCounts,
        total_duration_ms: i64, total_size: i64, @null last_scan_at: String,
    }
    camel eq pub struct AlbumGroup {
        key: String, title: String, artist: String, @null year: i64,
        track_count: i64, duration_ms: i64, added_at: String, has_cover: bool,
    }
    camel eq pub struct ArtistGroup {
        key: String, name: String, variants: Vec<ValueCount>, album_count: i64, track_count: i64,
    }
    camel eq pub struct LibraryRootRow {
        id: i64, path: String, added_at: String, @null last_scan_at: String,
    }
    camel eq pub struct WorklistSummary {
        id: i64,
        name: String,
        position: i64,
        is_default: bool,
        #[serde(default)] kind: WorklistMode,
        #[serde(default, skip_serializing_if = "Option::is_none")] watched_root_path: Option<String>,
        track_count: i64,
        created_at: String,
        updated_at: String,
    }
    plain eq pub struct FileFailure { path: String, code: FileFailureCode, message: String }
    camel eq pub struct ScanReport {
        total_files: i64, added: i64, updated: i64, skipped: i64, failed: i64,
        marked_missing: i64, cancelled: bool, failures: Vec<FileFailure>,
    }
    camel eq pub struct WorklistIdParams { @opt worklist_id: i64 }
    camel eq pub struct ListValuesParams { field: ListField, @opt worklist_id: i64 }
    plain eq pub struct TrackIdsParams { ids: Vec<i64> }
    plain eq pub struct TrackIdParams { id: i64 }
    camel eq pub struct TrackWorklistsParams { track_id: i64 }
    camel eq pub struct TrackWorklistsResult { worklist_ids: Vec<i64> }
    plain eq pub struct PathParams { path: String }
    #[derive(Copy)]
    camel eq pub struct RemovedCount { removed_count: i64 }
    camel eq pub struct CreateWorklistParams {
        name: String,
        @opt insert_at: i64,
        @opt watched_root_path: String,
        @opt column_preset_id: i64,
    }
    camel eq pub struct BindWatchedFolderParams {
        worklist_id: i64,
        watched_root_path: String,
    }
    camel eq pub struct RenameWorklistParams { worklist_id: i64, name: String }
    camel eq pub struct ReorderWorklistsParams { ordered_ids: Vec<i64> }
    camel eq pub struct DuplicateWorklistParams { worklist_id: i64, name: String }
    camel eq pub struct WorklistIdOnlyParams { worklist_id: i64 }
    camel eq pub struct AddPathsParams { worklist_id: i64, paths: Vec<String>, @opt full: bool }
    camel eq pub struct WorklistTracksParams { worklist_id: i64, track_ids: Vec<i64> }
    camel eq pub struct MoveTracksParams {
        from_worklist_id: i64, to_worklist_id: i64, track_ids: Vec<i64>,
    }
    camel eq pub struct ReorderTracksParams { worklist_id: i64, ordered_track_ids: Vec<i64> }
    #[derive(Copy)]
    plain eq pub struct CountResult { count: i64 }
    /// How many of a set of tracks one worklist holds (`AppService::worklist_membership_counts`).
    #[derive(Copy)]
    camel eq pub struct WorklistMembershipCount { worklist_id: i64, track_count: i64 }
    /// One transactional paste of clipboard tracks into a worklist.
    ///
    /// Tracks already in the target stay where they are; the others are inserted, in clipboard
    /// order, directly after `insert_after_track_id` (or at the end when the anchor is absent or
    /// not a member). Either everything happens or nothing does.
    camel eq pub struct PasteTracksParams {
        target_worklist_id: i64,
        source_worklist_id: i64,
        mode: PasteMode,
        track_ids: Vec<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        insert_after_track_id: Option<i64>,
        /// `None`: the anchor is looked up in the target's manual order. `Some`: the target's
        /// members as the table shows them (a subset when filtered, in display order, possibly
        /// sorted by another column).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view_order: Option<Vec<i64>>,
    }
    camel eq pub struct PasteTracksResult {
        target_worklist_id: i64,
        /// Tracks that became members of the target, in clipboard order.
        inserted_track_ids: Vec<i64>,
        /// Memberships a cut removed from the source worklist (0 for a copy).
        removed_from_source: i64,
        /// The target's manual order before the paste, usable as an undo snapshot.
        previous_order: Vec<i64>,
        /// The target's manual order after the paste.
        order: Vec<i64>,
    }
    camel eq pub struct ReorderWorklistParams { worklist_id: i64, reorder: WorklistReorder }
    camel eq pub struct WorklistOrderResult {
        worklist_id: i64,
        /// The manual order the reorder was applied to, read inside its transaction.
        previous_order: Vec<i64>,
        /// The manual order after the reorder.
        order: Vec<i64>,
        /// Members whose stored position was rewritten.
        repositioned_track_ids: Vec<i64>,
    }
}

impl WorklistSummary {
    /// Whether this playlist is bound to a live watched directory (`监听列表`).
    ///
    /// Watched-folder playlists show a leading folder icon on their tab and forbid manual track
    /// additions, paste, drag-in, or manual track removal.
    pub fn is_watched_folder(&self) -> bool {
        self.kind == WorklistMode::WatchedFolder || self.watched_root_path.is_some()
    }
}
