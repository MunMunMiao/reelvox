//! Selection totals behind `selection_summary` and `worklists.selectionSummary`: count,
//! duration, containers, cover and shared tag fields of a set of track ids.
//!
//! Up to 64 ids are read with one `IN (…)` statement per power-of-two bucket; larger
//! selections use a grouped `json_each` pass that stops comparing a field once it is mixed.
//! Moved here from `rv-app` so the SQL lives with the crate that owns `tracks`
//! (`docs/project-decisions.md` #28).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension};
use rv_core::{
    InvocationMetricsRegistry, SelectionCoverKind, SelectionCoverSummary, SelectionSharedField,
    SelectionSummary,
};

use crate::schema::{DatabaseError, DbResult};
use crate::worklist_order::json_id_array;

const SMALL_SELECTION_THRESHOLD: usize = 64;
const SMALL_IN_BUCKET_COUNT: usize = 5; // buckets 4..=64 (2^2 .. 2^6)
const TEXT_FIELD_NAMES: [&str; 6] = [
    "title",
    "artist",
    "album",
    "albumArtist",
    "genre",
    "comment",
];
const INT_FIELD_NAMES: [&str; 3] = ["year", "trackNo", "discNo"];
const ALL_FIELD_BITS: u16 = (1 << 9) - 1;
const BIT_COMMENT: u16 = 1 << 5;
const BIT_DISC_NO: u16 = 1 << 8;

const SELECTION_REF_COLUMNS: &str = r#"
"tracks"."id", "tracks"."duration_ms", "tracks"."container", "tracks"."has_cover", "tracks"."cover_hash",
"tracks"."title", "tracks"."artist", "tracks"."album", "tracks"."album_artist", "tracks"."genre",
"tracks"."comment", "tracks"."year", "tracks"."track_no", "tracks"."disc_no"
"#;

#[derive(Default)]
enum FieldAcc<T> {
    #[default]
    Unseen,
    AllEmpty,
    AllSame(T),
    Mixed,
}

impl FieldAcc<String> {
    #[inline]
    fn observe_ref(&mut self, value: Option<&str>) -> bool {
        let s = value.unwrap_or("");
        match self {
            Self::Unseen => {
                *self = if s.is_empty() {
                    Self::AllEmpty
                } else {
                    Self::AllSame(s.to_owned())
                };
            }
            Self::AllEmpty if !s.is_empty() => {
                *self = Self::Mixed;
                return true;
            }
            Self::AllSame(first) if s != first => {
                *self = Self::Mixed;
                return true;
            }
            Self::Mixed => return true,
            _ => {}
        }
        false
    }

    #[inline]
    fn seed_param(&self) -> (i64, &str) {
        match self {
            Self::Unseen => unreachable!("TextFieldAcc::seed_param called while Unseen"),
            Self::AllEmpty => (1, ""),
            Self::AllSame(val) => (1, val.as_str()),
            Self::Mixed => (0, ""),
        }
    }

    fn finish(self) -> SelectionSharedField {
        match self {
            Self::Unseen | Self::AllEmpty => SelectionSharedField::Empty,
            Self::AllSame(value) => SelectionSharedField::Same { value },
            Self::Mixed => SelectionSharedField::Mixed,
        }
    }
}

impl FieldAcc<i64> {
    #[inline]
    fn observe(&mut self, value: Option<i64>) -> bool {
        match (&*self, value) {
            (Self::Unseen, None) => *self = Self::AllEmpty,
            (Self::Unseen, Some(v)) => *self = Self::AllSame(v),
            (Self::AllEmpty, None) => {}
            (Self::AllSame(first), Some(v)) if *first == v => {}
            (Self::Mixed, _) => return true,
            _ => {
                *self = Self::Mixed;
                return true;
            }
        }
        false
    }

    #[inline]
    fn seed_param(&self) -> (i64, Option<i64>) {
        match self {
            Self::Unseen => unreachable!("IntFieldAcc::seed_param called while Unseen"),
            Self::AllEmpty => (1, None),
            Self::AllSame(val) => (1, Some(*val)),
            Self::Mixed => (0, None),
        }
    }

    fn finish(self) -> SelectionSharedField {
        match self {
            Self::Unseen | Self::AllEmpty => SelectionSharedField::Empty,
            Self::AllSame(value) => SelectionSharedField::Same {
                value: value.to_string(),
            },
            Self::Mixed => SelectionSharedField::Mixed,
        }
    }
}

fn empty_selection_summary() -> SelectionSummary {
    SelectionSummary {
        count: 0,
        total_duration_ms: 0,
        by_container: BTreeMap::new(),
        cover: SelectionCoverSummary {
            kind: SelectionCoverKind::None,
            sample_track_id: None,
            preview_url: None,
        },
        shared_fields: BTreeMap::new(),
    }
}

#[inline]
fn col_opt_str<'a>(row: &'a rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<&'a str>> {
    match row.get_ref(idx)? {
        ValueRef::Null => Ok(None),
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).map(Some).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(
                idx,
                rusqlite::types::Type::Text,
                Box::new(err),
            )
        }),
        other => Err(rusqlite::Error::InvalidColumnType(
            idx,
            String::new(),
            other.data_type(),
        )),
    }
}

#[inline]
fn col_opt_i64(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<i64>> {
    match row.get_ref(idx)? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(v) => Ok(Some(v)),
        other => Err(rusqlite::Error::InvalidColumnType(
            idx,
            String::new(),
            other.data_type(),
        )),
    }
}

fn small_ref_sql(worklist_some: bool, bucket: usize) -> &'static str {
    static WL: [OnceLock<String>; SMALL_IN_BUCKET_COUNT] =
        [const { OnceLock::new() }; SMALL_IN_BUCKET_COUNT];
    static NO_WL: [OnceLock<String>; SMALL_IN_BUCKET_COUNT] =
        [const { OnceLock::new() }; SMALL_IN_BUCKET_COUNT];
    debug_assert!(bucket.is_power_of_two() && (4..=SMALL_SELECTION_THRESHOLD).contains(&bucket));
    let slot = (bucket.trailing_zeros() as usize) - 2;
    let table = if worklist_some { &WL } else { &NO_WL };
    table[slot]
        .get_or_init(|| {
            let mut sql = String::with_capacity(bucket * 2 + 256);
            sql.push_str("SELECT ");
            sql.push_str(SELECTION_REF_COLUMNS);
            sql.push_str(r#" FROM "tracks""#);
            if worklist_some {
                sql.push_str(
                    r#" INNER JOIN "worklist_tracks" "wt" ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?"#,
                );
            }
            sql.push_str(r#" WHERE "tracks"."id" IN ("#);
            for i in 0..bucket {
                if i > 0 {
                    sql.push(',');
                }
                sql.push('?');
            }
            sql.push(')');
            sql
        })
        .as_str()
}

macro_rules! sel_sql {
    ($select:expr, $indexed:literal, json_wl, $p1:literal, $p2:literal) => {
        concat!(
            r#"WITH "sel"("id") AS (SELECT "value" FROM json_each(?"#,
            $p1,
            r#")) SELECT "#,
            $select,
            r#" FROM "sel" CROSS JOIN "tracks" "t" "#,
            $indexed,
            r#" ON "t"."id" = "sel"."id" CROSS JOIN "worklist_tracks" "wt" ON "wt"."worklist_id" = ?"#,
            $p2,
            r#" AND "wt"."track_id" = "t"."id" GROUP BY "t"."container""#,
        )
    };
    ($select:expr, $indexed:literal, json_no_wl, $p1:literal) => {
        concat!(
            r#"WITH "sel"("id") AS (SELECT "value" FROM json_each(?"#,
            $p1,
            r#")) SELECT "#,
            $select,
            r#" FROM "sel" CROSS JOIN "tracks" "t" "#,
            $indexed,
            r#" ON "t"."id" = "sel"."id" GROUP BY "t"."container""#,
        )
    };
    ($select:expr, $indexed:literal, range_wl, $p1:literal, $p2:literal, $p3:literal) => {
        concat!(
            r#"SELECT "#,
            $select,
            r#" FROM "worklist_tracks" "wt" CROSS JOIN "tracks" "t" "#,
            $indexed,
            r#" ON "t"."id" = "wt"."track_id" WHERE "wt"."worklist_id" = ?"#,
            $p3,
            r#" AND "wt"."track_id" BETWEEN ?"#,
            $p1,
            r#" AND ?"#,
            $p2,
            r#" GROUP BY "t"."container""#,
        )
    };
    ($select:expr, $indexed:literal, range_no_wl, $p1:literal, $p2:literal) => {
        concat!(
            r#"SELECT "#,
            $select,
            r#" FROM "tracks" "t" "#,
            $indexed,
            r#" WHERE "t"."id" BETWEEN ?"#,
            $p1,
            r#" AND ?"#,
            $p2,
            r#" GROUP BY "t"."container""#,
        )
    };
}

macro_rules! fast4_select {
    () => {
        r#""t"."container", COUNT(*), COALESCE(SUM("t"."duration_ms"), 0), SUM("t"."has_cover" != 0)"#
    };
}
macro_rules! cover_facet_select {
    () => {
        concat!(
            fast4_select!(),
            r#",
       MAX(?1 AND COALESCE("t"."title", '') != ?2),
       MAX(?3 AND COALESCE("t"."artist", '') != ?4),
       MAX(?5 AND COALESCE("t"."album", '') != ?6),
       MAX(?7 AND COALESCE("t"."album_artist", '') != ?8),
       MAX(?9 AND COALESCE("t"."genre", '') != ?10),
       MAX(?11 AND "t"."year" IS NOT ?12),
       MAX(?13 AND "t"."track_no" IS NOT ?14)"#
        )
    };
}
macro_rules! short_circuit_select {
    () => {
        concat!(
            fast4_select!(),
            r#",
       MAX(?1  AND ("t"."has_cover" = 0 OR "t"."cover_hash" IS NOT ?2)),
       MAX(?3  AND COALESCE("t"."title", '') != ?4),
       MAX(?5  AND COALESCE("t"."artist", '') != ?6),
       MAX(?7  AND COALESCE("t"."album", '') != ?8),
       MAX(?9  AND COALESCE("t"."album_artist", '') != ?10),
       MAX(?11 AND COALESCE("t"."genre", '') != ?12),
       MAX(?13 AND COALESCE("t"."comment", '') != ?14),
       MAX(?15 AND "t"."year" IS NOT ?16),
       MAX(?17 AND "t"."track_no" IS NOT ?18),
       MAX(?19 AND "t"."disc_no" IS NOT ?20)"#
        )
    };
}

const FAST4_JSON_WL_SQL: &str = sel_sql!(
    fast4_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    json_wl,
    1,
    2
);
const FAST4_JSON_NO_WL_SQL: &str = sel_sql!(
    fast4_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    json_no_wl,
    1
);
const FAST4_RANGE_WL_SQL: &str = sel_sql!(
    fast4_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    range_wl,
    1,
    2,
    3
);
const FAST4_RANGE_NO_WL_SQL: &str = sel_sql!(
    fast4_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    range_no_wl,
    1,
    2
);

const COVER_FACET_EQ_WL_SQL: &str = sel_sql!(
    cover_facet_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    json_wl,
    15,
    16
);
const COVER_FACET_EQ_NO_WL_SQL: &str = sel_sql!(
    cover_facet_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    json_no_wl,
    15
);
const COVER_FACET_RANGE_WL_SQL: &str = sel_sql!(
    cover_facet_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    range_wl,
    15,
    16,
    17
);
const COVER_FACET_RANGE_NO_WL_SQL: &str = sel_sql!(
    cover_facet_select!(),
    r#"INDEXED BY "tracks_id_facet_cover""#,
    range_no_wl,
    15,
    16
);

const SHORT_CIRCUIT_EQ_JSON_WL_SQL: &str = sel_sql!(short_circuit_select!(), "", json_wl, 21, 22);
const SHORT_CIRCUIT_EQ_JSON_NO_WL_SQL: &str = sel_sql!(short_circuit_select!(), "", json_no_wl, 21);
const SHORT_CIRCUIT_RANGE_WL_SQL: &str =
    sel_sql!(short_circuit_select!(), "", range_wl, 21, 22, 23);
const SHORT_CIRCUIT_RANGE_NO_WL_SQL: &str =
    sel_sql!(short_circuit_select!(), "", range_no_wl, 21, 22);

/// Returns `Some((min, max))` iff `unique` (distinct IDs) equals the full integer interval `[min, max]`.
pub(crate) fn contiguous_unique_range(unique: &[i64]) -> Option<(i64, i64)> {
    let (&first, rest) = unique.split_first()?;
    let (mut lo, mut hi) = (first, first);
    for &id in rest {
        lo = lo.min(id);
        hi = hi.max(id);
    }
    let span = hi.checked_sub(lo)?.checked_add(1)?;
    (usize::try_from(span).ok() == Some(unique.len())).then_some((lo, hi))
}

struct SelectionSummaryAcc {
    count: i64,
    total_duration_ms: i64,
    containers: Vec<(String, i64)>,
    covered_count: i64,
    sample_track_id: Option<i64>,
    common_cover_hash: Option<Option<String>>,
    cover_hash_active: bool,
    active_fields: u16,
    text_fields: [FieldAcc<String>; 6],
    int_fields: [FieldAcc<i64>; 3],
}

impl Default for SelectionSummaryAcc {
    fn default() -> Self {
        Self {
            count: 0,
            total_duration_ms: 0,
            containers: Vec::with_capacity(6),
            covered_count: 0,
            sample_track_id: None,
            common_cover_hash: None,
            cover_hash_active: true,
            active_fields: ALL_FIELD_BITS,
            text_fields: std::array::from_fn(|_| FieldAcc::default()),
            int_fields: std::array::from_fn(|_| FieldAcc::default()),
        }
    }
}

impl SelectionSummaryAcc {
    #[inline]
    fn add_container(&mut self, container: &str, delta: i64) {
        if let Some((_, slot)) = self.containers.iter_mut().find(|(k, _)| k == container) {
            *slot += delta;
        } else {
            self.containers.push((container.to_owned(), delta));
        }
    }

    #[inline]
    fn observe_group_totals_fields(
        count: &mut i64,
        total_duration_ms: &mut i64,
        covered_count: &mut i64,
        containers: &mut Vec<(String, i64)>,
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<()> {
        let container = col_opt_str(row, 0)?.unwrap_or("");
        let g_count: i64 = row.get(1)?;
        *count += g_count;
        *total_duration_ms += row.get::<_, i64>(2)?;
        *covered_count += row.get::<_, i64>(3)?;
        if let Some((_, slot)) = containers.iter_mut().find(|(k, _)| k == container) {
            *slot += g_count;
        } else {
            containers.push((container.to_owned(), g_count));
        }
        Ok(())
    }

    fn apply_mismatch_mask(&mut self, mask: u16) {
        if (mask & (1 << 9)) != 0 {
            self.common_cover_hash = Some(None);
            self.cover_hash_active = false;
        }
        for (i, field) in self.text_fields.iter_mut().enumerate() {
            if (mask & (1 << i)) != 0 {
                *field = FieldAcc::Mixed;
            }
        }
        for (i, field) in self.int_fields.iter_mut().enumerate() {
            if (mask & (1 << (6 + i))) != 0 {
                *field = FieldAcc::Mixed;
            }
        }
    }

    fn observe_ref_batch(
        &mut self,
        conn: &Connection,
        worklist_id: Option<i64>,
        slice: &[i64],
    ) -> DbResult<usize> {
        let bucket = slice
            .len()
            .next_power_of_two()
            .clamp(4, SMALL_SELECTION_THRESHOLD);
        let mut stmt = conn.prepare_cached(small_ref_sql(worklist_id.is_some(), bucket))?;
        let id_iter = slice
            .iter()
            .copied()
            .chain(std::iter::repeat_n(slice[0], bucket - slice.len()));
        let mut rows = if let Some(wl_id) = worklist_id {
            stmt.query(rusqlite::params_from_iter(
                std::iter::once(wl_id).chain(id_iter),
            ))?
        } else {
            stmt.query(rusqlite::params_from_iter(id_iter))?
        };

        let mut best_cover_pos = usize::MAX;
        let mut rows_read = 0_usize;
        while let Some(row) = rows.next()? {
            rows_read += 1;
            let id: i64 = row.get(0)?;
            self.count += 1;
            self.total_duration_ms += row.get::<_, i64>(1)?;
            self.add_container(col_opt_str(row, 2)?.unwrap_or(""), 1);

            if row.get::<_, i64>(3)? != 0 {
                self.covered_count += 1;
                if best_cover_pos > 0
                    && let Some(pos) = slice[..best_cover_pos.min(slice.len())]
                        .iter()
                        .position(|&x| x == id)
                {
                    best_cover_pos = pos;
                    self.sample_track_id = Some(id);
                }
                if self.cover_hash_active {
                    let hash_ref = col_opt_str(row, 4)?.filter(|h| !h.is_empty());
                    match &self.common_cover_hash {
                        None => {
                            self.common_cover_hash = Some(hash_ref.map(str::to_owned));
                            if hash_ref.is_none() {
                                self.cover_hash_active = false;
                            }
                        }
                        Some(Some(expected)) if hash_ref == Some(expected.as_str()) => {}
                        _ => {
                            self.common_cover_hash = Some(None);
                            self.cover_hash_active = false;
                        }
                    }
                }
            } else if self.cover_hash_active {
                self.common_cover_hash = Some(None);
                self.cover_hash_active = false;
            }

            if self.active_fields != 0 {
                for (i, field) in self.text_fields.iter_mut().enumerate() {
                    let bit = 1_u16 << i;
                    if (self.active_fields & bit) != 0
                        && field.observe_ref(col_opt_str(row, 5 + i)?)
                    {
                        self.active_fields &= !bit;
                    }
                }
                for (i, field) in self.int_fields.iter_mut().enumerate() {
                    let bit = 1_u16 << (6 + i);
                    if (self.active_fields & bit) != 0 && field.observe(col_opt_i64(row, 11 + i)?) {
                        self.active_fields &= !bit;
                    }
                }
            }
        }
        Ok(rows_read)
    }

    fn finish(self) -> SelectionSummary {
        if self.count == 0 {
            return empty_selection_summary();
        }
        let cover_kind = if self.covered_count == 0 {
            SelectionCoverKind::None
        } else if self.covered_count == self.count
            && matches!(self.common_cover_hash, Some(Some(_)))
        {
            SelectionCoverKind::Same
        } else {
            SelectionCoverKind::Mixed
        };
        let mut shared_fields = BTreeMap::new();
        for (name, field) in TEXT_FIELD_NAMES.into_iter().zip(self.text_fields) {
            shared_fields.insert(name.to_owned(), field.finish());
        }
        for (name, field) in INT_FIELD_NAMES.into_iter().zip(self.int_fields) {
            shared_fields.insert(name.to_owned(), field.finish());
        }
        SelectionSummary {
            count: self.count,
            total_duration_ms: self.total_duration_ms,
            by_container: self.containers.into_iter().collect(),
            cover: SelectionCoverSummary {
                kind: cover_kind,
                sample_track_id: self.sample_track_id,
                preview_url: self
                    .sample_track_id
                    .map(|id| format!("rv-media://cover/{id}")),
            },
            shared_fields,
        }
    }
}

pub(crate) fn summarize_selection_on_conn(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: Option<i64>,
    track_ids: &[i64],
) -> DbResult<SelectionSummary> {
    if let Some(wl_id) = worklist_id {
        let mut exists_stmt =
            conn.prepare_cached(r#"SELECT 1 FROM "worklists" WHERE "id" = ?1 LIMIT 1"#)?;
        let found: Option<i64> = exists_stmt
            .query_row([wl_id], |row| row.get(0))
            .optional()?;
        telemetry.record_db_query(usize::from(found.is_some()));
        if found.is_none() {
            return Err(DatabaseError::not_found(format!(
                "Worklist {wl_id} not found"
            )));
        }
    }
    if track_ids.is_empty() {
        return Ok(empty_selection_summary());
    }
    let (unique, already_sorted): (Cow<'_, [i64]>, bool) =
        if track_ids.windows(2).all(|w| w[0] < w[1]) {
            (Cow::Borrowed(track_ids), true)
        } else if track_ids.windows(2).all(|w| w[0] > w[1]) {
            (Cow::Borrowed(track_ids), false)
        } else {
            (Cow::Owned(rv_core::dedup_ids(track_ids)), false)
        };
    if unique.len() <= SMALL_SELECTION_THRESHOLD {
        let mut acc = SelectionSummaryAcc::default();
        let rows_read = acc.observe_ref_batch(conn, worklist_id, &unique)?;
        telemetry.record_db_query(rows_read);
        Ok(acc.finish())
    } else {
        summarize_large_grouped_pass(conn, telemetry, worklist_id, &unique, already_sorted)
    }
}

fn summarize_large_grouped_pass(
    conn: &Connection,
    telemetry: &InvocationMetricsRegistry,
    worklist_id: Option<i64>,
    unique: &[i64],
    already_sorted: bool,
) -> DbResult<SelectionSummary> {
    let mut acc = SelectionSummaryAcc::default();
    let mut offset = 0_usize;
    let mut probe_len = 16_usize;
    while offset < unique.len() && acc.count == 0 {
        let end = (offset + probe_len).min(unique.len());
        acc.observe_ref_batch(conn, worklist_id, &unique[offset..end])?;
        offset = end;
        probe_len = (probe_len * 2).min(SMALL_SELECTION_THRESHOLD);
    }

    if offset < unique.len() {
        let remaining = &unique[offset..];
        let range = contiguous_unique_range(remaining);
        // When IDs form one contiguous interval `[lo, hi]`, avoid JSON serialization, `json_each`,
        // and per-ID B-tree root-to-leaf probes via a single sequential range scan.
        let ids_json = if range.is_none() {
            if already_sorted {
                json_id_array(remaining)
            } else {
                let mut sorted = remaining.to_vec();
                sorted.sort_unstable();
                json_id_array(&sorted)
            }
        } else {
            String::new()
        };

        let needs_table_cols =
            acc.cover_hash_active || (acc.active_fields & (BIT_COMMENT | BIT_DISC_NO)) != 0;

        macro_rules! run_mismatch_pass {
            ($sql_set:expr, $flags_bits:expr, [$($prefix:expr),* $(,)?]) => {{
                let [r_wl, r_no, j_wl, j_no] = $sql_set;
                let sql = match (range.is_some(), worklist_id.is_some()) {
                    (true, true) => r_wl,
                    (true, false) => r_no,
                    (false, true) => j_wl,
                    (false, false) => j_no,
                };
                let mut stmt = conn.prepare_cached(sql)?;
                let mut rows = match (range, worklist_id) {
                    (Some((lo, hi)), Some(wl_id)) => stmt.query(rusqlite::params![$($prefix,)* lo, hi, wl_id])?,
                    (Some((lo, hi)), None) => stmt.query(rusqlite::params![$($prefix,)* lo, hi])?,
                    (None, Some(wl_id)) => stmt.query(rusqlite::params![$($prefix,)* &ids_json, wl_id])?,
                    (None, None) => stmt.query(rusqlite::params![$($prefix,)* &ids_json])?,
                };
                let mut mask = 0_u16;
                while let Some(row) = rows.next()? {
                    SelectionSummaryAcc::observe_group_totals_fields(
                        &mut acc.count,
                        &mut acc.total_duration_ms,
                        &mut acc.covered_count,
                        &mut acc.containers,
                        row,
                    )?;
                    for (col_off, &(flag, bit)) in $flags_bits.iter().enumerate() {
                        if flag != 0 && row.get::<_, i64>(4 + col_off)? != 0 {
                            mask |= bit;
                        }
                    }
                }
                drop(rows);
                drop(stmt);
                mask
            }};
        }

        let mask = if acc.active_fields == 0 && !acc.cover_hash_active {
            run_mismatch_pass!(
                [
                    FAST4_RANGE_WL_SQL,
                    FAST4_RANGE_NO_WL_SQL,
                    FAST4_JSON_WL_SQL,
                    FAST4_JSON_NO_WL_SQL,
                ],
                &[] as &[(i64, u16)],
                []
            )
        } else if !needs_table_cols {
            let t = [0, 1, 2, 3, 4].map(|i| acc.text_fields[i].seed_param());
            let y = acc.int_fields[0].seed_param();
            let tn = acc.int_fields[1].seed_param();
            run_mismatch_pass!(
                [
                    COVER_FACET_RANGE_WL_SQL,
                    COVER_FACET_RANGE_NO_WL_SQL,
                    COVER_FACET_EQ_WL_SQL,
                    COVER_FACET_EQ_NO_WL_SQL,
                ],
                [
                    (t[0].0, 1_u16 << 0),
                    (t[1].0, 1_u16 << 1),
                    (t[2].0, 1_u16 << 2),
                    (t[3].0, 1_u16 << 3),
                    (t[4].0, 1_u16 << 4),
                    (y.0, 1_u16 << 6),
                    (tn.0, 1_u16 << 7),
                ],
                [
                    t[0].0, t[0].1, t[1].0, t[1].1, t[2].0, t[2].1, t[3].0, t[3].1, t[4].0, t[4].1,
                    y.0, y.1, tn.0, tn.1,
                ]
            )
        } else {
            let (c_flag, c_exp) = match (&acc.common_cover_hash, acc.cover_hash_active) {
                (Some(Some(expected)), true) => (1_i64, expected.as_str()),
                _ => (0_i64, ""),
            };
            let t = std::array::from_fn::<_, 6, _>(|i| acc.text_fields[i].seed_param());
            let n = std::array::from_fn::<_, 3, _>(|i| acc.int_fields[i].seed_param());
            run_mismatch_pass!(
                [
                    SHORT_CIRCUIT_RANGE_WL_SQL,
                    SHORT_CIRCUIT_RANGE_NO_WL_SQL,
                    SHORT_CIRCUIT_EQ_JSON_WL_SQL,
                    SHORT_CIRCUIT_EQ_JSON_NO_WL_SQL,
                ],
                [
                    (c_flag, 1_u16 << 9),
                    (t[0].0, 1_u16 << 0),
                    (t[1].0, 1_u16 << 1),
                    (t[2].0, 1_u16 << 2),
                    (t[3].0, 1_u16 << 3),
                    (t[4].0, 1_u16 << 4),
                    (t[5].0, 1_u16 << 5),
                    (n[0].0, 1_u16 << 6),
                    (n[1].0, 1_u16 << 7),
                    (n[2].0, 1_u16 << 8),
                ],
                [
                    c_flag, c_exp, t[0].0, t[0].1, t[1].0, t[1].1, t[2].0, t[2].1, t[3].0, t[3].1,
                    t[4].0, t[4].1, t[5].0, t[5].1, n[0].0, n[0].1, n[1].0, n[1].1, n[2].0, n[2].1,
                ]
            )
        };
        acc.apply_mismatch_mask(mask);

        if acc.covered_count > 0 && acc.sample_track_id.is_none() {
            let ordered_json = json_id_array(remaining);
            acc.sample_track_id = find_first_covered_track_id(conn, worklist_id, &ordered_json)?;
        }
    }
    telemetry.record_db_query(usize::try_from(acc.count).unwrap_or(usize::MAX));
    Ok(acc.finish())
}

fn find_first_covered_track_id(
    conn: &Connection,
    worklist_id: Option<i64>,
    ids_json: &str,
) -> DbResult<Option<i64>> {
    const WL_SQL: &str = r#"
        WITH "sel"("ord", "id") AS (SELECT "key", "value" FROM json_each(?1))
        SELECT "t"."id" FROM "sel"
        CROSS JOIN "tracks" "t" INDEXED BY "tracks_id_facet_cover" ON "t"."id" = "sel"."id"
        CROSS JOIN "worklist_tracks" "wt" ON "wt"."worklist_id" = ?2 AND "wt"."track_id" = "t"."id"
        WHERE "t"."has_cover" != 0
        ORDER BY CAST("sel"."ord" AS INTEGER) ASC LIMIT 1"#;
    const NO_WL_SQL: &str = r#"
        WITH "sel"("ord", "id") AS (SELECT "key", "value" FROM json_each(?1))
        SELECT "t"."id" FROM "sel"
        CROSS JOIN "tracks" "t" INDEXED BY "tracks_id_facet_cover" ON "t"."id" = "sel"."id"
        WHERE "t"."has_cover" != 0
        ORDER BY CAST("sel"."ord" AS INTEGER) ASC LIMIT 1"#;
    let mut stmt = conn.prepare_cached(if worklist_id.is_some() {
        WL_SQL
    } else {
        NO_WL_SQL
    })?;
    let found = if let Some(wl_id) = worklist_id {
        stmt.query_row((ids_json, wl_id), |row| row.get(0))
            .optional()?
    } else {
        stmt.query_row([ids_json], |row| row.get(0)).optional()?
    };
    Ok(found)
}

/// The chunked `IN (…)` summarizer `rv-db` used before the fast path moved here; kept as the
/// oracle the fast path is compared with.
#[cfg(test)]
mod reference {
    use std::collections::{BTreeMap, HashMap};

    use rusqlite::{Connection, OptionalExtension};
    use rv_core::{
        InvocationMetricsRegistry, SelectionCoverKind, SelectionCoverSummary, SelectionSharedField,
        SelectionSummary,
    };

    use crate::library_repo::{flag, placeholders};
    use crate::schema::{DatabaseError, DbResult};

    const TRACK_SELECTION_SELECT: &str = r#"
    "tracks"."id", "tracks"."duration_ms", "tracks"."container", "tracks"."has_cover", "tracks"."cover_hash",
    "tracks"."title", "tracks"."artist", "tracks"."album", "tracks"."album_artist", "tracks"."genre",
    "tracks"."comment", "tracks"."year", "tracks"."track_no", "tracks"."disc_no"
    "#;

    #[derive(Default)]
    enum TextFieldAcc {
        #[default]
        Unseen,
        AllEmpty,
        AllSame(String),
        Mixed,
    }

    impl TextFieldAcc {
        #[inline]
        fn observe(&mut self, value: Option<&str>) {
            let s = value.unwrap_or("");
            match self {
                Self::Unseen => {
                    if s.is_empty() {
                        *self = Self::AllEmpty;
                    } else {
                        *self = Self::AllSame(s.to_owned());
                    }
                }
                Self::AllEmpty => {
                    if !s.is_empty() {
                        *self = Self::Mixed;
                    }
                }
                Self::AllSame(first) => {
                    if s != first {
                        *self = Self::Mixed;
                    }
                }
                Self::Mixed => {}
            }
        }

        fn finish(self) -> SelectionSharedField {
            match self {
                Self::Unseen | Self::AllEmpty => SelectionSharedField::Empty,
                Self::AllSame(value) => SelectionSharedField::Same { value },
                Self::Mixed => SelectionSharedField::Mixed,
            }
        }
    }

    #[derive(Default)]
    enum IntFieldAcc {
        #[default]
        Unseen,
        AllEmpty,
        AllSame(i64),
        Mixed,
    }

    impl IntFieldAcc {
        #[inline]
        fn observe(&mut self, value: Option<i64>) {
            match (&*self, value) {
                (Self::Unseen, None) => *self = Self::AllEmpty,
                (Self::Unseen, Some(v)) => *self = Self::AllSame(v),
                (Self::AllEmpty, None) => {}
                (Self::AllEmpty, Some(_)) => *self = Self::Mixed,
                (Self::AllSame(first), Some(v)) if *first == v => {}
                (Self::AllSame(_), _) => *self = Self::Mixed,
                (Self::Mixed, _) => {}
            }
        }

        fn finish(self) -> SelectionSharedField {
            match self {
                Self::Unseen | Self::AllEmpty => SelectionSharedField::Empty,
                Self::AllSame(value) => SelectionSharedField::Same {
                    value: value.to_string(),
                },
                Self::Mixed => SelectionSharedField::Mixed,
            }
        }
    }

    fn empty_selection_summary() -> SelectionSummary {
        SelectionSummary {
            count: 0,
            total_duration_ms: 0,
            by_container: BTreeMap::new(),
            cover: SelectionCoverSummary {
                kind: SelectionCoverKind::None,
                sample_track_id: None,
                preview_url: None,
            },
            shared_fields: BTreeMap::new(),
        }
    }

    pub(super) fn summarize(
        conn: &Connection,
        telemetry: &InvocationMetricsRegistry,
        worklist_id: Option<i64>,
        track_ids: &[i64],
    ) -> DbResult<SelectionSummary> {
        if let Some(wl_id) = worklist_id {
            let mut exists_stmt =
                conn.prepare_cached(r#"SELECT 1 FROM "worklists" WHERE "id" = ?1 LIMIT 1"#)?;
            let found: Option<i64> = exists_stmt
                .query_row([wl_id], |row| row.get(0))
                .optional()?;
            telemetry.record_db_query(usize::from(found.is_some()));
            if found.is_none() {
                return Err(DatabaseError::not_found(format!(
                    "Worklist {wl_id} not found"
                )));
            }
        }

        if track_ids.is_empty() {
            return Ok(empty_selection_summary());
        }

        let mut pos_by_id = HashMap::with_capacity(track_ids.len());
        let mut unique = Vec::with_capacity(track_ids.len());
        for &id in track_ids {
            let next_pos = unique.len();
            if pos_by_id.entry(id).or_insert(next_pos) == &next_pos {
                unique.push(id);
            }
        }

        let mut count = 0_i64;
        let mut total_duration_ms = 0_i64;
        let mut by_container: BTreeMap<String, i64> = BTreeMap::new();
        let mut covered_count = 0_i64;
        let mut best_cover_pos = usize::MAX;
        let mut sample_track_id: Option<i64> = None;
        let mut common_cover_hash: Option<Option<String>> = None; // None = no cover yet, Some(Some(h)) = all same hash, Some(None) = mixed/missing hash

        let mut f_title = TextFieldAcc::default();
        let mut f_artist = TextFieldAcc::default();
        let mut f_album = TextFieldAcc::default();
        let mut f_album_artist = TextFieldAcc::default();
        let mut f_genre = TextFieldAcc::default();
        let mut f_comment = TextFieldAcc::default();
        let mut f_year = IntFieldAcc::default();
        let mut f_track_no = IntFieldAcc::default();
        let mut f_disc_no = IntFieldAcc::default();

        for chunk in unique.chunks(500) {
            let sql = if worklist_id.is_some() {
                format!(
                    r#"SELECT {TRACK_SELECTION_SELECT}
                       FROM "tracks"
                       INNER JOIN "worklist_tracks" "wt"
                         ON "wt"."track_id" = "tracks"."id" AND "wt"."worklist_id" = ?
                       WHERE "tracks"."id" IN ({})"#,
                    placeholders(chunk.len())
                )
            } else {
                format!(
                    r#"SELECT {TRACK_SELECTION_SELECT} FROM "tracks" WHERE "tracks"."id" IN ({})"#,
                    placeholders(chunk.len())
                )
            };
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut observe_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<()> {
                let id: i64 = row.get(0)?;
                let duration_ms: i64 = row.get(1)?;
                let container: String = row.get(2)?;
                let has_cover = flag(row.get(3)?);
                let cover_hash: Option<String> = row.get(4)?;
                let title: Option<String> = row.get(5)?;
                let artist: Option<String> = row.get(6)?;
                let album: Option<String> = row.get(7)?;
                let album_artist: Option<String> = row.get(8)?;
                let genre: Option<String> = row.get(9)?;
                let comment: Option<String> = row.get(10)?;
                let year: Option<i64> = row.get(11)?;
                let track_no: Option<i64> = row.get(12)?;
                let disc_no: Option<i64> = row.get(13)?;

                count += 1;
                total_duration_ms += duration_ms;
                if let Some(slot) = by_container.get_mut(&container) {
                    *slot += 1;
                } else {
                    by_container.insert(container, 1);
                }

                if has_cover {
                    covered_count += 1;
                    if let Some(&pos) = pos_by_id.get(&id)
                        && pos < best_cover_pos
                    {
                        best_cover_pos = pos;
                        sample_track_id = Some(id);
                    }
                    match &common_cover_hash {
                        None => {
                            common_cover_hash = Some(cover_hash.filter(|h| !h.is_empty()));
                        }
                        Some(Some(expected)) => {
                            if cover_hash.as_deref() != Some(expected.as_str()) {
                                common_cover_hash = Some(None);
                            }
                        }
                        Some(None) => {}
                    }
                }

                f_title.observe(title.as_deref());
                f_artist.observe(artist.as_deref());
                f_album.observe(album.as_deref());
                f_album_artist.observe(album_artist.as_deref());
                f_genre.observe(genre.as_deref());
                f_comment.observe(comment.as_deref());
                f_year.observe(year);
                f_track_no.observe(track_no);
                f_disc_no.observe(disc_no);
                Ok(())
            };

            let mut chunk_rows = 0usize;
            if let Some(wl_id) = worklist_id {
                let params_iter = std::iter::once(&wl_id).chain(chunk.iter());
                let mut rows = stmt.query(rusqlite::params_from_iter(params_iter))?;
                while let Some(row) = rows.next()? {
                    observe_row(row)?;
                    chunk_rows += 1;
                }
            } else {
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(row) = rows.next()? {
                    observe_row(row)?;
                    chunk_rows += 1;
                }
            }
            telemetry.record_db_query(chunk_rows);
        }

        if count == 0 {
            return Ok(empty_selection_summary());
        }

        let cover_kind = if covered_count == 0 {
            SelectionCoverKind::None
        } else if covered_count == count && matches!(common_cover_hash, Some(Some(_))) {
            SelectionCoverKind::Same
        } else {
            SelectionCoverKind::Mixed
        };

        let mut shared_fields = BTreeMap::new();
        shared_fields.insert("title".to_owned(), f_title.finish());
        shared_fields.insert("artist".to_owned(), f_artist.finish());
        shared_fields.insert("album".to_owned(), f_album.finish());
        shared_fields.insert("albumArtist".to_owned(), f_album_artist.finish());
        shared_fields.insert("genre".to_owned(), f_genre.finish());
        shared_fields.insert("comment".to_owned(), f_comment.finish());
        shared_fields.insert("year".to_owned(), f_year.finish());
        shared_fields.insert("trackNo".to_owned(), f_track_no.finish());
        shared_fields.insert("discNo".to_owned(), f_disc_no.finish());

        Ok(SelectionSummary {
            count,
            total_duration_ms,
            by_container,
            cover: SelectionCoverSummary {
                kind: cover_kind,
                sample_track_id,
                preview_url: sample_track_id.map(|id| format!("rv-media://cover/{id}")),
            },
            shared_fields,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LibraryDatabase, LibraryRepository, NewTrack};

    fn worklist_selection_summary(
        repo: &LibraryRepository,
        worklist_id: i64,
        track_ids: &[i64],
    ) -> DbResult<SelectionSummary> {
        repo.summarize_worklist_selection(worklist_id, track_ids)
    }

    fn selection_summary(
        repo: &LibraryRepository,
        track_ids: &[i64],
    ) -> DbResult<SelectionSummary> {
        repo.summarize_selection(track_ids)
    }

    fn reference_summary(
        repo: &LibraryRepository,
        worklist_id: Option<i64>,
        track_ids: &[i64],
    ) -> SelectionSummary {
        let telemetry = repo.handle().telemetry();
        repo.handle()
            .with_read(|conn| reference::summarize(conn, telemetry, worklist_id, track_ids))
            .unwrap()
    }

    #[test]
    fn selection_summary_matches_the_chunked_reference_across_edge_cases() {
        let db = LibraryDatabase::open_in_memory().unwrap();
        let repo = LibraryRepository::new(db.clone());
        let wl = db.default_worklist_id();
        let other_wl = repo.create_worklist("Other", None).unwrap().id;

        let mk = |idx: usize,
                  container: &str,
                  title: Option<&str>,
                  artist: Option<&str>,
                  genre: Option<&str>,
                  year: Option<i64>,
                  has_cover: bool,
                  cover_hash: Option<&str>| NewTrack {
            path: format!("/lib/{idx}.{container}"),
            track_key: format!("file:/lib/{idx}.{container}"),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: 1_000 + idx as i64,
            mtime: 100,
            container: container.to_owned(),
            codec: container.to_owned(),
            duration_ms: 10_000 + idx as i64 * 100,
            bitrate: Some(320),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: title.map(str::to_owned),
            artist: artist.map(str::to_owned),
            album: Some("".to_owned()),
            album_artist: None,
            genre: genre.map(str::to_owned),
            year,
            track_no: Some(0),
            track_total: None,
            disc_no: Some(1),
            disc_total: None,
            comment: Some("Note".to_owned()),
            has_cover,
            cover_hash: cover_hash.map(str::to_owned),
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        };

        let mut tracks = vec![
            mk(
                0,
                "flac",
                Some("A"),
                Some(""),
                Some("Jazz"),
                Some(0),
                false,
                None,
            ),
            mk(
                1,
                "flac",
                Some("B"),
                None,
                Some("Jazz"),
                Some(0),
                true,
                Some("h1"),
            ),
            mk(
                2,
                "mp3",
                Some("A"),
                Some(""),
                Some("Jazz"),
                Some(0),
                true,
                Some("h1"),
            ),
            mk(
                3,
                "mp3",
                Some(""),
                Some("X"),
                Some("Rock"),
                None,
                true,
                Some(""),
            ),
        ];
        // Add > 64 tracks to exercise large grouped SQL path as well:
        for idx in 4..140 {
            tracks.push(mk(
                idx,
                if idx % 2 == 0 { "flac" } else { "mp3" },
                Some(&format!("T{idx}")),
                Some("Artist"),
                Some("Jazz"),
                Some(2020),
                idx % 3 != 0,
                if idx % 3 != 0 { Some("h_same") } else { None },
            ));
        }

        let report = repo.upsert_tracks(&tracks).unwrap();
        let ids: Vec<i64> = (0..140)
            .map(|i| {
                let c = if i == 0 || i == 1 || (i >= 4 && i % 2 == 0) {
                    "flac"
                } else {
                    "mp3"
                };
                report.track_ids_by_key[&format!("file:/lib/{i}.{c}")]
            })
            .collect();
        repo.add_tracks_to_worklist(wl, &ids).unwrap();
        repo.add_tracks_to_worklist(other_wl, &[ids[1], ids[2]])
            .unwrap();

        // Check empty, missing worklist, small, duplicate, reversed, mixed cover hash, empty string vs null, large (>64):
        assert_eq!(
            worklist_selection_summary(&repo, wl, &[]).unwrap(),
            reference_summary(&repo, Some(wl), &[])
        );
        assert!(worklist_selection_summary(&repo, 999_999, &[]).is_err());

        for subset in [
            vec![ids[0]],
            vec![ids[0], ids[1], ids[2], ids[0]],
            vec![ids[2], ids[1], ids[0]],
            vec![ids[0], ids[1], ids[3]],
            vec![ids[1], ids[2]],
            vec![ids[0], 999_999],
            vec![999_999],
            ids.clone(),
            ids.iter().rev().copied().collect(),
        ] {
            assert_eq!(
                worklist_selection_summary(&repo, wl, &subset).unwrap(),
                reference_summary(&repo, Some(wl), &subset),
                "worklist summary mismatch for subset len {}",
                subset.len()
            );
            assert_eq!(
                worklist_selection_summary(&repo, other_wl, &subset).unwrap(),
                reference_summary(&repo, Some(other_wl), &subset),
                "other_wl summary mismatch for subset len {}",
                subset.len()
            );
            assert_eq!(
                selection_summary(&repo, &subset).unwrap(),
                reference_summary(&repo, None, &subset),
                "library summary mismatch for subset len {}",
                subset.len()
            );
        }

        // Verify trackNo=0 is treated as Same("0") and empty album "" + None albumArtist as Empty:
        let s012 = worklist_selection_summary(&repo, wl, &[ids[0], ids[1], ids[2]]).unwrap();
        assert_eq!(
            s012.shared_fields.get("trackNo"),
            Some(&SelectionSharedField::Same { value: "0".into() })
        );
        assert_eq!(
            s012.shared_fields.get("album"),
            Some(&SelectionSharedField::Empty)
        );
        assert_eq!(
            s012.shared_fields.get("artist"),
            Some(&SelectionSharedField::Empty)
        );
        assert_eq!(
            s012.shared_fields.get("year"),
            Some(&SelectionSharedField::Same { value: "0".into() })
        );

        // Verify cached selection summaries invalidate on worklist/track mutations and never cache NotFound.
        let cached_before = worklist_selection_summary(&repo, other_wl, &[ids[1], ids[2]]).unwrap();
        assert_eq!(cached_before.count, 2);
        repo.remove_tracks_from_worklist(other_wl, &[ids[2]])
            .unwrap();
        let after_remove = worklist_selection_summary(&repo, other_wl, &[ids[1], ids[2]]).unwrap();
        assert_eq!(after_remove.count, 1);
        assert_eq!(
            after_remove,
            reference_summary(&repo, Some(other_wl), &[ids[1], ids[2]])
        );
        repo.delete_worklist(other_wl).unwrap();
        assert!(worklist_selection_summary(&repo, other_wl, &[ids[1]]).is_err());
    }
}
