//! Library queries, worklists, roots, selection summaries, and the settings key-value table.
//! Filter SQL follows `electron/backend/db/library-repo.ts` and
//! `listFieldValues` in `electron/backend/service/backend-service.ts`.
//! Methods that run inside `LibraryDatabase::with_transaction` take `&Connection`
//! so they never lock the handle a second time.

use crate::connection::LibraryDatabase;
use crate::identity::{
    CatalogFields, album_key, below_root_patterns, compute_catalog_fields, escape_like,
    split_album_key,
};
use crate::library_stats::library_stats;
use crate::migrations::{FTS_SCHEMA, tracks_secondary_index_batches};
use crate::schema::{
    ALL_ATTENTION_REASONS, ALL_SEARCH_COLUMNS, DatabaseError, DbResult, FTS_MIN_CHARS,
    MAX_QUERY_LIMIT, MAX_SECONDARY_SORTS, MAX_TABLE_QUERY_LIMIT, NewTrack, TrackCoverSource,
    TrackQueryOptions, UpsertReport, now_iso, recently_added_cutoff_iso,
};
use crate::selection_summary::{contiguous_unique_range, summarize_selection_on_conn};
use crate::worklist_order::{
    json_id_array, paste_worklist_tracks_on_conn, reorder_worklist_on_conn,
    worklist_membership_counts_on_conn, worklist_track_ids_on_conn,
};
use rusqlite::types::{ToSql, ToSqlOutput, Value, ValueRef};
use rusqlite::{Connection, OptionalExtension};
use rv_core::{
    AlbumGroup, ArtistGroup, AttentionReason, InvocationMetricsRegistry, LibraryFilters,
    LibraryPage, LibraryQuery, LibraryRootRow, ListField, MetricOp, MissingField, Overview,
    PasteTracksParams, PasteTracksResult, ReorderWorklistParams, SearchColumn, SelectionSummary,
    SortDir, SortField, SortSpec, TrackDetail, TrackRow, ValueCount, ViewCounts,
    WorklistMembershipCount, WorklistMode, WorklistOrderResult, WorklistSummary,
    is_ecmascript_whitespace,
};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

const LIKE_ESCAPE_SQL: &str = r#"ESCAPE '\'"#;

macro_rules! track_row_columns_sql {
    () => {
        r#"
"tracks"."id", "tracks"."title", "tracks"."artist", "tracks"."album", "tracks"."album_artist",
"tracks"."codec", "tracks"."container", "tracks"."duration_ms", "tracks"."bitrate", "tracks"."sample_rate",
"tracks"."bit_depth", "tracks"."channels", "tracks"."genre", "tracks"."has_cover", "tracks"."cover_hash",
"tracks"."missing", ("tracks"."scan_error" IS NOT NULL), "tracks"."year", "tracks"."track_no", "tracks"."track_total",
"tracks"."disc_no", "tracks"."disc_total", "tracks"."cue_path", "tracks"."cue_track_no", "tracks"."cue_start_ms",
"tracks"."cue_end_ms", "tracks"."size", "tracks"."mtime", "tracks"."added_at", "tracks"."writable", "tracks"."path"
"#
    };
}

const TRACK_ROW_SELECT: &str = track_row_columns_sql!();

const TRACK_DETAIL_SELECT: &str = concat!(
    track_row_columns_sql!(),
    r#",
"tracks"."track_key", "tracks"."artist_key", "tracks"."artist_id", "tracks"."album_key", "tracks"."album_id",
"tracks"."comment", "tracks"."tags", "tracks"."updated_at", "tracks"."scan_error"
"#
);

const TRACK_DETAIL_LIGHTWEIGHT_SELECT: &str = concat!(
    track_row_columns_sql!(),
    r#",
"tracks"."track_key", "tracks"."artist_key", "tracks"."artist_id", "tracks"."album_key", "tracks"."album_id",
"tracks"."updated_at"
"#
);

macro_rules! insert_tracks_prefix_sql {
    () => {
        r#"
INSERT INTO "tracks" (
  "path", "track_key", "cue_path", "cue_track_no", "cue_start_ms", "cue_end_ms",
  "size", "mtime", "container", "codec", "duration_ms", "bitrate", "sample_rate",
  "channels", "bit_depth", "title", "artist", "album", "album_artist",
  "artist_key", "artist_spelling", "artist_spelling_fold", "album_fold",
  "group_artist_fold", "album_key", "album_id", "artist_id",
  "genre", "year", "track_no", "track_total", "disc_no", "disc_total", "comment",
  "has_cover", "cover_hash", "tags", "writable", "missing", "scan_error",
  "added_at", "updated_at"
) VALUES (
  ?1, ?2, ?3, ?4, ?5, ?6,
  ?7, ?8, ?9, ?10, ?11, ?12, ?13,
  ?14, ?15, ?16, ?17, ?18, ?19,
  ?20, ?21, ?22, ?23,
  ?24, ?25, ?26, ?27,
  ?28, ?29, ?30, ?31, ?32, ?33, ?34,
  ?35, ?36, ?37, ?38, 0, ?39,
  ?40, ?41
)"#
    };
}

const INSERT_PLAIN_SQL: &str = insert_tracks_prefix_sql!();

macro_rules! upsert_set_and_where_sql {
    ($($col:literal),+ $(,)?) => {
        concat!(
            " ON CONFLICT(\"track_key\") DO UPDATE SET ",
            $("\"", $col, "\" = excluded.\"", $col, "\", ",)+
            "\"missing\" = 0, \"updated_at\" = excluded.\"updated_at\" WHERE \"tracks\".\"missing\" != 0",
            $(" OR \"tracks\".\"", $col, "\" IS NOT excluded.\"", $col, "\"",)+
        )
    };
}

const UPSERT_SQL: &str = concat!(
    insert_tracks_prefix_sql!(),
    upsert_set_and_where_sql!(
        "path",
        "cue_path",
        "cue_track_no",
        "cue_start_ms",
        "cue_end_ms",
        "size",
        "mtime",
        "container",
        "codec",
        "duration_ms",
        "bitrate",
        "sample_rate",
        "channels",
        "bit_depth",
        "title",
        "artist",
        "album",
        "album_artist",
        "artist_key",
        "artist_spelling",
        "artist_spelling_fold",
        "album_fold",
        "group_artist_fold",
        "album_key",
        "album_id",
        "artist_id",
        "genre",
        "year",
        "track_no",
        "track_total",
        "disc_no",
        "disc_total",
        "comment",
        "has_cover",
        "cover_hash",
        "tags",
        "writable",
        "scan_error"
    )
);

#[derive(Clone, Debug)]
enum SqlValue {
    Int(i64),
    Real(f64),
    Text(String),
}

impl ToSql for SqlValue {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        match self {
            Self::Int(value) => value.to_sql(),
            Self::Real(value) => value.to_sql(),
            Self::Text(value) => value.to_sql(),
        }
    }
}

struct FilterSql {
    conditions: Vec<String>,
    params: Vec<SqlValue>,
    has_fts: bool,
    scope_only_worklist_id: Option<i64>,
}

impl FilterSql {
    fn push(&mut self, cond: impl Into<String>, param: SqlValue) {
        self.conditions.push(cond.into());
        self.params.push(param);
    }
}

#[derive(Clone, Debug)]
pub struct LibraryRepository {
    handle: LibraryDatabase,
}

macro_rules! repo_op {
    ($($(#[$meta:meta])* pub fn $name:ident(&self $(, $arg:ident: $ty:ty)*) -> DbResult<$ret:ty> = $kind:ident($op:ident, $callee:expr);)+) => {
        $(
            $(#[$meta])*
            pub fn $name(&self $(, $arg: $ty)*) -> DbResult<$ret> {
                self.$kind(MetricOp::$op, |c, t| $callee(c, t $(, $arg)*))
            }
        )+
    };
}

macro_rules! repo_cached_read {
    ($name:ident, $op:ident, $cache_fn:ident, $callee:ident, ($($arg:ident: $ty:ty),*), $ret:ty) => {
        pub fn $name(&self $(, $arg: $ty)*) -> DbResult<$ret> {
            let rev = self.handle.data_revision();
            self.handle.telemetry().observe_op(MetricOp::$op, || {
                self.handle.stats_cache().$cache_fn(rev $(, $arg)*, || {
                    let t = self.handle.telemetry();
                    self.handle.with_read(|conn| $callee(conn, t $(, $arg)*))
                })
            })
        }
    };
}

impl LibraryRepository {
    pub fn new(handle: LibraryDatabase) -> Self {
        Self { handle }
    }

    pub fn handle(&self) -> &LibraryDatabase {
        &self.handle
    }

    fn read_op<T>(
        &self,
        op: MetricOp,
        f: impl FnOnce(&Connection, &InvocationMetricsRegistry) -> DbResult<T>,
    ) -> DbResult<T> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(op, || self.handle.with_read(|conn| f(conn, telemetry)))
    }

    fn write_op<T>(
        &self,
        op: MetricOp,
        f: impl FnOnce(&mut Connection, &InvocationMetricsRegistry) -> DbResult<T>,
    ) -> DbResult<T> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(op, || self.handle.with_conn_mut(|conn| f(conn, telemetry)))
    }

    fn tx_op<T>(
        &self,
        op: MetricOp,
        f: impl FnOnce(&Connection, &InvocationMetricsRegistry) -> DbResult<T>,
    ) -> DbResult<T> {
        let telemetry = self.handle.telemetry();
        telemetry.observe_op(op, || self.handle.with_transaction(|tx| f(tx, telemetry)))
    }

    pub fn query_tracks(&self, query: &LibraryQuery) -> DbResult<LibraryPage> {
        let rev = self.handle.data_revision();
        self.read_op(MetricOp::DbQueryTracks, |conn, t| {
            query_tracks_on_conn(
                conn,
                t,
                self.handle.stats_cache(),
                rev,
                query,
                MAX_QUERY_LIMIT,
                100,
            )
        })
    }

    /// Lightweight single-pass table query supporting up to `MAX_TABLE_QUERY_LIMIT` rows
    /// without `tags` JSON decoding or `comment` / `scan_error` string allocations.
    pub fn query_tracks_table(&self, query: &LibraryQuery) -> DbResult<LibraryPage> {
        let rev = self.handle.data_revision();
        self.read_op(MetricOp::DbQueryTracks, |conn, t| {
            query_tracks_on_conn(
                conn,
                t,
                self.handle.stats_cache(),
                rev,
                query,
                MAX_TABLE_QUERY_LIMIT,
                MAX_TABLE_QUERY_LIMIT,
            )
        })
    }

    pub fn upsert_tracks(&self, batch: &[NewTrack]) -> DbResult<UpsertReport> {
        if batch.is_empty() {
            return self
                .handle
                .telemetry()
                .observe_op(MetricOp::DbUpsertTracks, || {
                    Ok(UpsertReport {
                        inserted: 0,
                        updated: 0,
                        track_ids_by_key: BTreeMap::new(),
                    })
                });
        }
        self.tx_op(MetricOp::DbUpsertTracks, |tx, t| {
            upsert_tracks_on_conn(tx, t, batch)
        })
    }

    /// [`Self::upsert_tracks`], and when `worklist_id` is set, appends the batch's tracks to
    /// that worklist (batch order, existing members skipped) in the same transaction, so a
    /// scan batch and its worklist membership commit or roll back together.
    pub fn upsert_tracks_into_worklist(
        &self,
        batch: &[NewTrack],
        worklist_id: Option<i64>,
    ) -> DbResult<UpsertReport> {
        let (Some(worklist_id), false) = (worklist_id, batch.is_empty()) else {
            return self.upsert_tracks(batch);
        };
        self.tx_op(MetricOp::DbUpsertTracks, |tx, t| {
            let report = upsert_tracks_on_conn(tx, t, batch)?;
            let ids: Vec<_> = batch
                .iter()
                .filter_map(|item| report.track_ids_by_key.get(&item.track_key).copied())
                .collect();
            append_tracks_to_worklist_unchecked_on_conn(tx, t, worklist_id, &ids)?;
            Ok(report)
        })
    }

    pub fn get_tracks(&self, ids: &[i64]) -> DbResult<Vec<TrackDetail>> {
        self.get_tracks_with_options(ids, TrackQueryOptions::full())
    }

    pub fn get_track_cover_source(&self, track_id: i64) -> DbResult<Option<TrackCoverSource>> {
        let telemetry = self.handle.telemetry();
        self.handle.with_read(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT "path", "size", "mtime", "missing", "has_cover", "cover_hash"
                   FROM "tracks" WHERE "id" = ?1 LIMIT 1"#,
            )?;
            let row = stmt
                .query_row([track_id], |row| {
                    Ok(TrackCoverSource {
                        path: row.get(0)?,
                        size: row.get(1)?,
                        mtime: row.get(2)?,
                        missing: flag(row.get::<_, i64>(3)?),
                        has_cover: flag(row.get::<_, i64>(4)?),
                        cover_hash: row.get(5)?,
                    })
                })
                .optional()?;
            telemetry.record_db_query(usize::from(row.is_some()));
            Ok(row)
        })
    }

    fn summarize_selection_scoped(
        &self,
        worklist_id: Option<i64>,
        track_ids: &[i64],
    ) -> DbResult<SelectionSummary> {
        let revision = self.handle.data_revision();
        let key = (
            worklist_id,
            track_ids.len(),
            rv_core::hash::blake3_i64_slice(track_ids),
        );
        let t = self.handle.telemetry();
        self.handle
            .stats_cache()
            .get_or_compute_selection_summary(revision, key, || {
                self.handle
                    .with_read(|c| summarize_selection_on_conn(c, t, worklist_id, track_ids))
            })
    }

    /// Count, duration, containers, cover and shared tag fields of `track_ids` (repeats count
    /// once; unknown ids are ignored), without decoding `tags` JSON. See `selection_summary`.
    pub fn summarize_selection(&self, track_ids: &[i64]) -> DbResult<SelectionSummary> {
        self.summarize_selection_scoped(None, track_ids)
    }

    /// [`Self::summarize_selection`] restricted to members of `worklist_id`. `NotFound` for an
    /// unknown worklist.
    pub fn summarize_worklist_selection(
        &self,
        worklist_id: i64,
        track_ids: &[i64],
    ) -> DbResult<SelectionSummary> {
        self.summarize_selection_scoped(Some(worklist_id), track_ids)
    }

    pub fn mark_missing_paths(&self, paths: &[String]) -> DbResult<usize> {
        self.tx_op(MetricOp::DbMarkMissingPaths, |tx, t| {
            update_paths(tx, t, paths, 1, r#""missing" = 0"#)
        })
    }

    pub fn unmark_missing_paths(&self, paths: &[String]) -> DbResult<usize> {
        self.tx_op(MetricOp::DbUnmarkMissingPaths, |tx, t| {
            update_paths(tx, t, paths, 0, r#""missing" != 0"#)
        })
    }

    pub fn mark_missing_in_root(&self, root: &str) -> DbResult<usize> {
        self.mark_missing_in_root_with_platform(root, cfg!(windows))
    }

    pub fn managed_track_paths(&self) -> DbResult<Vec<String>> {
        self.read_op(MetricOp::DbManagedTrackPaths, |conn, t| {
            query_vec_cached(
                conn,
                t,
                r#"SELECT DISTINCT "path" FROM "tracks" ORDER BY "path" ASC"#,
                (),
                |row| row.get(0),
            )
        })
    }

    /// Returns `true` if any stored track belongs to an external or embedded CUE sheet.
    pub fn has_cue_tracks(&self) -> DbResult<bool> {
        let telemetry = self.handle.telemetry();
        self.handle.with_read(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT EXISTS(SELECT 1 FROM "tracks" WHERE "cue_path" IS NOT NULL)"#,
            )?;
            let exists = stmt.query_row((), |row| row.get::<_, i64>(0))? != 0;
            telemetry.record_db_query(usize::from(exists));
            Ok(exists)
        })
    }

    /// Deletes every track matching any of `keys` (`"track_key"`) in chunked transactions.
    pub fn remove_tracks_by_keys(&self, keys: &[String]) -> DbResult<usize> {
        if keys.is_empty() {
            return Ok(0);
        }
        self.tx_op(MetricOp::DbRemoveTracks, |tx, t| {
            remove_tracks_by_keys_on_conn(tx, t, keys)
        })
    }

    /// Deletes every embedded-CUE subtrack whose `"path"` and `"cue_path"` both equal `path`.
    pub fn remove_embedded_cue_tracks_for_path(&self, path: &str) -> DbResult<usize> {
        self.tx_op(MetricOp::DbRemoveTracks, |tx, t| {
            let mut stmt =
                tx.prepare_cached(r#"DELETE FROM "tracks" WHERE "path" = ?1 AND "cue_path" = ?1"#)?;
            let deleted = stmt.execute([path])?;
            t.record_db_write(deleted);
            Ok(deleted)
        })
    }

    /// Lists all embedded-CUE `"track_key"` values whose `"path"` and `"cue_path"` equal `path`.
    pub fn list_embedded_cue_track_keys(&self, path: &str) -> DbResult<Vec<String>> {
        let telemetry = self.handle.telemetry();
        self.handle.with_read(|conn| {
            query_vec_cached(
                conn,
                telemetry,
                r#"SELECT "track_key" FROM "tracks" WHERE "path" = ?1 AND "cue_path" = ?1"#,
                [path],
                |row| row.get(0),
            )
        })
    }

    /// View counts for the library or one worklist. Computed with [`Self::overview`] in one
    /// grouped pass and cached until the data changes (see `library_stats`), so text, sort and
    /// filter changes do not recompute them.
    pub fn view_counts(&self, worklist_id: Option<i64>) -> DbResult<ViewCounts> {
        self.handle
            .telemetry()
            .observe_op(MetricOp::DbViewCounts, || {
                library_stats(&self.handle, worklist_id).map(|stats| stats.counts)
            })
    }

    /// Overview for the library or one worklist, from the same cached pass as
    /// [`Self::view_counts`].
    pub fn overview(&self, worklist_id: Option<i64>) -> DbResult<Overview> {
        self.handle
            .telemetry()
            .observe_op(MetricOp::DbOverview, || {
                library_stats(&self.handle, worklist_id).map(|stats| stats.overview)
            })
    }

    /// Times view counts and the overview were computed instead of served from the cache.
    pub fn library_stats_misses(&self) -> u64 {
        self.handle.stats_cache().misses()
    }

    repo_cached_read!(list_field_values, DbListFieldValues, get_or_compute_field_values, list_field_values_on_conn, (field: ListField, worklist_id: Option<i64>), Vec<ValueCount>);
    repo_cached_read!(list_albums, DbListAlbums, get_or_compute_albums, list_albums_on_conn, (worklist_id: Option<i64>), Vec<AlbumGroup>);
    repo_cached_read!(list_artists, DbListArtists, get_or_compute_artists, list_artists_on_conn, (worklist_id: Option<i64>), Vec<ArtistGroup>);

    /// Queries full or tags-free `TrackDetail` rows matching `query`.
    pub fn query_track_details(
        &self,
        query: &LibraryQuery,
        options: TrackQueryOptions,
    ) -> DbResult<Vec<TrackDetail>> {
        self.read_op(MetricOp::DbQueryTracks, |conn, t| {
            query_track_details_on_conn(
                conn,
                t,
                self.handle.stats_cache(),
                self.handle.data_revision(),
                query,
                options,
            )
        })
    }

    repo_op! {
        /// Fetches `TrackDetail` records for `ids`, optionally skipping `tags` JSON parsing
        /// and heavy `comment` / `scan_error` text allocations when `options.include_tags` is false.
        pub fn get_tracks_with_options(&self, ids: &[i64], options: TrackQueryOptions) -> DbResult<Vec<TrackDetail>> = read_op(DbGetTracks, get_tracks_on_conn);
        pub fn mark_missing_in_root_with_platform(&self, root: &str, windows_mode: bool) -> DbResult<usize> = write_op(DbMarkMissingInRoot, mark_missing_in_root_on_conn);
        pub fn remove_tracks(&self, ids: &[i64]) -> DbResult<usize> = tx_op(DbRemoveTracks, remove_tracks_on_conn);
        pub fn album_tracks(&self, key: &str, worklist_id: Option<i64>) -> DbResult<Vec<TrackRow>> = read_op(DbAlbumTracks, album_tracks_on_conn);
        pub fn list_worklists(&self) -> DbResult<Vec<WorklistSummary>> = read_op(DbListWorklists, list_worklists_on_conn);
        pub fn list_track_worklist_ids(&self, track_id: i64) -> DbResult<Vec<i64>> = read_op(DbListTrackWorklistIds, list_track_worklist_ids_on_conn);
        pub fn create_worklist(&self, name: &str, insert_at: Option<i64>) -> DbResult<WorklistSummary> = tx_op(DbCreateWorklist, create_worklist_on_conn);
        pub fn create_watched_worklist(&self, name: &str, root_path: &str, insert_at: Option<i64>) -> DbResult<WorklistSummary> = tx_op(DbCreateWorklist, create_watched_worklist_on_conn);
        pub fn bind_worklist_watched_folder(&self, worklist_id: i64, root_path: &str) -> DbResult<WorklistSummary> = tx_op(DbRenameWorklist, bind_worklist_watched_folder_on_conn);
        pub fn sync_watched_folder_membership(&self, worklist_id: i64) -> DbResult<WorklistSummary> = tx_op(DbAddTracksToWorklist, sync_watched_folder_membership_on_conn);
        pub fn rename_worklist(&self, worklist_id: i64, name: &str) -> DbResult<WorklistSummary> = write_op(DbRenameWorklist, rename_worklist_on_conn);
        pub fn reorder_worklists(&self, ordered_ids: &[i64]) -> DbResult<()> = tx_op(DbReorderWorklists, reorder_worklists_on_conn);
        pub fn duplicate_worklist(&self, source_id: i64, new_name: &str) -> DbResult<WorklistSummary> = tx_op(DbDuplicateWorklist, duplicate_worklist_on_conn);
        pub fn clear_worklist(&self, worklist_id: i64) -> DbResult<()> = tx_op(DbClearWorklist, clear_worklist_on_conn);
        pub fn delete_worklist(&self, worklist_id: i64) -> DbResult<()> = write_op(DbDeleteWorklist, delete_worklist_on_conn);
        pub fn add_tracks_to_worklist(&self, worklist_id: i64, track_ids: &[i64]) -> DbResult<usize> = tx_op(DbAddTracksToWorklist, add_tracks_to_worklist_on_conn);
        pub fn remove_tracks_from_worklist(&self, worklist_id: i64, track_ids: &[i64]) -> DbResult<usize> = tx_op(DbRemoveTracksFromWorklist, remove_tracks_from_worklist_on_conn);
        pub fn reorder_worklist_tracks(&self, worklist_id: i64, ordered_track_ids: &[i64]) -> DbResult<()> = tx_op(DbReorderWorklistTracks, reorder_worklist_tracks_on_conn);
        /// Every member of `worklist_id` in manual order (`position`, then `track_id`), ids only.
        /// `NotFound` when the worklist does not exist.
        pub fn worklist_track_ids(&self, worklist_id: i64) -> DbResult<Vec<i64>> = read_op(DbWorklistTrackIds, worklist_track_ids_on_conn);
        /// The ids of every track `query` matches, in the order [`Self::query_tracks_table`] pages
        /// them (same view, text, filter, scope and sort semantics). `limit` and `offset` are
        /// ignored: the whole result is returned.
        pub fn query_track_ids(&self, query: &LibraryQuery) -> DbResult<Vec<i64>> = read_op(DbQueryTrackIds, query_track_ids_on_conn);
        /// For every worklist holding any of `track_ids`, how many of them it holds, ordered by
        /// worklist id. Repeated ids count once; unknown ids are ignored. One statement for any
        /// number of ids.
        pub fn worklist_membership_counts(&self, track_ids: &[i64]) -> DbResult<Vec<WorklistMembershipCount>> = read_op(DbWorklistMembershipCounts, worklist_membership_counts_on_conn);
        /// Pastes clipboard tracks into a worklist in one transaction; see [`PasteTracksParams`].
        pub fn paste_worklist_tracks(&self, params: &PasteTracksParams) -> DbResult<PasteTracksResult> = tx_op(DbPasteWorklistTracks, paste_worklist_tracks_on_conn);
        /// Validates `params` against the live membership and applies the new manual order in one
        /// transaction, rewriting as few positions as possible; see `worklist_order`.
        pub fn reorder_worklist(&self, params: &ReorderWorklistParams) -> DbResult<WorklistOrderResult> = tx_op(DbApplyWorklistOrder, reorder_worklist_on_conn);
        pub fn list_library_roots(&self) -> DbResult<Vec<LibraryRootRow>> = read_op(DbListLibraryRoots, list_library_roots_on_conn);
        pub fn upsert_library_root(&self, root_path: &str) -> DbResult<LibraryRootRow> = write_op(DbUpsertLibraryRoot, upsert_library_root_on_conn);
        pub fn update_root_last_scan(&self, root_path: &str, scanned_at_iso: &str) -> DbResult<()> = write_op(DbUpdateRootLastScan, update_root_last_scan_on_conn);
        pub fn remove_library_root(&self, root_path: &str) -> DbResult<usize> = write_op(DbRemoveLibraryRoot, remove_library_root_on_conn);
    }

    pub fn move_tracks_between_worklists(
        &self,
        from_worklist_id: i64,
        to_worklist_id: i64,
        track_ids: &[i64],
    ) -> DbResult<usize> {
        if from_worklist_id == to_worklist_id {
            return self
                .handle
                .telemetry()
                .observe_op(MetricOp::DbMoveTracksBetweenWorklists, || Ok(0));
        }
        self.tx_op(MetricOp::DbMoveTracksBetweenWorklists, |tx, t| {
            get_worklist_or_throw(tx, t, from_worklist_id)?;
            let added = add_tracks_to_worklist_on_conn(tx, t, to_worklist_id, track_ids)?;
            remove_tracks_from_worklist_on_conn(tx, t, from_worklist_id, track_ids)?;
            Ok(added)
        })
    }

    /// The first of `track_ids` (in order) that is not a member of `worklist_id`, checked 400
    /// ids per statement however many are passed; `None` when all are members.
    pub fn first_non_member(&self, worklist_id: i64, track_ids: &[i64]) -> DbResult<Option<i64>> {
        const CHUNK_SIZE: usize = 400;
        let telemetry = self.handle.telemetry();
        self.handle.with_read(|conn| {
            for chunk in track_ids.chunks(CHUNK_SIZE) {
                let sql = format!(
                    r#"SELECT "track_id" FROM "worklist_tracks" WHERE "worklist_id" = ? AND "track_id" IN ({})"#,
                    placeholders(chunk.len())
                );
                let mut statement = conn.prepare_cached(&sql)?;
                let params = std::iter::once(worklist_id).chain(chunk.iter().copied());
                let rows = statement.query_map(rusqlite::params_from_iter(params), |row| {
                    row.get::<_, i64>(0)
                })?;
                let mut present = HashSet::with_capacity(chunk.len());
                for row in rows {
                    present.insert(row?);
                }
                telemetry.record_db_query(present.len());
                if let Some(&missing) = chunk.iter().find(|id| !present.contains(id)) {
                    return Ok(Some(missing));
                }
            }
            Ok(None)
        })
    }

    /// Every member of `worklist_id`, unordered. Empty for an unknown worklist.
    pub fn worklist_member_set(&self, worklist_id: i64) -> DbResult<HashSet<i64>> {
        let telemetry = self.handle.telemetry();
        self.handle.with_read(|conn| {
            let mut statement = conn.prepare_cached(
                r#"SELECT "track_id" FROM "worklist_tracks" WHERE "worklist_id" = ?1"#,
            )?;
            let rows = statement.query_map([worklist_id], |row| row.get::<_, i64>(0))?;
            let mut members = HashSet::new();
            for row in rows {
                members.insert(row?);
            }
            telemetry.record_db_query(members.len());
            Ok(members)
        })
    }

    pub fn get_setting(&self, key: &str) -> DbResult<Option<String>> {
        self.read_op(MetricOp::DbGetSetting, |conn, t| {
            let value = get_setting_on_conn(conn, key)?;
            t.record_db_query(usize::from(value.is_some()));
            Ok(value)
        })
    }

    pub fn set_setting(&self, key: &str, json_value: &str) -> DbResult<()> {
        self.write_op(MetricOp::DbSetSetting, |conn, t| {
            set_setting_on_conn(conn, key, json_value)?;
            t.record_db_write(1);
            Ok(())
        })
    }

    pub fn delete_setting(&self, key: &str) -> DbResult<usize> {
        self.write_op(MetricOp::DbDeleteSetting, |conn, t| {
            let deleted = delete_setting_on_conn(conn, key)?;
            t.record_db_write(deleted);
            Ok(deleted)
        })
    }
}

pub(crate) fn query_vec_cached<T, P, F>(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    sql: &str,
    params: P,
    map: F,
) -> DbResult<Vec<T>>
where
    P: rusqlite::Params,
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    query_vec_cached_cap(conn, telemetry, sql, params, 0, map)
}

fn query_vec_cached_cap<T, P, F>(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    sql: &str,
    params: P,
    capacity: usize,
    mut map: F,
) -> DbResult<Vec<T>>
where
    P: rusqlite::Params,
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query(params)?;
    let mut out = Vec::with_capacity(capacity);
    while let Some(row) = rows.next()? {
        out.push(map(row)?);
    }
    telemetry.record_db_query(out.len());
    Ok(out)
}

pub(crate) fn flag(value: i64) -> bool {
    value != 0
}

fn read_track_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackRow> {
    Ok(TrackRow {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        album_artist: row.get(4)?,
        codec: row.get(5)?,
        container: row.get(6)?,
        duration_ms: row.get(7)?,
        bitrate: row.get(8)?,
        sample_rate: row.get(9)?,
        bit_depth: row.get(10)?,
        channels: row.get(11)?,
        genre: row.get(12)?,
        has_cover: flag(row.get(13)?),
        cover_hash: row.get(14)?,
        missing: flag(row.get(15)?),
        scan_error: flag(row.get(16)?),
        year: row.get(17)?,
        track_no: row.get(18)?,
        track_total: row.get(19)?,
        disc_no: row.get(20)?,
        disc_total: row.get(21)?,
        cue_path: row.get(22)?,
        cue_track_no: row.get(23)?,
        cue_start_ms: row.get(24)?,
        cue_end_ms: row.get(25)?,
        size_bytes: row.get(26)?,
        mtime: row.get(27)?,
        added_at: row.get(28)?,
        writable: flag(row.get(29)?),
        path: row.get(30)?,
    })
}

fn parse_tags_fast(raw: &str) -> Option<BTreeMap<String, Vec<String>>> {
    let b = raw.as_bytes();
    let mut i = 0;
    let ws = |i: &mut usize| {
        while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    };
    let expect = |i: &mut usize, ch: u8| -> Option<()> {
        ws(i);
        (*b.get(*i)? == ch).then(|| *i += 1)
    };
    let read_str = |i: &mut usize| -> Option<&str> {
        expect(i, b'"')?;
        let start = *i;
        let rel = b[start..]
            .iter()
            .position(|&c| c == b'"' || c == b'\\' || c < 0x20)?;
        (b[start + rel] == b'"').then(|| {
            *i = start + rel + 1;
            &raw[start..start + rel]
        })
    };
    expect(&mut i, b'{')?;
    let mut map = BTreeMap::new();
    ws(&mut i);
    if b.get(i) == Some(&b'}') {
        i += 1;
        ws(&mut i);
        return (i == b.len()).then_some(map);
    }
    loop {
        let key = read_str(&mut i)?;
        expect(&mut i, b':')?;
        expect(&mut i, b'[')?;
        ws(&mut i);
        let vals = if b.get(i) == Some(&b']') {
            i += 1;
            Vec::new()
        } else {
            let mut vals = vec![read_str(&mut i)?.to_owned()];
            loop {
                ws(&mut i);
                match b.get(i) {
                    Some(&b',') => {
                        i += 1;
                        vals.push(read_str(&mut i)?.to_owned());
                    }
                    Some(&b']') => {
                        i += 1;
                        break;
                    }
                    _ => return None,
                }
            }
            vals
        };
        map.insert(key.to_owned(), vals);
        ws(&mut i);
        match b.get(i) {
            Some(&b',') => i += 1,
            Some(&b'}') => {
                i += 1;
                break;
            }
            _ => return None,
        }
    }
    ws(&mut i);
    (i == b.len()).then_some(map)
}

pub(crate) fn parse_tags(raw: &str) -> BTreeMap<String, Vec<String>> {
    if raw == "{}" || raw.is_empty() {
        return BTreeMap::new();
    }
    parse_tags_fast(raw).unwrap_or_else(|| serde_json::from_str(raw).unwrap_or_default())
}

fn read_track_detail_with_options(
    row: &rusqlite::Row<'_>,
    include_tags: bool,
) -> rusqlite::Result<TrackDetail> {
    let track_row = read_track_row(row)?;
    let (comment, tags, updated_at, scan_error_message) = if include_tags {
        let tags_raw = row.get_ref(37)?.as_str()?;
        (
            row.get(36)?,
            parse_tags(tags_raw),
            row.get(38)?,
            row.get(39)?,
        )
    } else {
        (None, BTreeMap::new(), row.get(36)?, None)
    };
    Ok(TrackDetail {
        row: track_row,
        track_key: row.get(31)?,
        artist_key: row.get(32)?,
        artist_id: row.get(33)?,
        album_key: row.get(34)?,
        album_id: row.get(35)?,
        comment,
        tags,
        scan_error_message,
        updated_at,
    })
}

fn attention_sql(reason: AttentionReason) -> &'static str {
    match reason {
        AttentionReason::MissingFile => r#""tracks"."missing" != 0"#,
        AttentionReason::Unreadable => r#""tracks"."scan_error" IS NOT NULL"#,
        AttentionReason::NoCover => r#""tracks"."has_cover" = 0"#,
        AttentionReason::NoTitle => r#"("tracks"."title" IS NULL OR "tracks"."title" = '')"#,
        AttentionReason::NoArtist => r#"("tracks"."artist" IS NULL OR "tracks"."artist" = '')"#,
        AttentionReason::NoAlbum => r#"("tracks"."album" IS NULL OR "tracks"."album" = '')"#,
    }
}

fn missing_field_sql(field: MissingField) -> &'static str {
    match field {
        MissingField::Title => r#"("tracks"."title" IS NULL OR "tracks"."title" = '')"#,
        MissingField::Artist => r#"("tracks"."artist" IS NULL OR "tracks"."artist" = '')"#,
        MissingField::Album => r#"("tracks"."album" IS NULL OR "tracks"."album" = '')"#,
        MissingField::AlbumArtist => {
            r#"("tracks"."album_artist" IS NULL OR "tracks"."album_artist" = '')"#
        }
        MissingField::Genre => r#"("tracks"."genre" IS NULL OR "tracks"."genre" = '')"#,
        MissingField::Year => r#""tracks"."year" IS NULL"#,
        MissingField::TrackNo => r#""tracks"."track_no" IS NULL"#,
        MissingField::Cover => r#""tracks"."has_cover" = 0"#,
    }
}

fn search_column_sql(column: SearchColumn) -> &'static str {
    match column {
        SearchColumn::Title => "title",
        SearchColumn::Artist => "artist",
        SearchColumn::Album => "album",
        SearchColumn::AlbumArtist => "album_artist",
        SearchColumn::Genre => "genre",
        SearchColumn::Path => "path",
    }
}

fn sort_expr_sql(field: SortField) -> &'static str {
    match field {
        SortField::Title => r#""tracks"."title""#,
        SortField::Artist => r#""tracks"."artist""#,
        SortField::Album => r#""tracks"."album""#,
        SortField::AlbumArtist => r#""tracks"."album_artist""#,
        SortField::Duration => r#""tracks"."duration_ms""#,
        SortField::Format => r#""tracks"."container""#,
        SortField::AddedAt => r#""tracks"."added_at""#,
        SortField::Path => r#""tracks"."path""#,
        SortField::Year => r#""tracks"."year""#,
        SortField::DiscNo => r#""tracks"."disc_no""#,
        SortField::TrackNo => r#""tracks"."track_no""#,
        SortField::WorklistPosition => r#""worklist_tracks"."position""#,
    }
}

fn sort_clause(sort: &SortSpec) -> String {
    let dir = match sort.dir {
        SortDir::Desc => "DESC",
        SortDir::Asc => "ASC",
    };
    format!("{} {dir}", sort_expr_sql(sort.field))
}

fn to_fts_phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

fn is_tag_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-')
}

pub(crate) fn placeholders(count: usize) -> Cow<'static, str> {
    if count == 500 {
        // Common chunk size; avoid repeated Vec join on bulk queries.
        static P500: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Cow::Borrowed(P500.get_or_init(|| vec!["?"; 500].join(", ")));
    }
    if count == 400 {
        static P400: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return Cow::Borrowed(P400.get_or_init(|| vec!["?"; 400].join(", ")));
    }
    let mut out = String::with_capacity(count.saturating_mul(3));
    for idx in 0..count {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push('?');
    }
    Cow::Owned(out)
}

fn scope_sql(worklist_id: Option<i64>, sql: &mut FilterSql) {
    if let Some(id) = worklist_id {
        sql.conditions.push(
            r#"EXISTS (
        SELECT 1 FROM "worklist_tracks" "wt"
        WHERE "wt"."worklist_id" = ? AND "wt"."track_id" = "tracks"."id"
      )"#
            .to_owned(),
        );
        sql.params.push(SqlValue::Int(id));
    }
}

fn apply_filters(
    query: &LibraryQuery,
    cutoff_iso: &str,
    skip_worklist_exists: bool,
) -> DbResult<FilterSql> {
    let mut sql = FilterSql {
        conditions: Vec::new(),
        params: Vec::new(),
        has_fts: false,
        scope_only_worklist_id: None,
    };
    if !skip_worklist_exists {
        scope_sql(query.worklist_id, &mut sql);
    }

    match query.view.unwrap_or(rv_core::LibraryView::All) {
        rv_core::LibraryView::All => {}
        rv_core::LibraryView::Missing => {
            sql.conditions.push(r#""tracks"."missing" != 0"#.to_owned());
        }
        rv_core::LibraryView::RecentlyAdded => {
            sql.conditions
                .push(r#""tracks"."added_at" >= ?"#.to_owned());
            sql.params.push(SqlValue::Text(cutoff_iso.to_owned()));
        }
        rv_core::LibraryView::NeedsAttention => {
            let union = ALL_ATTENTION_REASONS
                .iter()
                .map(|reason| attention_sql(*reason))
                .collect::<Vec<_>>()
                .join(" OR ");
            sql.conditions.push(format!("({union})"));
        }
    }

    let raw_text = query.text.as_deref().unwrap_or("");
    let stripped: Cow<'_, str> = if raw_text.contains('\0') {
        Cow::Owned(raw_text.replace('\0', ""))
    } else {
        Cow::Borrowed(raw_text)
    };
    let cleaned = stripped.trim_matches(is_ecmascript_whitespace);
    if !cleaned.is_empty() {
        let fields: &[SearchColumn] = match query.search_fields.as_deref() {
            Some(fields) if !fields.is_empty() => fields,
            _ => &ALL_SEARCH_COLUMNS,
        };
        if cleaned.encode_utf16().count() >= FTS_MIN_CHARS {
            let phrase = to_fts_phrase(cleaned);
            let match_expr = if fields.len() == ALL_SEARCH_COLUMNS.len() {
                phrase
            } else {
                let cols = fields
                    .iter()
                    .map(|column| search_column_sql(*column))
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{{{cols}}} : {phrase}")
            };
            sql.conditions.push(
                r#""tracks"."id" IN (SELECT "rowid" FROM "tracks_fts" WHERE "tracks_fts" MATCH ?)"#
                    .to_owned(),
            );
            sql.params.push(SqlValue::Text(match_expr));
            sql.has_fts = true;
        } else {
            let pattern = format!("%{}%", escape_like(cleaned));
            let mut likes = Vec::with_capacity(fields.len());
            for column in fields {
                likes.push(format!(
                    r#""tracks"."{}" LIKE ? {LIKE_ESCAPE_SQL}"#,
                    search_column_sql(*column)
                ));
                sql.params.push(SqlValue::Text(pattern.clone()));
            }
            sql.conditions.push(format!("({})", likes.join(" OR ")));
        }
    }

    if let Some(filters) = query.filters.as_ref() {
        push_filter_clauses(&mut sql, filters)?;
    }
    let scope_only_count = usize::from(!skip_worklist_exists);
    sql.scope_only_worklist_id = (!sql.has_fts && sql.conditions.len() == scope_only_count)
        .then_some(query.worklist_id)
        .flatten();
    Ok(sql)
}

fn push_filter_clauses(sql: &mut FilterSql, filters: &LibraryFilters) -> DbResult<()> {
    if let Some(format) = &filters.format {
        sql.push(
            r#""tracks"."container" = ?"#,
            SqlValue::Text(format.clone()),
        );
    }
    if let Some(formats) = &filters.formats
        && !formats.is_empty()
    {
        sql.conditions.push(format!(
            r#"lower("tracks"."container") IN ({})"#,
            placeholders(formats.len())
        ));
        sql.params
            .extend(formats.iter().map(|v| SqlValue::Text(v.to_lowercase())));
    }
    if let Some(codec) = &filters.codec {
        sql.push(r#""tracks"."codec" = ?"#, SqlValue::Text(codec.clone()));
    }
    if let Some(prefix) = &filters.path_prefix {
        sql.push(
            format!(r#""tracks"."path" LIKE ? {LIKE_ESCAPE_SQL}"#),
            SqlValue::Text(format!("{}%", escape_like(prefix))),
        );
    }
    if let Some(has_cover) = filters.has_cover {
        sql.push(
            r#""tracks"."has_cover" = ?"#,
            SqlValue::Int(i64::from(has_cover)),
        );
    }
    if let Some(v) = filters.min_bitrate {
        sql.push(r#""tracks"."bitrate" >= ?"#, SqlValue::Real(v));
    }
    if let Some(v) = filters.max_bitrate {
        sql.push(r#""tracks"."bitrate" <= ?"#, SqlValue::Real(v));
    }
    if let Some(v) = filters.min_year {
        sql.push(r#""tracks"."year" >= ?"#, SqlValue::Int(v));
    }
    if let Some(v) = filters.max_year {
        sql.push(r#""tracks"."year" <= ?"#, SqlValue::Int(v));
    }
    if let Some(fields) = &filters.missing_fields {
        sql.conditions
            .extend(fields.iter().map(|f| missing_field_sql(*f).to_owned()));
    }
    if let Some(tags) = &filters.missing_tags {
        for raw_key in tags {
            let key = raw_key
                .trim_matches(is_ecmascript_whitespace)
                .to_uppercase();
            if !is_tag_key(&key) {
                return Err(DatabaseError::invalid_input(format!(
                    "Invalid tag key filter: {raw_key}"
                )));
            }
            let json_path = format!("$.{key}");
            sql.conditions.push(
                r#"(json_type("tracks"."tags", ?) IS NULL OR json_type("tracks"."tags", ?) = 'null' OR (json_type("tracks"."tags", ?) = 'text' AND json_extract("tracks"."tags", ?) = '') OR (json_type("tracks"."tags", ?) = 'array' AND NOT EXISTS (SELECT 1 FROM json_each("tracks"."tags", ?) "je" WHERE "je"."value" IS NOT NULL AND "je"."value" != '')))"#
                    .to_owned(),
            );
            sql.params
                .extend((0..6).map(|_| SqlValue::Text(json_path.clone())));
        }
    }
    if let Some(attention) = &filters.attention
        && !attention.is_empty()
    {
        let union = attention
            .iter()
            .map(|r| attention_sql(*r))
            .collect::<Vec<_>>()
            .join(" OR ");
        sql.conditions.push(format!("({union})"));
    }
    Ok(())
}

fn where_clause(filter: &FilterSql) -> String {
    if filter.conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", filter.conditions.join(" AND "))
    }
}

const DEFAULT_SORTS: [SortSpec; 4] = [
    SortSpec {
        field: SortField::Artist,
        dir: SortDir::Asc,
    },
    SortSpec {
        field: SortField::Album,
        dir: SortDir::Asc,
    },
    SortSpec {
        field: SortField::DiscNo,
        dir: SortDir::Asc,
    },
    SortSpec {
        field: SortField::TrackNo,
        dir: SortDir::Asc,
    },
];

fn resolve_sorts(query: &LibraryQuery) -> DbResult<Vec<SortSpec>> {
    let then_by_len = query.then_by.as_ref().map_or(0, Vec::len);
    if then_by_len > MAX_SECONDARY_SORTS {
        return Err(DatabaseError::invalid_input(format!(
            "thenBy cannot exceed {MAX_SECONDARY_SORTS} sort keys"
        )));
    }
    let sorts = if let Some(sort) = query.sort {
        let mut sorts = Vec::with_capacity(1 + then_by_len);
        sorts.push(sort);
        if let Some(then_by) = &query.then_by {
            sorts.extend_from_slice(then_by);
        }
        sorts
    } else if let Some(then_by) = &query.then_by
        && !then_by.is_empty()
    {
        then_by.clone()
    } else {
        DEFAULT_SORTS.to_vec()
    };
    if sorts
        .iter()
        .any(|sort| sort.field == SortField::WorklistPosition)
        && query.worklist_id.is_none()
    {
        return Err(DatabaseError::invalid_input(
            "worklistId is required when sorting by worklist_position",
        ));
    }
    Ok(sorts)
}

fn count_filtered_tracks(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    filter: &FilterSql,
    where_sql: &str,
) -> DbResult<i64> {
    if let Some(worklist_id) = filter.scope_only_worklist_id {
        let mut stmt = conn.prepare_cached(
            r#"SELECT COUNT(*) FROM "worklist_tracks" "wt" CROSS JOIN "tracks" "t" ON "t"."id" = "wt"."track_id" WHERE "wt"."worklist_id" = ?1"#,
        )?;
        let count: i64 = stmt.query_row([worklist_id], |row| row.get(0))?;
        telemetry.record_db_query(1);
        return Ok(count.max(0));
    }
    if filter.has_fts && filter.conditions.len() == 1 {
        let mut stmt = conn
            .prepare_cached(r#"SELECT COUNT(*) FROM "tracks_fts" WHERE "tracks_fts" MATCH ?1"#)?;
        let count: i64 = stmt
            .query_row(rusqlite::params_from_iter(filter.params.iter()), |row| {
                row.get(0)
            })?;
        telemetry.record_db_query(1);
        return Ok(count.max(0));
    }
    let count_sql = format!(r#"SELECT COUNT(*) AS "cnt" FROM "tracks"{where_sql}"#);
    let mut stmt = conn.prepare_cached(&count_sql)?;
    let count: i64 = stmt.query_row(rusqlite::params_from_iter(filter.params.iter()), |row| {
        row.get(0)
    })?;
    telemetry.record_db_query(1);
    Ok(count.max(0))
}

/// The unpaged parts of a track query: its filter, `WHERE`, worklist join, `ORDER BY` and the
/// parameters for the join and filter, in that order.
struct OrderedQuerySql {
    filter: FilterSql,
    where_sql: String,
    join_sql: &'static str,
    order: String,
    params: Vec<SqlValue>,
}

fn ordered_query_sql(query: &LibraryQuery) -> DbResult<OrderedQuerySql> {
    let sorts = resolve_sorts(query)?;
    let has_worklist_join = query.worklist_id.is_some()
        && sorts
            .iter()
            .any(|sort| sort.field == SortField::WorklistPosition);
    let cutoff = if query.view == Some(rv_core::LibraryView::RecentlyAdded) {
        recently_added_cutoff_iso()
    } else {
        String::new()
    };
    let filter = apply_filters(query, &cutoff, has_worklist_join)?;
    let where_sql = where_clause(&filter);

    let tie_breaker = if has_worklist_join {
        r#""worklist_tracks"."track_id" ASC"#
    } else {
        r#""tracks"."id" ASC"#
    };
    let order = sorts
        .iter()
        .map(sort_clause)
        .chain(std::iter::once(tie_breaker.to_owned()))
        .collect::<Vec<_>>()
        .join(", ");

    let mut params = Vec::with_capacity(filter.params.len() + 3);
    let join_sql = if has_worklist_join {
        if let Some(worklist_id) = query.worklist_id {
            params.push(SqlValue::Int(worklist_id));
            r#" INNER JOIN "worklist_tracks" ON "worklist_tracks"."track_id" = "tracks"."id" AND "worklist_tracks"."worklist_id" = ?"#
        } else {
            ""
        }
    } else {
        ""
    };
    params.extend(filter.params.iter().cloned());
    Ok(OrderedQuerySql {
        filter,
        where_sql,
        join_sql,
        order,
        params,
    })
}

fn prepare_query_sql(
    query: &LibraryQuery,
    max_limit: i64,
    default_limit: i64,
) -> DbResult<(
    FilterSql,
    String,
    Vec<SqlValue>,
    i64,
    i64,
    i64,
    &'static str,
    String,
)> {
    let OrderedQuerySql {
        filter,
        where_sql,
        join_sql,
        order,
        mut params,
    } = ordered_query_sql(query)?;
    let requested_limit = query.limit.unwrap_or(default_limit);
    let effective_limit = requested_limit.clamp(1, max_limit);
    let offset = query.offset.unwrap_or(0).max(0);
    params.push(SqlValue::Int(effective_limit));
    params.push(SqlValue::Int(offset));

    Ok((
        filter,
        where_sql,
        params,
        requested_limit,
        effective_limit,
        offset,
        join_sql,
        order,
    ))
}

fn query_track_ids_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    query: &LibraryQuery,
) -> DbResult<Vec<i64>> {
    let OrderedQuerySql {
        where_sql,
        join_sql,
        order,
        params,
        ..
    } = ordered_query_sql(query)?;
    let sql =
        format!(r#"SELECT "tracks"."id" FROM "tracks"{join_sql}{where_sql} ORDER BY {order}"#);
    query_vec_cached(
        conn,
        telemetry,
        &sql,
        rusqlite::params_from_iter(params.iter()),
        |row| row.get(0),
    )
}

fn query_hint_cap(
    cache: &crate::library_stats::StatsCache,
    revision: u64,
    filter: &FilterSql,
    effective_limit: i64,
    offset: i64,
) -> usize {
    let known_total = if filter.conditions.is_empty() {
        cache.get_total_count(revision, None)
    } else {
        filter
            .scope_only_worklist_id
            .and_then(|wl_id| cache.get_total_count(revision, Some(wl_id)))
    };
    let cap_limit = known_total
        .map_or(effective_limit.min(1024), |total| {
            effective_limit.min(total.saturating_sub(offset).max(0))
        })
        .min(MAX_TABLE_QUERY_LIMIT);
    usize::try_from(cap_limit).unwrap_or(0)
}

fn query_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    cache: &crate::library_stats::StatsCache,
    revision: u64,
    query: &LibraryQuery,
    max_limit: i64,
    default_limit: i64,
) -> DbResult<LibraryPage> {
    let (filter, where_sql, params, requested_limit, effective_limit, offset, join_sql, order) =
        prepare_query_sql(query, max_limit, default_limit)?;

    let resolve_total = |filter: FilterSql| -> DbResult<i64> {
        let count_filter = if join_sql.is_empty() {
            filter
        } else {
            let cutoff = if query.view == Some(rv_core::LibraryView::RecentlyAdded) {
                recently_added_cutoff_iso()
            } else {
                String::new()
            };
            apply_filters(query, &cutoff, false)?
        };
        let cache_scope = if count_filter.conditions.is_empty() {
            Some(None)
        } else {
            count_filter.scope_only_worklist_id.map(Some)
        };
        if let Some(scope) = cache_scope
            && let Some(cached) = cache.get_total_count(revision, scope)
        {
            return Ok(cached);
        }
        let count_where = where_clause(&count_filter);
        let total = count_filtered_tracks(conn, telemetry, &count_filter, &count_where)?;
        if let Some(scope) = cache_scope {
            cache.put_total_count(revision, scope, total);
        }
        Ok(total)
    };

    if requested_limit == 0 {
        return Ok(LibraryPage {
            rows: Vec::new(),
            total: resolve_total(filter)?,
        });
    }

    let data_sql = format!(
        "SELECT {TRACK_ROW_SELECT} FROM \"tracks\"{join_sql}{where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
    );
    let hint_cap = query_hint_cap(cache, revision, &filter, effective_limit, offset);
    let rows = query_vec_cached_cap(
        conn,
        telemetry,
        &data_sql,
        rusqlite::params_from_iter(params.iter()),
        hint_cap,
        read_track_row,
    )?;

    let row_count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let total = if row_count < effective_limit && (offset == 0 || row_count > 0) {
        offset.saturating_add(row_count)
    } else {
        resolve_total(filter)?
    };
    Ok(LibraryPage { rows, total })
}

fn query_track_details_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    cache: &crate::library_stats::StatsCache,
    revision: u64,
    query: &LibraryQuery,
    options: TrackQueryOptions,
) -> DbResult<Vec<TrackDetail>> {
    let (filter, where_sql, params, requested_limit, effective_limit, offset, join_sql, order) =
        prepare_query_sql(query, MAX_TABLE_QUERY_LIMIT, MAX_TABLE_QUERY_LIMIT)?;
    if requested_limit == 0 {
        return Ok(Vec::new());
    }
    let select = if options.include_tags {
        TRACK_DETAIL_SELECT
    } else {
        TRACK_DETAIL_LIGHTWEIGHT_SELECT
    };
    let data_sql = format!(
        "SELECT {select} FROM \"tracks\"{join_sql}{where_sql} ORDER BY {order} LIMIT ? OFFSET ?"
    );
    let hint_cap = query_hint_cap(cache, revision, &filter, effective_limit, offset);
    query_vec_cached_cap(
        conn,
        telemetry,
        &data_sql,
        rusqlite::params_from_iter(params.iter()),
        hint_cap,
        |row| read_track_detail_with_options(row, options.include_tags),
    )
}

type CatalogCacheKey<'a> = (Option<&'a str>, Option<&'a str>, Option<&'a str>);

fn lookup_existing_track_ids_on_conn<'a>(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    batch: &'a [NewTrack],
) -> DbResult<(usize, bool, HashMap<&'a str, i64>)> {
    let mut table_count = conn.prepare_cached(r#"SELECT COUNT(*) FROM "tracks""#)?;
    let existing_rows = usize::try_from(table_count.query_row((), |row| row.get::<_, i64>(0))?)
        .unwrap_or(usize::MAX);
    telemetry.record_db_query(0);

    let mut seen: HashSet<&'a str> = HashSet::with_capacity(batch.len());
    let mut unique_keys = Vec::with_capacity(batch.len());
    let mut has_intra_batch_duplicates = false;
    for item in batch {
        if seen.insert(item.track_key.as_str()) {
            unique_keys.push(item.track_key.as_str());
        } else {
            has_intra_batch_duplicates = true;
        }
    }

    if existing_rows == 0 {
        return Ok((0, has_intra_batch_duplicates, HashMap::new()));
    }

    let mut existing = HashMap::with_capacity(unique_keys.len());
    for chunk in unique_keys.chunks(400) {
        let sql = format!(
            r#"SELECT "track_key", "id" FROM "tracks" WHERE "track_key" IN ({})"#,
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        let mut read = 0usize;
        while let Some(row) = rows.next()? {
            let key_str = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
            let id: i64 = row.get(1)?;
            if let Some(&borrowed_key) = seen.get(key_str) {
                existing.insert(borrowed_key, id);
            }
            read += 1;
        }
        telemetry.record_db_query(read);
    }
    Ok((existing_rows, has_intra_batch_duplicates, existing))
}

fn execute_track_write<'a>(
    stmt: &mut rusqlite::CachedStatement<'_>,
    item: &'a NewTrack,
    catalog_cache: &mut HashMap<CatalogCacheKey<'a>, CatalogFields>,
    tags_buf: &mut Vec<u8>,
    now: &str,
) -> DbResult<()> {
    let cache_key = (
        item.artist.as_deref(),
        item.album.as_deref(),
        item.album_artist.as_deref(),
    );
    let catalog = catalog_cache.entry(cache_key).or_insert_with(|| {
        compute_catalog_fields(
            item.artist.as_deref(),
            item.album.as_deref(),
            item.album_artist.as_deref(),
        )
    });
    let tags_json: &str = if item.tags.is_empty() {
        "{}"
    } else {
        tags_buf.clear();
        serde_json::to_writer(&mut *tags_buf, &item.tags)
            .map_err(|error| DatabaseError::io(format!("failed to encode tags: {error}")))?;
        std::str::from_utf8(tags_buf)
            .map_err(|error| DatabaseError::io(format!("encoded tags were not UTF-8: {error}")))?
    };
    let has_cover = if item.has_cover { 1i64 } else { 0i64 };
    let writable = if item.writable { 1i64 } else { 0i64 };
    stmt.execute(rusqlite::params![
        item.path,
        item.track_key,
        item.cue_path,
        item.cue_track_no,
        item.cue_start_ms,
        item.cue_end_ms,
        item.size,
        item.mtime,
        item.container,
        item.codec,
        item.duration_ms,
        item.bitrate,
        item.sample_rate,
        item.channels,
        item.bit_depth,
        item.title,
        item.artist,
        item.album,
        item.album_artist,
        catalog.artist_key,
        catalog.artist_spelling,
        catalog.artist_spelling_fold,
        catalog.album_fold,
        catalog.group_artist_fold,
        catalog.album_key,
        catalog.album_id,
        catalog.artist_id,
        item.genre,
        item.year,
        item.track_no,
        item.track_total,
        item.disc_no,
        item.disc_total,
        item.comment,
        has_cover,
        item.cover_hash,
        tags_json,
        writable,
        item.scan_error,
        now,
        now,
    ])?;
    Ok(())
}

const BULK_FTS_THRESHOLD: usize = 64;
/// Above this empty-table insert size, building the 29 secondary `"tracks"` B-trees sequentially
/// via `CREATE INDEX` avoids 30-way random page-cache thrashing during initial library scans.
const BULK_INDEX_REBUILD_THRESHOLD: usize = 1_024;

fn upsert_tracks_on_conn<'a>(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    batch: &'a [NewTrack],
) -> DbResult<UpsertReport> {
    let now = now_iso();
    let mut inserted = 0i64;
    let mut updated = 0i64;
    let mut track_ids_by_key = BTreeMap::new();
    let mut catalog_cache: HashMap<CatalogCacheKey<'a>, CatalogFields> = HashMap::new();
    let mut tags_buf = Vec::with_capacity(256);
    let (existing_table_rows, has_intra_batch_duplicates, mut existing_ids) =
        lookup_existing_track_ids_on_conn(conn, telemetry, batch)?;
    let table_had_rows = existing_table_rows > 0;

    let new_count = batch.len().saturating_sub(existing_ids.len());
    if !has_intra_batch_duplicates && new_count >= BULK_FTS_THRESHOLD {
        if !existing_ids.is_empty() {
            let mut upsert_stmt = conn.prepare_cached(UPSERT_SQL)?;
            for item in batch {
                if let Some(&existing_id) = existing_ids.get(item.track_key.as_str()) {
                    execute_track_write(
                        &mut upsert_stmt,
                        item,
                        &mut catalog_cache,
                        &mut tags_buf,
                        &now,
                    )?;
                    updated += 1;
                    track_ids_by_key.insert(item.track_key.clone(), existing_id);
                }
            }
        }

        let prev_max_id: i64 = if table_had_rows {
            conn.query_row(
                r#"SELECT COALESCE(MAX("id"), 0) FROM "tracks""#,
                (),
                |row| row.get(0),
            )?
        } else {
            0
        };

        let rebuild_secondary_indexes = new_count >= BULK_INDEX_REBUILD_THRESHOLD
            && new_count.saturating_mul(2) >= existing_table_rows;
        let index_batches = rebuild_secondary_indexes.then(tracks_secondary_index_batches);
        if let Some((drop_sql, _)) = index_batches {
            conn.execute_batch(drop_sql)?;
        }

        // Temporarily suspend per-row AFTER INSERT FTS trigger inside this ACID transaction
        // so SQLite can index the whole bulk insert in a single pass without triggering O(N) merges.
        conn.execute_batch(r#"DROP TRIGGER IF EXISTS "tracks_fts_ai""#)?;
        {
            let mut insert_stmt = conn.prepare_cached(INSERT_PLAIN_SQL)?;
            for item in batch {
                if existing_ids.is_empty() || !existing_ids.contains_key(item.track_key.as_str()) {
                    execute_track_write(
                        &mut insert_stmt,
                        item,
                        &mut catalog_cache,
                        &mut tags_buf,
                        &now,
                    )?;
                    inserted += 1;
                    let new_id = conn.last_insert_rowid();
                    track_ids_by_key.insert(item.track_key.clone(), new_id);
                }
            }
        }
        if let Some((_, create_sql)) = index_batches {
            conn.execute_batch(create_sql)?;
        }
        if !table_had_rows {
            conn.execute_batch(r#"INSERT INTO "tracks_fts"("tracks_fts") VALUES('rebuild')"#)?;
        } else {
            let mut fts_stmt = conn.prepare_cached(
                r#"INSERT INTO "tracks_fts" ("rowid", "title", "artist", "album", "album_artist", "genre", "path")
                   SELECT "id", "title", "artist", "album", "album_artist", "genre", "path"
                   FROM "tracks" WHERE "id" > ?1"#,
            )?;
            fts_stmt.execute([prev_max_id])?;
        }
        conn.execute_batch(FTS_SCHEMA[1])?;
        telemetry.record_db_write(batch.len());
        return Ok(UpsertReport {
            inserted,
            updated,
            track_ids_by_key,
        });
    }

    let mut upsert_stmt = conn.prepare_cached(UPSERT_SQL)?;
    for item in batch {
        let existed = existing_ids.get(item.track_key.as_str()).copied();
        execute_track_write(
            &mut upsert_stmt,
            item,
            &mut catalog_cache,
            &mut tags_buf,
            &now,
        )?;
        let id = match existed {
            Some(existing_id) => {
                updated += 1;
                existing_id
            }
            None => {
                inserted += 1;
                let new_id = conn.last_insert_rowid();
                existing_ids.insert(item.track_key.as_str(), new_id);
                new_id
            }
        };
        track_ids_by_key.insert(item.track_key.clone(), id);
    }
    telemetry.record_db_write(batch.len());
    Ok(UpsertReport {
        inserted,
        updated,
        track_ids_by_key,
    })
}

fn get_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    ids: &[i64],
    options: TrackQueryOptions,
) -> DbResult<Vec<TrackDetail>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let unique = rv_core::dedup_ids(ids);
    let select = if options.include_tags {
        TRACK_DETAIL_SELECT
    } else {
        TRACK_DETAIL_LIGHTWEIGHT_SELECT
    };
    let mut by_id = rv_core::i64_map_with_capacity(unique.len());
    for chunk in unique.chunks(400) {
        let sql = format!(
            "SELECT {select} FROM \"tracks\" WHERE \"tracks\".\"id\" IN ({})",
            placeholders(chunk.len())
        );
        let rows = query_vec_cached(
            conn,
            telemetry,
            &sql,
            rusqlite::params_from_iter(chunk.iter()),
            |row| read_track_detail_with_options(row, options.include_tags),
        )?;
        for detail in rows {
            by_id.insert(detail.row.id, detail);
        }
    }
    let mut ordered = Vec::with_capacity(ids.len());
    if unique.len() == ids.len() {
        for id in ids {
            if let Some(detail) = by_id.remove(id) {
                ordered.push(detail);
            }
        }
    } else {
        for id in ids {
            if let Some(detail) = by_id.get(id) {
                ordered.push(detail.clone());
            }
        }
    }
    Ok(ordered)
}

fn update_paths(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    paths: &[String],
    missing: i64,
    only_when: &str,
) -> DbResult<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let now = now_iso();
    let mut total = 0;
    for chunk in paths.chunks(400) {
        let sql = format!(
            r#"UPDATE "tracks" SET "missing" = {missing}, "updated_at" = ? WHERE "path" IN ({}) AND {only_when}"#,
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut params: Vec<&dyn ToSql> = Vec::with_capacity(chunk.len() + 1);
        params.push(&now);
        for path in chunk {
            params.push(path);
        }
        let changed = stmt.execute(params.as_slice())?;
        telemetry.record_db_write(changed);
        total += changed;
    }
    Ok(total)
}

fn mark_missing_in_root_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    root: &str,
    windows_mode: bool,
) -> DbResult<usize> {
    let patterns = below_root_patterns(root, windows_mode);
    let now = now_iso();
    let likes = patterns
        .iter()
        .map(|_| format!(r#""tracks"."path" LIKE ? {LIKE_ESCAPE_SQL}"#))
        .collect::<Vec<_>>()
        .join(" OR ");
    let sql = format!(
        r#"UPDATE "tracks" SET "missing" = 1, "updated_at" = ? WHERE "missing" = 0 AND ({likes})"#
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut params: Vec<&dyn ToSql> = Vec::with_capacity(patterns.len() + 1);
    params.push(&now);
    for pattern in &patterns {
        params.push(pattern);
    }
    let changed = stmt.execute(params.as_slice())?;
    telemetry.record_db_write(changed);
    Ok(changed)
}

fn remove_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    ids: &[i64],
) -> DbResult<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let mut total = 0;
    for chunk in ids.chunks(400) {
        let sql = format!(
            r#"DELETE FROM "tracks" WHERE "id" IN ({})"#,
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let deleted = stmt.execute(rusqlite::params_from_iter(chunk.iter()))?;
        telemetry.record_db_write(deleted);
        total += deleted;
    }
    Ok(total)
}

fn remove_tracks_by_keys_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    keys: &[String],
) -> DbResult<usize> {
    if keys.is_empty() {
        return Ok(0);
    }
    let mut total = 0;
    for chunk in keys.chunks(400) {
        let sql = format!(
            r#"DELETE FROM "tracks" WHERE "track_key" IN ({})"#,
            placeholders(chunk.len())
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let deleted = stmt.execute(rusqlite::params_from_iter(chunk.iter()))?;
        telemetry.record_db_write(deleted);
        total += deleted;
    }
    Ok(total)
}

pub(crate) fn prefer_tracks_driving_worklist(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<bool> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT (SELECT COUNT(*) FROM "worklist_tracks" WHERE "worklist_id" = ?1) * 4 >= (SELECT COUNT(*) FROM "tracks")"#,
    )?;
    let prefer: i64 = stmt.query_row([worklist_id], |row| row.get(0))?;
    telemetry.record_db_query(1);
    Ok(prefer != 0)
}

fn list_field_expr(field: ListField) -> &'static str {
    match field {
        ListField::Artist => r#""t"."artist""#,
        ListField::Album => r#""t"."album""#,
        ListField::AlbumArtist => r#""t"."album_artist""#,
        ListField::Genre => r#""t"."genre""#,
        ListField::Year => r#""t"."year""#,
        ListField::Format => r#""t"."container""#,
    }
}

fn sql_value_to_string(value: Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Integer(number) => number.to_string(),
        Value::Real(number) => {
            if number.is_finite() && number.fract() == 0.0 {
                format!("{}", number as i64)
            } else {
                number.to_string()
            }
        }
        Value::Text(text) => text,
        Value::Blob(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn list_field_values_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    field: ListField,
    worklist_id: Option<i64>,
) -> DbResult<Vec<ValueCount>> {
    let column = list_field_expr(field);
    // Avoid CAST(col AS TEXT) != '' for TEXT columns so SQLite uses covering indexes directly!
    let non_empty_pred = match field {
        ListField::Year => format!("{column} IS NOT NULL"),
        _ => format!("{column} IS NOT NULL AND {column} != ''"),
    };
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ValueCount> {
        Ok(ValueCount {
            value: sql_value_to_string(row.get(0)?),
            count: row.get(1)?,
        })
    };
    if let Some(id) = worklist_id {
        let from_where = if prefer_tracks_driving_worklist(conn, telemetry, id)? {
            format!(
                r#"FROM "tracks" "t" CROSS JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "t"."id" AND "wt"."worklist_id" = ?1 WHERE {non_empty_pred}"#
            )
        } else {
            format!(
                r#"FROM "worklist_tracks" "wt" INNER JOIN "tracks" "t" INDEXED BY "tracks_id_facet_cover" ON "t"."id" = "wt"."track_id" WHERE "wt"."worklist_id" = ?1 AND {non_empty_pred}"#
            )
        };
        let sql = format!(
            r#"SELECT {column} AS "val", COUNT(*) AS "cnt" {from_where} GROUP BY {column} ORDER BY "cnt" DESC, "val" ASC"#
        );
        query_vec_cached(conn, telemetry, &sql, [id], map_row)
    } else {
        let sql = format!(
            r#"SELECT {column} AS "val", COUNT(*) AS "cnt" FROM "tracks" "t" WHERE {non_empty_pred} GROUP BY {column} ORDER BY "cnt" DESC, "val" ASC"#
        );
        query_vec_cached(conn, telemetry, &sql, (), map_row)
    }
}

macro_rules! album_list_sql {
    ($from_where:literal) => {
        concat!(
            r#"SELECT COALESCE("tracks"."album_artist", "tracks"."artist", '') AS "group_artist",
                      "tracks"."album" AS "album", MIN("tracks"."year") AS "year",
                      COUNT(*) AS "track_count", MAX("tracks"."has_cover") AS "has_cover",
                      CAST(TOTAL("tracks"."duration_ms") AS INTEGER) AS "duration_total",
                      MAX("tracks"."added_at") AS "added_at" "#,
            $from_where,
            r#" GROUP BY COALESCE("tracks"."album_artist", "tracks"."artist", ''), "tracks"."album"
                ORDER BY COALESCE("tracks"."album_artist", "tracks"."artist", '') ASC, "tracks"."album" ASC"#,
        )
    };
}

const LIST_ALBUMS_ALL_SQL: &str = album_list_sql!(
    r#"FROM "tracks" WHERE "tracks"."album" IS NOT NULL AND "tracks"."album" != ''"#
);
const LIST_ALBUMS_SCOPED_CROSS_SQL: &str = album_list_sql!(
    r#"FROM "tracks" CROSS JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?1
       WHERE "tracks"."album" IS NOT NULL AND "tracks"."album" != ''"#
);
const LIST_ALBUMS_SCOPED_ID_IDX_SQL: &str = album_list_sql!(
    r#"FROM "worklist_tracks" "wt" INNER JOIN "tracks" INDEXED BY "tracks_id_facet_cover" ON "tracks"."id" = "wt"."track_id"
       WHERE "wt"."worklist_id" = ?1 AND "tracks"."album" IS NOT NULL AND "tracks"."album" != ''"#
);

fn read_album_group(row: &rusqlite::Row<'_>) -> rusqlite::Result<AlbumGroup> {
    let group_artist: String = row.get(0)?;
    let album: String = row.get(1)?;
    let has_cover: i64 = row.get(4)?;
    Ok(AlbumGroup {
        key: album_key(&group_artist, &album),
        title: album,
        artist: group_artist,
        year: row.get(2)?,
        track_count: row.get(3)?,
        duration_ms: row.get(5)?,
        added_at: row.get(6)?,
        has_cover: flag(has_cover),
    })
}

fn list_albums_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: Option<i64>,
) -> DbResult<Vec<AlbumGroup>> {
    if let Some(wl_id) = worklist_id {
        let sql = if prefer_tracks_driving_worklist(conn, telemetry, wl_id)? {
            LIST_ALBUMS_SCOPED_CROSS_SQL
        } else {
            LIST_ALBUMS_SCOPED_ID_IDX_SQL
        };
        query_vec_cached(conn, telemetry, sql, [wl_id], read_album_group)
    } else {
        query_vec_cached(conn, telemetry, LIST_ALBUMS_ALL_SQL, (), read_album_group)
    }
}

fn album_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    key: &str,
    worklist_id: Option<i64>,
) -> DbResult<Vec<TrackRow>> {
    let Some((artist, album)) = split_album_key(key) else {
        return Err(DatabaseError::invalid_input(
            "album key must join exactly two group parts",
        ));
    };
    let mut filter = FilterSql {
        conditions: vec![
            r#""tracks"."album" IS NOT NULL AND "tracks"."album" != ''"#.to_owned(),
            r#"COALESCE("tracks"."album_artist", "tracks"."artist", '') = ?"#.to_owned(),
            r#""tracks"."album" = ?"#.to_owned(),
        ],
        params: vec![SqlValue::Text(artist), SqlValue::Text(album)],
        has_fts: false,
        scope_only_worklist_id: None,
    };
    scope_sql(worklist_id, &mut filter);
    let sql = format!(
        "SELECT {TRACK_ROW_SELECT} FROM \"tracks\"{} ORDER BY \"tracks\".\"disc_no\" ASC, \"tracks\".\"track_no\" ASC, \"tracks\".\"id\" ASC",
        where_clause(&filter)
    );
    query_vec_cached(
        conn,
        telemetry,
        &sql,
        rusqlite::params_from_iter(filter.params.iter()),
        read_track_row,
    )
}

macro_rules! artist_list_sql {
    ($from_where:literal) => {
        concat!(
            r#"SELECT "tracks"."artist", "tracks"."artist_key", "tracks"."album_key", COUNT(*) "#,
            $from_where,
            r#" GROUP BY "tracks"."artist", "tracks"."artist_key", "tracks"."album_key""#,
        )
    };
}

const LIST_ARTISTS_ALL_SQL: &str = artist_list_sql!(
    r#"FROM "tracks" WHERE "tracks"."artist" IS NOT NULL AND "tracks"."artist" != ''"#
);
const LIST_ARTISTS_SCOPED_CROSS_SQL: &str = artist_list_sql!(
    r#"FROM "tracks" CROSS JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?1
       WHERE "tracks"."artist" IS NOT NULL AND "tracks"."artist" != ''"#
);
const LIST_ARTISTS_SCOPED_ID_IDX_SQL: &str = artist_list_sql!(
    r#"FROM "worklist_tracks" "wt" INNER JOIN "tracks" INDEXED BY "tracks_id_facet_cover" ON "tracks"."id" = "wt"."track_id"
       WHERE "wt"."worklist_id" = ?1 AND "tracks"."artist" IS NOT NULL AND "tracks"."artist" != ''"#
);

fn opt_text_ref<'a>(value: ValueRef<'a>) -> rusqlite::Result<Option<&'a str>> {
    value.as_str_or_null().map_err(Into::into)
}

fn list_artists_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: Option<i64>,
) -> DbResult<Vec<ArtistGroup>> {
    struct Group {
        variants: Vec<(String, i64)>,
        albums: HashSet<String>,
        track_count: i64,
    }

    let mut groups: HashMap<String, Group> = HashMap::new();
    let mut read_count = 0usize;

    let mut process_rows = |mut rows: rusqlite::Rows<'_>| -> rusqlite::Result<()> {
        while let Some(row) = rows.next()? {
            read_count += 1;
            let Some(artist) = opt_text_ref(row.get_ref(0)?)? else {
                continue;
            };
            let spelling = artist.trim_matches(is_ecmascript_whitespace);
            if spelling.is_empty() {
                continue;
            }
            let artist_key_val = opt_text_ref(row.get_ref(1)?)?;
            let album_key_val = opt_text_ref(row.get_ref(2)?)?;
            let row_count: i64 = row.get(3)?;

            let computed_key;
            let key: &str = match artist_key_val {
                Some(value) if !value.is_empty() => value,
                _ => {
                    computed_key = compute_catalog_fields(Some(spelling), None, None).artist_key;
                    &computed_key
                }
            };
            let group = if let Some(group) = groups.get_mut(key) {
                group
            } else {
                groups.entry(key.to_owned()).or_insert_with(|| Group {
                    variants: Vec::with_capacity(1),
                    albums: HashSet::new(),
                    track_count: 0,
                })
            };
            if let Some((_, count_slot)) = group
                .variants
                .iter_mut()
                .find(|(existing, _)| existing == spelling)
            {
                *count_slot += row_count;
            } else {
                group.variants.push((spelling.to_owned(), row_count));
            }
            group.track_count += row_count;
            if let Some(album_key_value) = album_key_val
                && !album_key_value.is_empty()
                && !group.albums.contains(album_key_value)
            {
                group.albums.insert(album_key_value.to_owned());
            }
        }
        Ok(())
    };

    if let Some(wl_id) = worklist_id {
        let sql = if prefer_tracks_driving_worklist(conn, telemetry, wl_id)? {
            LIST_ARTISTS_SCOPED_CROSS_SQL
        } else {
            LIST_ARTISTS_SCOPED_ID_IDX_SQL
        };
        let mut stmt = conn.prepare_cached(sql)?;
        process_rows(stmt.query([wl_id])?)?;
    } else {
        let mut stmt = conn.prepare_cached(LIST_ARTISTS_ALL_SQL)?;
        process_rows(stmt.query(())?)?;
    }
    telemetry.record_db_query(read_count);

    let mut result = Vec::with_capacity(groups.len());
    let mut all_ascii = true;
    for (key, group) in groups {
        let mut variants: Vec<ValueCount> = group
            .variants
            .into_iter()
            .map(|(value, count)| ValueCount { value, count })
            .collect();
        if variants.len() > 1 {
            if variants.iter().all(|v| v.value.is_ascii()) {
                variants.sort_unstable_by(|a, b| {
                    b.count
                        .cmp(&a.count)
                        .then_with(|| cmp_ascii_artist_name(&a.value, &b.value))
                });
            } else {
                variants.sort_by_cached_key(|variant| {
                    (Reverse(variant.count), artist_sort_key(&variant.value))
                });
            }
        }
        let name = variants
            .first()
            .map(|variant| variant.value.clone())
            .unwrap_or_else(|| key.clone());
        all_ascii &= name.is_ascii();
        result.push(ArtistGroup {
            key,
            name,
            variants,
            album_count: i64::try_from(group.albums.len()).unwrap_or(i64::MAX),
            track_count: group.track_count,
        });
    }
    if all_ascii {
        result.sort_unstable_by(|a, b| cmp_ascii_artist_name(&a.name, &b.name));
    } else {
        result.sort_by_cached_key(|artist| artist_sort_key(&artist.name));
    }
    Ok(result)
}

#[inline]
fn cmp_ascii_artist_name(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    for (&x, &y) in ab.iter().zip(bb) {
        let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| {
        for (&x, &y) in ab.iter().zip(bb) {
            let ord = x.is_ascii_uppercase().cmp(&y.is_ascii_uppercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    })
}

fn artist_sort_key(text: &str) -> impl Ord + use<> {
    if text.is_ascii() {
        let mut primary = Vec::with_capacity(text.len());
        let mut case = Vec::with_capacity(text.len());
        let mut utf16 = Vec::with_capacity(text.len());
        for &byte in text.as_bytes() {
            primary.push((byte.to_ascii_lowercase() as char, 0u8));
            case.push(byte.is_ascii_uppercase());
            utf16.push(u16::from(byte));
        }
        return (primary, Vec::new(), case, utf16);
    }

    let mut primary = Vec::new();
    let mut accents = Vec::new();
    let mut case = Vec::new();
    for character in text.nfd() {
        if is_combining_mark(character) {
            let weight = match character {
                '\u{301}' => 1,              // acute
                '\u{300}' => 2,              // grave
                '\u{306}' => 3,              // breve
                '\u{302}' => 4,              // circumflex
                '\u{30c}' => 5,              // caron
                '\u{30a}' => 6,              // ring
                '\u{308}' => 7,              // diaeresis
                '\u{30b}' => 8,              // double acute
                '\u{303}' => 9,              // tilde
                '\u{307}' => 10,             // dot above
                '\u{304}' => 11,             // macron
                '\u{327}' => 12,             // cedilla
                '\u{328}' => 13,             // ogonek
                '\u{335}' | '\u{338}' => 14, // stroke
                other => u32::from(other) + 32,
            };
            accents.push((Reverse(primary.len()), weight));
            continue;
        }
        let uppercase = character.is_uppercase();
        for lower in character.to_lowercase() {
            let expansion = match lower {
                'æ' => "ae",
                'œ' => "oe",
                'ß' => "ss",
                'ð' | 'đ' => "d",
                'ħ' => "h",
                'ł' => "l",
                'ø' => "o",
                'ŧ' => "t",
                _ => {
                    primary.push(if lower == 'ı' { ('i', 1) } else { (lower, 0) });
                    case.push(uppercase);
                    continue;
                }
            };
            accents.push((Reverse(primary.len() + 1), 15 + u32::from(lower)));
            primary.extend(expansion.chars().map(|letter| (letter, 0)));
            case.extend(expansion.chars().map(|_| uppercase));
        }
    }
    (
        primary,
        accents,
        case,
        text.encode_utf16().collect::<Vec<_>>(),
    )
}

fn read_worklist(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorklistSummary> {
    let kind_raw: String = row.get(4)?;
    let watched_root_path: Option<String> = row.get(5)?;
    let kind = if kind_raw == "watched-folder" || watched_root_path.is_some() {
        WorklistMode::WatchedFolder
    } else {
        WorklistMode::Custom
    };
    Ok(WorklistSummary {
        id: row.get(0)?,
        name: row.get(1)?,
        position: row.get(2)?,
        is_default: flag(row.get(3)?),
        kind,
        watched_root_path,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        track_count: row.get(8)?,
    })
}

macro_rules! worklist_select_sql {
    ($tail:literal) => {
        concat!(
            r#"SELECT "w"."id", "w"."name", "w"."position", "w"."is_default",
                      "w"."kind", "w"."watched_root_path", "w"."created_at", "w"."updated_at",
                      (SELECT COUNT(*) FROM "worklist_tracks" "wt" WHERE "wt"."worklist_id" = "w"."id") AS "track_count"
               FROM "worklists" "w" "#,
            $tail
        )
    };
}

const LIST_WORKLISTS_SQL: &str =
    worklist_select_sql!(r#"ORDER BY "w"."position" ASC, "w"."id" ASC"#);
const GET_WORKLIST_SQL: &str = worklist_select_sql!(r#"WHERE "w"."id" = ?1 LIMIT 1"#);

fn list_worklists_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
) -> DbResult<Vec<WorklistSummary>> {
    query_vec_cached(conn, telemetry, LIST_WORKLISTS_SQL, (), read_worklist)
}

fn get_worklist_or_throw(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<WorklistSummary> {
    let mut stmt = conn.prepare_cached(GET_WORKLIST_SQL)?;
    let row = stmt.query_row([worklist_id], read_worklist).optional()?;
    telemetry.record_db_query(usize::from(row.is_some()));
    row.ok_or_else(|| DatabaseError::not_found(format!("Worklist {worklist_id} not found")))
}

fn list_track_worklist_ids_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    track_id: i64,
) -> DbResult<Vec<i64>> {
    query_vec_cached(
        conn,
        telemetry,
        r#"SELECT "worklist_id" FROM "worklist_tracks" WHERE "track_id" = ?1 ORDER BY "worklist_id" ASC"#,
        [track_id],
        |row| row.get(0),
    )
}

fn require_worklist_name(name: &str) -> DbResult<&str> {
    let trimmed = name.trim_matches(is_ecmascript_whitespace);
    if trimmed.is_empty() {
        Err(DatabaseError::invalid_input(
            "Worklist name must not be empty",
        ))
    } else {
        Ok(trimmed)
    }
}

fn create_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    name: &str,
    insert_at: Option<i64>,
) -> DbResult<WorklistSummary> {
    let trimmed = require_worklist_name(name)?;
    let now = now_iso();
    let new_id = if let Some(insert_at) = insert_at {
        let ids: Vec<i64> = query_vec_cached(
            conn,
            telemetry,
            r#"SELECT "id" FROM "worklists" ORDER BY "position" ASC, "id" ASC"#,
            (),
            |row| row.get(0),
        )?;
        let len = i64::try_from(ids.len()).unwrap_or(i64::MAX);
        let target = insert_at.clamp(0, len);
        let mut update_stmt = conn.prepare_cached(
            r#"UPDATE "worklists" SET "position" = ?1, "updated_at" = ?2 WHERE "id" = ?3"#,
        )?;
        for (idx, id) in ids.iter().enumerate() {
            let idx = i64::try_from(idx).unwrap_or(i64::MAX);
            let next_pos = if idx < target { idx } else { idx + 1 };
            update_stmt.execute(rusqlite::params![next_pos, now, id])?;
        }
        let mut insert_stmt = conn.prepare_cached(
            r#"INSERT INTO "worklists" ("name", "position", "is_default", "created_at", "updated_at") VALUES (?1, ?2, 0, ?3, ?4)"#,
        )?;
        insert_stmt.execute(rusqlite::params![trimmed, target, now, now])?;
        telemetry.record_db_write(ids.len() + 1);
        conn.last_insert_rowid()
    } else {
        let mut max_stmt = conn.prepare_cached(r#"SELECT MAX("position") FROM "worklists""#)?;
        let max_pos: Option<i64> = max_stmt.query_row((), |row| row.get(0))?;
        telemetry.record_db_query(1);
        let next_pos = max_pos.unwrap_or(-1) + 1;
        let mut insert_stmt = conn.prepare_cached(
            r#"INSERT INTO "worklists" ("name", "position", "is_default", "created_at", "updated_at") VALUES (?1, ?2, 0, ?3, ?4)"#,
        )?;
        insert_stmt.execute(rusqlite::params![trimmed, next_pos, now, now])?;
        telemetry.record_db_write(1);
        conn.last_insert_rowid()
    };
    get_worklist_or_throw(conn, telemetry, new_id)
}

fn rename_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    name: &str,
) -> DbResult<WorklistSummary> {
    let trimmed = require_worklist_name(name)?;
    let now = now_iso();
    let mut stmt = conn.prepare_cached(
        r#"UPDATE "worklists" SET "name" = ?1, "updated_at" = ?2 WHERE "id" = ?3"#,
    )?;
    let changes = stmt.execute(rusqlite::params![trimmed, now, worklist_id])?;
    telemetry.record_db_write(changes);
    if changes == 0 {
        return Err(DatabaseError::not_found(format!(
            "Worklist {worklist_id} not found"
        )));
    }
    get_worklist_or_throw(conn, telemetry, worklist_id)
}

fn reorder_worklists_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    ordered_ids: &[i64],
) -> DbResult<()> {
    let existing: Vec<i64> = query_vec_cached(
        conn,
        telemetry,
        r#"SELECT "id" FROM "worklists""#,
        (),
        |row| row.get(0),
    )?;
    let mut seen = HashSet::with_capacity(ordered_ids.len());
    let unique = ordered_ids.iter().all(|id| seen.insert(*id));
    let existing_set: HashSet<i64> = existing.into_iter().collect();
    if !unique || ordered_ids.len() != existing_set.len() || seen != existing_set {
        return Err(DatabaseError::invalid_input(
            "orderedIds must contain every existing worklist id exactly once",
        ));
    }
    let now = now_iso();
    let mut update_stmt = conn.prepare_cached(
        r#"UPDATE "worklists" SET "position" = ?1, "updated_at" = ?2 WHERE "id" = ?3"#,
    )?;
    for (index, id) in ordered_ids.iter().enumerate() {
        let position = i64::try_from(index).unwrap_or(i64::MAX);
        update_stmt.execute(rusqlite::params![position, now, id])?;
    }
    telemetry.record_db_write(ordered_ids.len());
    Ok(())
}

fn duplicate_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    source_id: i64,
    new_name: &str,
) -> DbResult<WorklistSummary> {
    require_worklist_name(new_name)?;
    get_worklist_or_throw(conn, telemetry, source_id)?;
    let created = create_worklist_on_conn(conn, telemetry, new_name, None)?;
    let now = now_iso();
    let mut copy_stmt = conn.prepare_cached(
        r#"INSERT INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
           SELECT ?1, "track_id", "position", ?2 FROM "worklist_tracks" WHERE "worklist_id" = ?3 ORDER BY "position" ASC"#,
    )?;
    let copied = copy_stmt.execute(rusqlite::params![created.id, now, source_id])?;
    telemetry.record_db_write(copied);
    get_worklist_or_throw(conn, telemetry, created.id)
}

fn reject_watched_manual_edit(worklist: &WorklistSummary) -> DbResult<()> {
    if worklist.is_watched_folder() {
        Err(DatabaseError::constraint(
            "Watched-folder playlists mirror disk directories automatically and do not accept manual track changes",
        ))
    } else {
        Ok(())
    }
}

fn create_watched_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    name: &str,
    root_path: &str,
    insert_at: Option<i64>,
) -> DbResult<WorklistSummary> {
    let trimmed_root = root_path.trim_matches(is_ecmascript_whitespace);
    if trimmed_root.is_empty() {
        return Err(DatabaseError::invalid_input(
            "Watched folder path must not be empty",
        ));
    }
    let created = create_worklist_on_conn(conn, telemetry, name, insert_at)?;
    bind_worklist_watched_folder_on_conn(conn, telemetry, created.id, trimmed_root)
}

fn bind_worklist_watched_folder_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    root_path: &str,
) -> DbResult<WorklistSummary> {
    let trimmed_root = root_path.trim_matches(is_ecmascript_whitespace);
    if trimmed_root.is_empty() {
        return Err(DatabaseError::invalid_input(
            "Watched folder path must not be empty",
        ));
    }
    get_worklist_or_throw(conn, telemetry, worklist_id)?;
    let now = now_iso();
    conn.execute(
        r#"UPDATE "worklists" SET "kind" = 'watched-folder', "watched_root_path" = ?1, "updated_at" = ?2 WHERE "id" = ?3"#,
        rusqlite::params![trimmed_root, now, worklist_id],
    )?;
    telemetry.record_db_write(1);
    sync_watched_folder_membership_on_conn(conn, telemetry, worklist_id)
}

fn sync_watched_folder_membership_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<WorklistSummary> {
    let summary = get_worklist_or_throw(conn, telemetry, worklist_id)?;
    let Some(root_path) = summary.watched_root_path.as_deref() else {
        return Ok(summary);
    };
    let patterns = below_root_patterns(root_path, cfg!(windows) || root_path.contains('\\'));
    let slash_pat = patterns.first().map_or("", String::as_str);
    let bslash_pat = patterns.get(1).map_or(slash_pat, String::as_str);
    let now = now_iso();
    let pruned = conn.execute(
        r#"DELETE FROM "worklist_tracks"
           WHERE "worklist_id" = ?1
             AND "track_id" IN (
               SELECT "t"."id" FROM "tracks" "t"
               WHERE "t"."missing" != 0
                  OR NOT ("t"."path" = ?2 OR "t"."path" LIKE ?3 ESCAPE '\' OR "t"."path" LIKE ?4 ESCAPE '\')
             )"#,
        rusqlite::params![worklist_id, root_path, slash_pat, bslash_pat],
    )?;
    let max_pos: Option<i64> = conn.query_row(
        r#"SELECT MAX("position") FROM "worklist_tracks" WHERE "worklist_id" = ?1"#,
        [worklist_id],
        |r| r.get(0),
    )?;
    let base_pos = max_pos.unwrap_or(-1) + 1;
    let added = conn.execute(
        r#"INSERT OR IGNORE INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
           SELECT ?1,
                  "t"."id",
                  ?2 + ROW_NUMBER() OVER (ORDER BY "t"."path" ASC, "t"."id" ASC) - 1,
                  ?3
           FROM "tracks" "t"
           WHERE "t"."missing" = 0
             AND ("t"."path" = ?4 OR "t"."path" LIKE ?5 ESCAPE '\' OR "t"."path" LIKE ?6 ESCAPE '\')
             AND NOT EXISTS (
               SELECT 1 FROM "worklist_tracks" "wt"
               WHERE "wt"."worklist_id" = ?1 AND "wt"."track_id" = "t"."id"
             )"#,
        rusqlite::params![worklist_id, base_pos, now, root_path, slash_pat, bslash_pat],
    )?;
    if pruned > 0 || added > 0 {
        conn.execute(
            r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#,
            rusqlite::params![now, worklist_id],
        )?;
    }
    telemetry.record_db_write(pruned + added);
    get_worklist_or_throw(conn, telemetry, worklist_id)
}

fn clear_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<()> {
    let wl = get_worklist_or_throw(conn, telemetry, worklist_id)?;
    reject_watched_manual_edit(&wl)?;
    let now = now_iso();
    let mut del_stmt =
        conn.prepare_cached(r#"DELETE FROM "worklist_tracks" WHERE "worklist_id" = ?1"#)?;
    let deleted = del_stmt.execute([worklist_id])?;
    let mut upd_stmt =
        conn.prepare_cached(r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#)?;
    upd_stmt.execute(rusqlite::params![now, worklist_id])?;
    telemetry.record_db_write(deleted + 1);
    Ok(())
}

fn delete_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
) -> DbResult<()> {
    let target = get_worklist_or_throw(conn, telemetry, worklist_id)?;
    if target.is_default {
        return Err(DatabaseError::constraint(
            "Cannot delete the default worklist",
        ));
    }
    let mut del_stmt = conn.prepare_cached(r#"DELETE FROM "worklists" WHERE "id" = ?1"#)?;
    let deleted = del_stmt.execute([worklist_id])?;
    telemetry.record_db_write(deleted);
    Ok(())
}

fn add_tracks_to_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    track_ids: &[i64],
) -> DbResult<usize> {
    let wl = get_worklist_or_throw(conn, telemetry, worklist_id)?;
    reject_watched_manual_edit(&wl)?;
    append_tracks_to_worklist_unchecked_on_conn(conn, telemetry, worklist_id, track_ids)
}

fn append_tracks_to_worklist_unchecked_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    track_ids: &[i64],
) -> DbResult<usize> {
    get_worklist_or_throw(conn, telemetry, worklist_id)?;
    if track_ids.is_empty() {
        return Ok(0);
    }

    let unique = rv_core::dedup_ids(track_ids);
    let mut max_stmt = conn.prepare_cached(
        r#"SELECT MAX("position") FROM "worklist_tracks" WHERE "worklist_id" = ?1"#,
    )?;
    let max_pos: Option<i64> = max_stmt.query_row([worklist_id], |row| row.get(0))?;
    telemetry.record_db_query(1);

    let new_ids: Cow<'_, [i64]> = if max_pos.is_some() {
        let mut present_stmt = conn.prepare_cached(
            r#"SELECT "wt"."track_id" FROM json_each(?1) "sel"
               CROSS JOIN "worklist_tracks" "wt" ON "wt"."worklist_id" = ?2 AND "wt"."track_id" = "sel"."value""#,
        )?;
        let rows = present_stmt.query_map((json_id_array(&unique), worklist_id), |row| {
            row.get::<_, i64>(0)
        })?;
        let mut present = HashSet::new();
        for row in rows {
            present.insert(row?);
        }
        telemetry.record_db_query(present.len());
        if present.is_empty() {
            Cow::Borrowed(&unique)
        } else {
            Cow::Owned(
                unique
                    .iter()
                    .copied()
                    .filter(|id| !present.contains(id))
                    .collect(),
            )
        }
    } else {
        Cow::Borrowed(&unique)
    };

    let now = now_iso();
    let added = if new_ids.is_empty() {
        0
    } else {
        let base_pos = max_pos.unwrap_or(-1) + 1;
        let mut insert_stmt = conn.prepare_cached(
            r#"INSERT OR IGNORE INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
               SELECT ?1, "value", ?2 + CAST("key" AS INTEGER), ?3 FROM json_each(?4)"#,
        )?;
        insert_stmt.execute(rusqlite::params![
            worklist_id,
            base_pos,
            now,
            json_id_array(&new_ids)
        ])?
    };
    let mut upd_stmt =
        conn.prepare_cached(r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#)?;
    upd_stmt.execute(rusqlite::params![now, worklist_id])?;
    telemetry.record_db_write(added + 1);
    Ok(added)
}

fn remove_tracks_from_worklist_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    track_ids: &[i64],
) -> DbResult<usize> {
    let wl = get_worklist_or_throw(conn, telemetry, worklist_id)?;
    reject_watched_manual_edit(&wl)?;
    if track_ids.is_empty() {
        return Ok(0);
    }
    let unique = rv_core::dedup_ids(track_ids);
    let now = now_iso();
    let removed = if let Some((lo, hi)) = contiguous_unique_range(&unique) {
        let mut del_stmt = conn.prepare_cached(
            r#"DELETE FROM "worklist_tracks" WHERE "worklist_id" = ?1 AND "track_id" BETWEEN ?2 AND ?3"#,
        )?;
        del_stmt.execute(rusqlite::params![worklist_id, lo, hi])?
    } else {
        let mut del_stmt = conn.prepare_cached(
            r#"DELETE FROM "worklist_tracks" WHERE "worklist_id" = ?1 AND "track_id" IN (SELECT "value" FROM json_each(?2))"#,
        )?;
        del_stmt.execute(rusqlite::params![worklist_id, json_id_array(&unique)])?
    };
    let mut upd_stmt =
        conn.prepare_cached(r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#)?;
    upd_stmt.execute(rusqlite::params![now, worklist_id])?;
    telemetry.record_db_write(removed + 1);
    Ok(removed)
}

fn reorder_worklist_tracks_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: i64,
    ordered_track_ids: &[i64],
) -> DbResult<()> {
    get_worklist_or_throw(conn, telemetry, worklist_id)?;
    let existing: Vec<(i64, i64)> = query_vec_cached(
        conn,
        telemetry,
        r#"SELECT "track_id", "position" FROM "worklist_tracks" WHERE "worklist_id" = ?1
           ORDER BY "position" ASC, "track_id" ASC"#,
        [worklist_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let now = now_iso();
    let mut update_position = conn.prepare_cached(
        r#"UPDATE "worklist_tracks" SET "position" = ?1 WHERE "worklist_id" = ?2 AND "track_id" = ?3"#,
    )?;
    let mut written = 0usize;
    // Skip any unchanged prefix whose track_ids and dense positions already match, avoiding
    // allocating a full-size HashMap for local drags and tail swaps.
    let mut prefix = 0usize;
    while prefix < existing.len()
        && prefix < ordered_track_ids.len()
        && existing[prefix].0 == ordered_track_ids[prefix]
        && existing[prefix].1 == i64::try_from(prefix).unwrap_or(i64::MAX)
    {
        prefix += 1;
    }
    if prefix < existing.len() {
        // A matching dense suffix is only safe to skip if the middle slice of `ordered_track_ids`
        // is an exact permutation of `existing[prefix..suffix_ok]` (no unknowns, duplicates, or
        // early references to suffix members). Verify before trusting the suffix.
        let mut suffix_ok = existing.len();
        if ordered_track_ids.len() == existing.len() {
            while suffix_ok > prefix
                && existing[suffix_ok - 1].0 == ordered_track_ids[suffix_ok - 1]
                && existing[suffix_ok - 1].1 == i64::try_from(suffix_ok - 1).unwrap_or(i64::MAX)
            {
                suffix_ok -= 1;
            }
        }
        let mut mid_plan: Option<Vec<(i64, i64, i64)>> = None;
        if suffix_ok < existing.len() {
            let mid_existing = &existing[prefix..suffix_ok];
            let mid_ordered = &ordered_track_ids[prefix..suffix_ok];
            let mut mid_rem: HashMap<i64, i64> = HashMap::with_capacity(mid_existing.len());
            for &(track_id, pos) in mid_existing {
                mid_rem.insert(track_id, pos);
            }
            let mut updates = Vec::new();
            let mut exact = true;
            for (offset, &track_id) in mid_ordered.iter().enumerate() {
                let Some(old_position) = mid_rem.remove(&track_id) else {
                    exact = false;
                    break;
                };
                let position = i64::try_from(prefix + offset).unwrap_or(i64::MAX);
                if old_position != position {
                    updates.push((position, track_id, old_position));
                }
            }
            if exact && mid_rem.is_empty() {
                mid_plan = Some(updates);
            }
        }
        if let Some(updates) = mid_plan {
            for (position, track_id, _) in updates {
                update_position.execute(rusqlite::params![position, worklist_id, track_id])?;
                written += 1;
            }
        } else {
            let tail_existing = &existing[prefix..];
            let tail_ordered = &ordered_track_ids[prefix.min(ordered_track_ids.len())..];
            let mut remaining: HashMap<i64, i64> = HashMap::with_capacity(tail_existing.len());
            for &(track_id, pos) in tail_existing {
                remaining.insert(track_id, pos);
            }
            let mut next_index = prefix;
            for &track_id in tail_ordered
                .iter()
                .chain(tail_existing.iter().map(|(id, _)| id))
            {
                let Some(old_position) = remaining.remove(&track_id) else {
                    continue;
                };
                let position = i64::try_from(next_index).unwrap_or(i64::MAX);
                next_index += 1;
                if old_position != position {
                    update_position.execute(rusqlite::params![position, worklist_id, track_id])?;
                    written += 1;
                }
            }
        }
    }
    let mut upd_worklist =
        conn.prepare_cached(r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#)?;
    upd_worklist.execute(rusqlite::params![now, worklist_id])?;
    telemetry.record_db_write(written + 1);
    Ok(())
}

fn read_library_root(row: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRootRow> {
    Ok(LibraryRootRow {
        id: row.get(0)?,
        path: row.get(1)?,
        added_at: row.get(2)?,
        last_scan_at: row.get(3)?,
    })
}

fn list_library_roots_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
) -> DbResult<Vec<LibraryRootRow>> {
    query_vec_cached(
        conn,
        telemetry,
        r#"SELECT "id", "path", "added_at", "last_scan_at" FROM "library_roots" ORDER BY "added_at" ASC, "id" ASC"#,
        (),
        read_library_root,
    )
}

fn upsert_library_root_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    root_path: &str,
) -> DbResult<LibraryRootRow> {
    let now = now_iso();
    let changed = conn
        .prepare_cached(
            r#"INSERT INTO "library_roots" ("path", "added_at", "last_scan_at") VALUES (?1, ?2, NULL)
               ON CONFLICT("path") DO NOTHING"#,
        )?
        .execute(rusqlite::params![root_path, now])?;
    telemetry.record_db_write(changed);

    let row = conn
        .prepare_cached(
            r#"SELECT "id", "path", "added_at", "last_scan_at" FROM "library_roots" WHERE "path" = ?1"#,
        )?
        .query_row([root_path], read_library_root)?;
    telemetry.record_db_query(1);
    Ok(row)
}

fn update_root_last_scan_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    root_path: &str,
    scanned_at_iso: &str,
) -> DbResult<()> {
    let mut stmt =
        conn.prepare_cached(r#"UPDATE "library_roots" SET "last_scan_at" = ?1 WHERE "path" = ?2"#)?;
    let changed = stmt.execute(rusqlite::params![scanned_at_iso, root_path])?;
    telemetry.record_db_write(changed);
    Ok(())
}

fn remove_library_root_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    root_path: &str,
) -> DbResult<usize> {
    let mut stmt = conn.prepare_cached(r#"DELETE FROM "library_roots" WHERE "path" = ?1"#)?;
    let deleted = stmt.execute([root_path])?;
    telemetry.record_db_write(deleted);
    Ok(deleted)
}

pub(crate) fn get_setting_on_conn(conn: &Connection, key: &str) -> DbResult<Option<String>> {
    let mut stmt =
        conn.prepare_cached(r#"SELECT "value" FROM "settings" WHERE "key" = ?1 LIMIT 1"#)?;
    stmt.query_row([key], |row| row.get(0))
        .optional()
        .map_err(DatabaseError::from)
}

pub(crate) fn set_setting_on_conn(conn: &Connection, key: &str, json_value: &str) -> DbResult<()> {
    let mut stmt = conn.prepare_cached(
        r#"INSERT INTO "settings" ("key", "value") VALUES (?1, ?2)
           ON CONFLICT("key") DO UPDATE SET "value" = excluded."value""#,
    )?;
    stmt.execute(rusqlite::params![key, json_value])?;
    Ok(())
}

pub(crate) fn delete_setting_on_conn(conn: &Connection, key: &str) -> DbResult<usize> {
    let mut stmt = conn.prepare_cached(r#"DELETE FROM "settings" WHERE "key" = ?1"#)?;
    Ok(stmt.execute([key])?)
}
