//! SQLite repository for `track_forensics` audit cache and worklist summaries.
//!
//! All SQL touching `track_forensics` lives strictly inside `crates/rv-db` (Decision #28).

use std::collections::{BTreeMap, HashSet};

use rusqlite::{OptionalExtension, params};
use rv_core::{ForensicsVerdict, TrackForensicsReport, WorklistForensicsOverview};

use crate::library_repo::{LibraryRepository, placeholders};
use crate::schema::{DatabaseError, DbResult};

const CHUNK_SIZE: usize = 400;

impl LibraryRepository {
    /// Inserts or replaces the forensics audit report for `report.track_id`.
    pub fn upsert_track_forensics(&self, report: &TrackForensicsReport) -> DbResult<()> {
        let report_json = serde_json::to_string(report).map_err(|error| {
            DatabaseError::io(format!(
                "failed to serialize track forensics report: {error}"
            ))
        })?;
        let telemetry = self.handle().telemetry();
        self.handle().with_conn_mut(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"
                INSERT INTO "track_forensics" (
                  "track_id", "file_size", "file_mtime", "verdict", "confidence_percent",
                  "container_bit_depth", "effective_bit_depth", "effective_bandwidth_hz",
                  "official_dr", "integrated_lufs", "true_peak_dbtp", "clipped_samples",
                  "md5_valid", "report_json", "analyzed_at"
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                ON CONFLICT("track_id") DO UPDATE SET
                  "file_size" = excluded."file_size",
                  "file_mtime" = excluded."file_mtime",
                  "verdict" = excluded."verdict",
                  "confidence_percent" = excluded."confidence_percent",
                  "container_bit_depth" = excluded."container_bit_depth",
                  "effective_bit_depth" = excluded."effective_bit_depth",
                  "effective_bandwidth_hz" = excluded."effective_bandwidth_hz",
                  "official_dr" = excluded."official_dr",
                  "integrated_lufs" = excluded."integrated_lufs",
                  "true_peak_dbtp" = excluded."true_peak_dbtp",
                  "clipped_samples" = excluded."clipped_samples",
                  "md5_valid" = excluded."md5_valid",
                  "report_json" = excluded."report_json",
                  "analyzed_at" = excluded."analyzed_at"
                "#,
            )?;
            let clipped = i64::try_from(report.clipped_samples).unwrap_or(i64::MAX);
            stmt.execute(params![
                report.track_id,
                report.file_size,
                report.file_mtime,
                report.verdict.as_str(),
                i64::from(report.confidence_percent),
                report.container_bit_depth.map(i64::from),
                report.effective_bit_depth.map(i64::from),
                i64::from(report.effective_bandwidth_hz),
                report.official_dr.map(i64::from),
                report.integrated_lufs.map(f64::from),
                f64::from(report.true_peak_dbtp),
                clipped,
                report.md5_valid.map(i64::from),
                report_json,
                report.analyzed_at,
            ])?;
            telemetry.record_db_write(1);
            Ok(())
        })
    }

    /// Reads the cached forensics audit report for `track_id`, if present.
    pub fn get_track_forensics(&self, track_id: i64) -> DbResult<Option<TrackForensicsReport>> {
        let telemetry = self.handle().telemetry();
        self.handle().with_read(|conn| {
            let mut stmt = conn.prepare_cached(
                r#"SELECT "report_json" FROM "track_forensics" WHERE "track_id" = ?1 LIMIT 1"#,
            )?;
            let raw: Option<String> = stmt.query_row([track_id], |row| row.get(0)).optional()?;
            telemetry.record_db_query(usize::from(raw.is_some()));
            raw.map(|json| parse_report_json(&json)).transpose()
        })
    }

    /// Reads cached forensics reports for `track_ids` in bounded SQLite chunks.
    pub fn get_track_forensics_batch(
        &self,
        track_ids: &[i64],
    ) -> DbResult<BTreeMap<i64, TrackForensicsReport>> {
        if track_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let telemetry = self.handle().telemetry();
        self.handle().with_read(|conn| {
            let mut out = BTreeMap::new();
            for chunk in track_ids.chunks(CHUNK_SIZE) {
                let sql = format!(
                    r#"SELECT "track_id", "report_json" FROM "track_forensics" WHERE "track_id" IN ({})"#,
                    placeholders(chunk.len())
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter().copied()))?;
                let mut count = 0usize;
                while let Some(row) = rows.next()? {
                    let id: i64 = row.get(0)?;
                    let json: String = row.get(1)?;
                    out.insert(id, parse_report_json(&json)?);
                    count += 1;
                }
                telemetry.record_db_query(count);
            }
            Ok(out)
        })
    }

    /// Aggregates forensics verdict counts and mean Official DR14 for a worklist (or the whole library).
    pub fn worklist_forensics_overview(
        &self,
        worklist_id: Option<i64>,
    ) -> DbResult<WorklistForensicsOverview> {
        let telemetry = self.handle().telemetry();
        self.handle().with_read(|conn| {
            let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<WorklistForensicsOverview> {
                Ok(WorklistForensicsOverview {
                    analyzed_count: row.get(0)?,
                    verified_count: row.get(1)?,
                    suspect_transcode_count: row.get(2)?,
                    suspect_upsampled_count: row.get(3)?,
                    padded_bits_count: row.get(4)?,
                    corrupted_count: row.get(5)?,
                    average_dr: row.get(6)?,
                })
            };
            let overview = if let Some(wl_id) = worklist_id {
                let sql = format!(
                    r#"
                    SELECT
                      COUNT(*),
                      COALESCE(SUM(CASE WHEN "tf"."verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "tf"."verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "tf"."verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "tf"."verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "tf"."verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      AVG("tf"."official_dr")
                    FROM "track_forensics" "tf"
                    INNER JOIN "worklist_tracks" "wt"
                      ON "wt"."track_id" = "tf"."track_id" AND "wt"."worklist_id" = ?1
                    "#,
                    ForensicsVerdict::VerifiedLossless.as_str(),
                    ForensicsVerdict::SuspectLossyTranscode.as_str(),
                    ForensicsVerdict::SuspectUpsampledHiRes.as_str(),
                    ForensicsVerdict::PaddedBitDepth.as_str(),
                    ForensicsVerdict::CorruptedStream.as_str(),
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([wl_id], map_row)?
            } else {
                let sql = format!(
                    r#"
                    SELECT
                      COUNT(*),
                      COALESCE(SUM(CASE WHEN "verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN "verdict" = '{}' THEN 1 ELSE 0 END), 0),
                      AVG("official_dr")
                    FROM "track_forensics"
                    "#,
                    ForensicsVerdict::VerifiedLossless.as_str(),
                    ForensicsVerdict::SuspectLossyTranscode.as_str(),
                    ForensicsVerdict::SuspectUpsampledHiRes.as_str(),
                    ForensicsVerdict::PaddedBitDepth.as_str(),
                    ForensicsVerdict::CorruptedStream.as_str(),
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row((), map_row)?
            };
            telemetry.record_db_query(1);
            Ok(overview)
        })
    }

    /// Returns track IDs from `track_ids` whose forensics report is missing or stale relative to
    /// `(tracks.size, tracks.mtime)`.
    pub fn list_track_ids_needing_forensics(&self, track_ids: &[i64]) -> DbResult<Vec<i64>> {
        if track_ids.is_empty() {
            return Ok(Vec::new());
        }
        let telemetry = self.handle().telemetry();
        let needing_set = self.handle().with_read(|conn| {
            let mut needing = HashSet::new();
            for chunk in track_ids.chunks(CHUNK_SIZE) {
                let sql = format!(
                    r#"
                    SELECT "t"."id"
                    FROM "tracks" "t"
                    LEFT JOIN "track_forensics" "tf" ON "tf"."track_id" = "t"."id"
                    WHERE "t"."id" IN ({})
                      AND ("tf"."track_id" IS NULL
                           OR "tf"."file_size" != "t"."size"
                           OR "tf"."file_mtime" != "t"."mtime")
                    "#,
                    placeholders(chunk.len())
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter().copied()))?;
                let mut count = 0usize;
                while let Some(row) = rows.next()? {
                    needing.insert(row.get::<_, i64>(0)?);
                    count += 1;
                }
                telemetry.record_db_query(count);
            }
            Ok::<_, DatabaseError>(needing)
        })?;
        let mut seen = HashSet::with_capacity(needing_set.len());
        let mut ordered = Vec::with_capacity(needing_set.len());
        for &id in track_ids {
            if needing_set.contains(&id) && seen.insert(id) {
                ordered.push(id);
            }
        }
        Ok(ordered)
    }
}

fn parse_report_json(raw: &str) -> DbResult<TrackForensicsReport> {
    serde_json::from_str(raw)
        .map_err(|error| DatabaseError::io(format!("corrupt track_forensics report_json: {error}")))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::BTreeMap;

    use rv_core::{ForensicsReasonCode, ForensicsVerdict, TrackForensicsReport};

    use crate::{LibraryDatabase, LibraryRepository, NewTrack};

    fn sample_track(path: &str, key: &str, size: i64, mtime: i64) -> NewTrack {
        NewTrack {
            path: path.to_owned(),
            track_key: key.to_owned(),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size,
            mtime,
            container: "flac".to_owned(),
            codec: "flac".to_owned(),
            duration_ms: 180_000,
            bitrate: Some(1_000),
            sample_rate: Some(96_000),
            channels: Some(2),
            bit_depth: Some(24),
            title: Some("Test Track".to_owned()),
            artist: Some("Test Artist".to_owned()),
            album: Some("Test Album".to_owned()),
            album_artist: None,
            genre: None,
            year: Some(2024),
            track_no: Some(1),
            track_total: Some(1),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: None,
            has_cover: false,
            cover_hash: None,
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        }
    }

    fn sample_report(
        track_id: i64,
        file_size: i64,
        file_mtime: i64,
        verdict: ForensicsVerdict,
        official_dr: Option<u8>,
    ) -> TrackForensicsReport {
        TrackForensicsReport {
            track_id,
            file_size,
            file_mtime,
            verdict,
            confidence_percent: 95,
            reasons: match verdict {
                ForensicsVerdict::PaddedBitDepth => vec![ForensicsReasonCode::LowerBitsZeroPadded],
                ForensicsVerdict::SuspectLossyTranscode => {
                    vec![ForensicsReasonCode::BrickwallCutoff]
                }
                _ => vec![],
            },
            sample_rate: 96_000,
            channels: 2,
            container_bit_depth: Some(24),
            effective_bit_depth: Some(if verdict == ForensicsVerdict::PaddedBitDepth {
                16
            } else {
                24
            }),
            zero_lsb_count: if verdict == ForensicsVerdict::PaddedBitDepth {
                8
            } else {
                0
            },
            bit_activity_permille: [450; 32],
            hdcd_packets_detected: 0,
            effective_bandwidth_hz: 24_000,
            rolloff_slope_db_per_khz: -6.0,
            mdct_hole_ratio_permille: 0,
            ultrasonic_coherence: Some(0.5),
            spectrum_curve_db: vec![-30.0; 64],
            official_dr,
            integrated_lufs: Some(-14.0),
            loudness_range_lu: Some(6.5),
            sample_peak_dbfs: -0.5,
            true_peak_dbtp: -0.2,
            clipped_samples: 0,
            intersample_overs: 0,
            expected_md5: None,
            actual_md5: None,
            md5_valid: None,
            decode_error: None,
            analyzed_at: "2026-12-13T00:00:00.000Z".to_owned(),
        }
    }

    #[test]
    fn track_forensics_upserts_batches_summarizes_and_cascades_on_track_delete_or_respell() {
        let db = LibraryDatabase::open_in_memory().expect("memory db");
        let repo = LibraryRepository::new(db.clone());

        let up = repo
            .upsert_tracks(&[
                sample_track("/music/a.flac", "file:/music/a.flac", 1000, 10),
                sample_track("/music/b.flac", "file:/music/b.flac", 2000, 20),
                sample_track(
                    r"\\?\C:\Music\c.flac",
                    r"file:\\?\C:\Music\c.flac",
                    3000,
                    30,
                ),
                sample_track(r"C:\Music\c.flac", r"file:C:\Music\c.flac", 3000, 30),
            ])
            .expect("upsert tracks");
        let id_a = up.track_ids_by_key["file:/music/a.flac"];
        let id_b = up.track_ids_by_key["file:/music/b.flac"];
        let id_c_legacy = up.track_ids_by_key[r"file:\\?\C:\Music\c.flac"];
        let id_c_ord = up.track_ids_by_key[r"file:C:\Music\c.flac"];

        let wl = repo.create_worklist("Audit List", None).expect("wl");
        repo.add_tracks_to_worklist(wl.id, &[id_a, id_b])
            .expect("add wl");

        // All 4 initially need forensics.
        assert_eq!(
            repo.list_track_ids_needing_forensics(&[id_a, id_b, id_c_legacy, id_c_ord])
                .expect("needing"),
            vec![id_a, id_b, id_c_legacy, id_c_ord]
        );

        let rep_a = sample_report(id_a, 1000, 10, ForensicsVerdict::VerifiedLossless, Some(14));
        let rep_b = sample_report(id_b, 2000, 20, ForensicsVerdict::PaddedBitDepth, Some(8));
        let rep_c_legacy = sample_report(
            id_c_legacy,
            3000,
            30,
            ForensicsVerdict::SuspectLossyTranscode,
            Some(10),
        );
        repo.upsert_track_forensics(&rep_a).expect("upsert a");
        repo.upsert_track_forensics(&rep_b).expect("upsert b");
        repo.upsert_track_forensics(&rep_c_legacy)
            .expect("upsert c_legacy");

        assert_eq!(
            repo.get_track_forensics(id_a).expect("get a"),
            Some(rep_a.clone())
        );
        assert_eq!(
            repo.get_track_forensics(999_999).expect("get missing"),
            None
        );

        // Batch across > 400 IDs (chunked query) + missing IDs.
        let mut batch_ids = vec![id_a, id_b, id_c_legacy, 999_999];
        batch_ids.extend(10_000..10_500);
        let batch = repo
            .get_track_forensics_batch(&batch_ids)
            .expect("batch > 400");
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[&id_a], rep_a);
        assert_eq!(batch[&id_b], rep_b);
        assert_eq!(batch[&id_c_legacy], rep_c_legacy);

        // Stale check: fresh ones skipped, missing id_c_ord returned.
        assert_eq!(
            repo.list_track_ids_needing_forensics(&[id_a, id_b, id_c_legacy, id_c_ord])
                .expect("needing after upsert"),
            vec![id_c_ord]
        );

        // Update file size on track_a -> track_a becomes stale and needs re-analysis.
        db.with_conn_mut(|conn| {
            conn.execute(
                r#"UPDATE "tracks" SET "size" = 1001 WHERE "id" = ?1"#,
                [id_a],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(
            repo.list_track_ids_needing_forensics(&[id_a, id_b])
                .expect("needing stale"),
            vec![id_a]
        );

        // Overview scoped to worklist vs whole library.
        let wl_ov = repo
            .worklist_forensics_overview(Some(wl.id))
            .expect("wl ov");
        assert_eq!(wl_ov.analyzed_count, 2);
        assert_eq!(wl_ov.verified_count, 1);
        assert_eq!(wl_ov.padded_bits_count, 1);
        assert_eq!(wl_ov.suspect_transcode_count, 0);
        assert!((wl_ov.average_dr.unwrap() - 11.0).abs() < 1e-6);

        let lib_ov = repo.worklist_forensics_overview(None).expect("lib ov");
        assert_eq!(lib_ov.analyzed_count, 3);
        assert_eq!(lib_ov.suspect_transcode_count, 1);

        // Respell merges id_c_legacy into id_c_ord and deletes id_c_legacy -> cascades track_forensics!
        repo.respell_stored_paths(
            r"\\[?]\*",
            |path| match path.strip_prefix(r"\\?\") {
                Some(rest) => Cow::Owned(rest.to_owned()),
                None => Cow::Borrowed(path),
            },
            |_tx, _from, _into| Ok(()),
        )
        .expect("respell");
        assert_eq!(
            repo.get_track_forensics(id_c_legacy)
                .expect("cascaded respell"),
            None
        );

        // Explicit remove_tracks also cascades track_forensics.
        repo.remove_tracks(&[id_a]).expect("remove a");
        assert_eq!(
            repo.get_track_forensics(id_a).expect("cascaded delete"),
            None
        );
        let after_ov = repo.worklist_forensics_overview(None).expect("after ov");
        assert_eq!(after_ov.analyzed_count, 1);
        assert_eq!(after_ov.padded_bits_count, 1);
    }
}
