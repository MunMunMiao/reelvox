//! View counts and the library overview, computed together in one grouped pass and cached
//! per `(worklist, data revision, recently-added cutoff minute)`.
//!
//! A table reload asks for both on every text, sort or filter change, although they depend
//! only on the worklist and the data. Before this module each reload ran the worklist-size
//! heuristic twice, two aggregate passes and a format `GROUP BY`; now a cache miss runs the
//! heuristic once and one `GROUP BY "container"` pass, and a hit runs nothing.

use crate::connection::LibraryDatabase;
use crate::library_repo::prefer_tracks_driving_worklist;
use crate::schema::{DbResult, recently_added_cutoff_minute_iso};
use rusqlite::Connection;
use rv_core::{
    AlbumGroup, ArtistGroup, InvocationMetricsRegistry, ListField, MissingCounts, Overview,
    SelectionSummary, ValueCount, ViewCounts,
};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Worklists whose stats stay cached; the active worklist and the library are the common keys.
const CACHE_ENTRIES: usize = 16;
const FIELD_VALUES_CACHE_ENTRIES: usize = 32;
const SELECTION_SUMMARY_CACHE_ENTRIES: usize = 32;

macro_rules! stats_select_sql {
    () => {
        r#"
SELECT
  "tracks"."container",
  COUNT(*),
  CAST(TOTAL("tracks"."duration_ms") AS INTEGER),
  COALESCE(SUM("tracks"."size"), 0),
  SUM(CASE WHEN ("tracks"."title" IS NULL OR "tracks"."title" = '') THEN 1 ELSE 0 END),
  SUM(CASE WHEN ("tracks"."artist" IS NULL OR "tracks"."artist" = '') THEN 1 ELSE 0 END),
  SUM(CASE WHEN ("tracks"."album" IS NULL OR "tracks"."album" = '') THEN 1 ELSE 0 END),
  SUM(CASE WHEN ("tracks"."album_artist" IS NULL OR "tracks"."album_artist" = '') THEN 1 ELSE 0 END),
  SUM(CASE WHEN ("tracks"."genre" IS NULL OR "tracks"."genre" = '') THEN 1 ELSE 0 END),
  SUM(CASE WHEN "tracks"."year" IS NULL THEN 1 ELSE 0 END),
  SUM(CASE WHEN "tracks"."track_no" IS NULL THEN 1 ELSE 0 END),
  SUM(CASE WHEN "tracks"."has_cover" = 0 THEN 1 ELSE 0 END),
  SUM(CASE WHEN (
    "tracks"."missing" != 0
    OR ("tracks"."scan_error" IS NOT NULL)
    OR "tracks"."has_cover" = 0
    OR ("tracks"."title" IS NULL OR "tracks"."title" = '')
    OR ("tracks"."artist" IS NULL OR "tracks"."artist" = '')
    OR ("tracks"."album" IS NULL OR "tracks"."album" = '')
  ) THEN 1 ELSE 0 END),
  SUM(CASE WHEN "tracks"."added_at" >= ?1 THEN 1 ELSE 0 END),
  SUM(CASE WHEN "tracks"."missing" != 0 THEN 1 ELSE 0 END)
"#
    };
}

const STATS_ALL_SQL: &str = concat!(
    stats_select_sql!(),
    r#"FROM "tracks" GROUP BY "tracks"."container" ORDER BY "tracks"."container" ASC"#
);

const STATS_SCOPED_CROSS_SQL: &str = concat!(
    stats_select_sql!(),
    r#"FROM "tracks" CROSS JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?2 GROUP BY "tracks"."container" ORDER BY "tracks"."container" ASC"#
);

const STATS_SCOPED_ID_IDX_SQL: &str = concat!(
    stats_select_sql!(),
    r#"FROM "worklist_tracks" "wt" INNER JOIN "tracks" INDEXED BY "tracks_id_facet_cover" ON "tracks"."id" = "wt"."track_id" WHERE "wt"."worklist_id" = ?2 GROUP BY "tracks"."container" ORDER BY "tracks"."container" ASC"#
);

/// Counts and overview for one scope, read from the same snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LibraryStats {
    pub counts: ViewCounts,
    pub overview: Overview,
}

struct RevEntry<K, V> {
    key: K,
    revision: u64,
    value: V,
    last_used: u64,
}

struct RevLru<K, V, const CAP: usize> {
    entries: Mutex<Vec<RevEntry<K, V>>>,
    clock: AtomicU64,
}

impl<K, V, const CAP: usize> Default for RevLru<K, V, CAP> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            clock: AtomicU64::new(0),
        }
    }
}

impl<K: PartialEq, V: Clone, const CAP: usize> RevLru<K, V, CAP> {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<RevEntry<K, V>>> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn get(&self, key: &K, revision: u64) -> Option<V> {
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.lock();
        let entry = entries
            .iter_mut()
            .find(|entry| entry.revision == revision && entry.key == *key)?;
        entry.last_used = tick;
        Some(entry.value.clone())
    }

    fn put(&self, key: K, revision: u64, value: V) {
        let tick = self.clock.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.lock();
        entries.retain(|entry| entry.revision == revision && entry.key != key);
        if entries.len() >= CAP
            && let Some(oldest) = entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(index, _)| index)
        {
            entries.swap_remove(oldest);
        }
        entries.push(RevEntry {
            key,
            revision,
            value,
            last_used: tick,
        });
    }
    fn get_or_compute(
        &self,
        key: K,
        revision: u64,
        compute: impl FnOnce() -> DbResult<V>,
    ) -> DbResult<V> {
        if let Some(hit) = self.get(&key, revision) {
            return Ok(hit);
        }
        let value = compute()?;
        self.put(key, revision, value.clone());
        Ok(value)
    }
}

pub(crate) type SelectionSummaryCacheKey = (Option<i64>, usize, [u8; 32]);

/// Recently computed revision-keyed read snapshots, shared by every clone of a [`LibraryDatabase`].
#[derive(Default)]
pub(crate) struct StatsCache {
    stats: RevLru<(Option<i64>, String), LibraryStats, CACHE_ENTRIES>,
    albums: RevLru<Option<i64>, Vec<AlbumGroup>, CACHE_ENTRIES>,
    artists: RevLru<Option<i64>, Vec<ArtistGroup>, CACHE_ENTRIES>,
    field_values: RevLru<(ListField, Option<i64>), Vec<ValueCount>, FIELD_VALUES_CACHE_ENTRIES>,
    selection_summaries:
        RevLru<SelectionSummaryCacheKey, SelectionSummary, SELECTION_SUMMARY_CACHE_ENTRIES>,
    total_counts: RevLru<Option<i64>, i64, CACHE_ENTRIES>,
    misses: AtomicU64,
}

impl StatsCache {
    /// Times the stats had to be computed rather than served from the cache.
    pub(crate) fn misses(&self) -> u64 {
        self.misses.load(Ordering::Relaxed)
    }

    pub(crate) fn get_or_compute_albums(
        &self,
        revision: u64,
        worklist_id: Option<i64>,
        compute: impl FnOnce() -> DbResult<Vec<AlbumGroup>>,
    ) -> DbResult<Vec<AlbumGroup>> {
        self.albums.get_or_compute(worklist_id, revision, compute)
    }

    pub(crate) fn get_or_compute_artists(
        &self,
        revision: u64,
        worklist_id: Option<i64>,
        compute: impl FnOnce() -> DbResult<Vec<ArtistGroup>>,
    ) -> DbResult<Vec<ArtistGroup>> {
        self.artists.get_or_compute(worklist_id, revision, compute)
    }

    pub(crate) fn get_or_compute_field_values(
        &self,
        revision: u64,
        field: ListField,
        worklist_id: Option<i64>,
        compute: impl FnOnce() -> DbResult<Vec<ValueCount>>,
    ) -> DbResult<Vec<ValueCount>> {
        self.field_values
            .get_or_compute((field, worklist_id), revision, compute)
    }

    pub(crate) fn get_or_compute_selection_summary(
        &self,
        revision: u64,
        key: SelectionSummaryCacheKey,
        compute: impl FnOnce() -> DbResult<SelectionSummary>,
    ) -> DbResult<SelectionSummary> {
        self.selection_summaries
            .get_or_compute(key, revision, compute)
    }

    pub(crate) fn get_total_count(&self, revision: u64, worklist_id: Option<i64>) -> Option<i64> {
        self.total_counts.get(&worklist_id, revision)
    }

    pub(crate) fn put_total_count(&self, revision: u64, worklist_id: Option<i64>, count: i64) {
        self.total_counts.put(worklist_id, revision, count);
    }
}

/// Counts and overview for `worklist_id` (`None` = whole library), from the cache when no row
/// has been written since they were computed.
pub(crate) fn library_stats(
    db: &LibraryDatabase,
    worklist_id: Option<i64>,
) -> DbResult<LibraryStats> {
    let cache = db.stats_cache();
    let revision = db.data_revision();
    let cutoff = recently_added_cutoff_minute_iso();
    let key = (worklist_id, cutoff);
    if let Some(stats) = cache.stats.get(&key, revision) {
        return Ok(stats);
    }
    cache.misses.fetch_add(1, Ordering::Relaxed);
    let telemetry = db.telemetry();
    let stats = db.with_read(|conn| compute_stats(conn, telemetry, worklist_id, &key.1))?;
    cache.stats.put(key, revision, stats.clone());
    Ok(stats)
}

fn compute_stats(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: Option<i64>,
    cutoff: &str,
) -> DbResult<LibraryStats> {
    let mut groups = Vec::new();
    let mut read_group = |row: &rusqlite::Row<'_>| -> rusqlite::Result<()> {
        groups.push(Group {
            container: row.get(0)?,
            tracks: row.get(1)?,
            duration_ms: row.get(2)?,
            size: row.get(3)?,
            missing: MissingCounts {
                title: row.get(4)?,
                artist: row.get(5)?,
                album: row.get(6)?,
                album_artist: row.get(7)?,
                genre: row.get(8)?,
                year: row.get(9)?,
                track_no: row.get(10)?,
                cover: row.get(11)?,
            },
            needs_attention: row.get(12)?,
            recently_added: row.get(13)?,
            missing_files: row.get(14)?,
        });
        Ok(())
    };
    if let Some(wl_id) = worklist_id {
        let sql = if prefer_tracks_driving_worklist(conn, telemetry, wl_id)? {
            STATS_SCOPED_CROSS_SQL
        } else {
            STATS_SCOPED_ID_IDX_SQL
        };
        let mut stmt = conn.prepare_cached(sql)?;
        let mut rows = stmt.query(rusqlite::params![cutoff, wl_id])?;
        while let Some(row) = rows.next()? {
            read_group(row)?;
        }
    } else {
        let mut stmt = conn.prepare_cached(STATS_ALL_SQL)?;
        let mut rows = stmt.query([cutoff])?;
        while let Some(row) = rows.next()? {
            read_group(row)?;
        }
    }
    telemetry.record_db_query(groups.len());

    let mut root_stmt =
        conn.prepare_cached(r#"SELECT MAX("last_scan_at") FROM "library_roots""#)?;
    let last_scan_at: Option<String> = root_stmt.query_row((), |row| row.get(0))?;
    telemetry.record_db_query(1);

    Ok(fold_groups(groups, last_scan_at))
}

struct Group {
    container: String,
    tracks: i64,
    duration_ms: i64,
    size: i64,
    missing: MissingCounts,
    needs_attention: i64,
    recently_added: i64,
    missing_files: i64,
}

fn fold_groups(groups: Vec<Group>, last_scan_at: Option<String>) -> LibraryStats {
    let mut counts = ViewCounts {
        all: 0,
        needs_attention: 0,
        recently_added: 0,
        missing: 0,
    };
    let mut missing = MissingCounts {
        title: 0,
        artist: 0,
        album: 0,
        album_artist: 0,
        genre: 0,
        year: 0,
        track_no: 0,
        cover: 0,
    };
    let mut total_duration_ms = 0_i64;
    let mut total_size = 0_i64;
    let mut by_format = Vec::with_capacity(groups.len());
    for group in groups {
        counts.all += group.tracks;
        counts.needs_attention += group.needs_attention;
        counts.recently_added += group.recently_added;
        counts.missing += group.missing_files;
        total_duration_ms = total_duration_ms.saturating_add(group.duration_ms);
        total_size = total_size.saturating_add(group.size);
        missing.title += group.missing.title;
        missing.artist += group.missing.artist;
        missing.album += group.missing.album;
        missing.album_artist += group.missing.album_artist;
        missing.genre += group.missing.genre;
        missing.year += group.missing.year;
        missing.track_no += group.missing.track_no;
        missing.cover += group.missing.cover;
        by_format.push(ValueCount {
            value: group.container,
            count: group.tracks,
        });
    }
    LibraryStats {
        overview: Overview {
            total_tracks: counts.all,
            by_format,
            missing,
            total_duration_ms,
            total_size,
            last_scan_at,
        },
        counts,
    }
}
