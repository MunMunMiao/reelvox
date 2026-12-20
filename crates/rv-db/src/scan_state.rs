//! What a library scan compares against, and the path-spelling repair it runs first.
//!
//! `rv-media`'s scanner decides what changed; these reads and the repair are the SQL it used
//! to issue against `tracks`, `library_roots` and `worklist_tracks` itself
//! (`docs/project-decisions.md` #28).

use std::borrow::Cow;

use rusqlite::{Connection, OptionalExtension, params};

use crate::library_repo::LibraryRepository;
use crate::schema::DbResult;

/// A stored track's file stamp, for an incremental scan of standalone files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackStamp {
    pub path: String,
    /// `track_key` is a standalone file's (`file:*`), not a CUE track's.
    pub is_file: bool,
    pub size: i64,
    pub mtime: i64,
    pub missing: bool,
    pub has_error: bool,
}

/// A stored track's scan state when CUE sheets or virtual subtracks (`sacd:`, `dff:`) are
/// scanned too. The `cue_*`, tag and `cue_tags_json` fields are `None` for standalone `file:`
/// tracks; virtual `sacd:` and `dff:` rows populate the metadata and `cue_tags_json` fields while
/// keeping `cue_*` as `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackScanState {
    pub path: String,
    pub track_key: String,
    pub cue_path: Option<String>,
    pub cue_start_ms: Option<i64>,
    pub cue_end_ms: Option<i64>,
    pub size: i64,
    pub mtime: i64,
    pub container: String,
    pub codec: String,
    pub duration_ms: i64,
    pub bitrate: Option<i64>,
    pub sample_rate: Option<i64>,
    pub channels: Option<i64>,
    pub bit_depth: Option<i64>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub comment: Option<String>,
    pub has_cover: bool,
    pub cover_hash: Option<String>,
    pub missing: bool,
    pub has_error: bool,
    /// The CUE or virtual (`sacd:` / `dff:`) track's `tags` JSON.
    pub cue_tags_json: Option<String>,
}

impl LibraryRepository {
    /// Calls `visit` with every stored track's `path` and `missing` flag.
    pub fn for_each_track_path(&self, mut visit: impl FnMut(String, bool)) -> DbResult<()> {
        let telemetry = self.handle().telemetry();
        self.handle().with_conn(|conn| {
            let mut statement = conn.prepare_cached(r#"SELECT "path", "missing" FROM "tracks""#)?;
            let mut rows = statement.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                visit(row.get(0)?, row.get::<_, i64>(1)? != 0);
                count += 1;
            }
            telemetry.record_db_query(count);
            Ok(())
        })
    }

    /// Calls `visit` with every stored track's [`TrackStamp`].
    pub fn for_each_track_stamp(&self, mut visit: impl FnMut(TrackStamp)) -> DbResult<()> {
        let telemetry = self.handle().telemetry();
        self.handle().with_conn(|conn| {
            let mut statement = conn.prepare_cached(
                r#"SELECT "path", ("track_key" GLOB 'file:*'), "size", "mtime", "missing",
                          ("scan_error" IS NOT NULL)
                   FROM "tracks""#,
            )?;
            let mut rows = statement.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                visit(TrackStamp {
                    path: row.get(0)?,
                    is_file: row.get::<_, i64>(1)? != 0,
                    size: row.get(2)?,
                    mtime: row.get(3)?,
                    missing: row.get::<_, i64>(4)? != 0,
                    has_error: row.get::<_, i64>(5)? != 0,
                });
                count += 1;
            }
            telemetry.record_db_query(count);
            Ok(())
        })
    }

    /// Calls `visit` with every stored track's [`TrackScanState`].
    pub fn for_each_track_scan_state(&self, mut visit: impl FnMut(TrackScanState)) -> DbResult<()> {
        let telemetry = self.handle().telemetry();
        self.handle().with_conn(|conn| {
            let mut statement = conn.prepare_cached(
                r#"SELECT "path", "track_key", "cue_path",
                          CASE WHEN "cue_path" IS NOT NULL THEN "cue_start_ms" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL THEN "cue_end_ms" ELSE NULL END,
                          "size", "mtime", "container", "codec", "duration_ms", "bitrate",
                          "sample_rate", "channels", "bit_depth",
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "title" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "artist" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "album" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "album_artist" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "genre" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "year" ELSE NULL END,
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "comment" ELSE NULL END,
                          "has_cover", "cover_hash",
                          "missing", ("scan_error" IS NOT NULL),
                          CASE WHEN "cue_path" IS NOT NULL OR "track_key" GLOB 'sacd:*' OR "track_key" GLOB 'dff:*' THEN "tags" ELSE NULL END
                   FROM "tracks""#,
            )?;
            let mut rows = statement.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                visit(TrackScanState {
                    path: row.get(0)?,
                    track_key: row.get(1)?,
                    cue_path: row.get(2)?,
                    cue_start_ms: row.get(3)?,
                    cue_end_ms: row.get(4)?,
                    size: row.get(5)?,
                    mtime: row.get(6)?,
                    container: row.get(7)?,
                    codec: row.get(8)?,
                    duration_ms: row.get(9)?,
                    bitrate: row.get(10)?,
                    sample_rate: row.get(11)?,
                    channels: row.get(12)?,
                    bit_depth: row.get(13)?,
                    title: row.get(14)?,
                    artist: row.get(15)?,
                    album: row.get(16)?,
                    album_artist: row.get(17)?,
                    genre: row.get(18)?,
                    year: row.get(19)?,
                    comment: row.get(20)?,
                    has_cover: row.get::<_, i64>(21)? != 0,
                    cover_hash: row.get(22)?,
                    missing: row.get::<_, i64>(23)? != 0,
                    has_error: row.get::<_, i64>(24)? != 0,
                    cue_tags_json: row.get(25)?,
                });
                count += 1;
            }
            telemetry.record_db_query(count);
            Ok(())
        })
    }

    /// Rewrites stored root paths, track paths, CUE paths and `file:`/`cue:`/`sacd:`/`dff:`
    /// track keys that match the GLOB `pattern` to `respell(path)`, in one transaction.
    ///
    /// A track whose respelled key already belongs to another track is merged into that one:
    /// the newer of the two rows' metadata wins, worklist memberships of both are kept (earliest
    /// position and `added_at`), `on_merge(tx, from_id, into_id)` runs so the caller can repoint
    /// rows of its own tables, and the old row is deleted. A root whose respelled path exists
    /// keeps the earliest `added_at` and latest `last_scan_at`.
    pub fn respell_stored_paths(
        &self,
        pattern: &str,
        respell: impl Fn(&str) -> Cow<'_, str>,
        mut on_merge: impl FnMut(&Connection, i64, i64) -> DbResult<()>,
    ) -> DbResult<()> {
        self.handle().with_transaction(|tx| {
            respell_roots(tx, pattern, &respell)?;
            let tracks = {
                let mut statement = tx.prepare_cached(
                    r#"SELECT "id", "path", "track_key", "cue_path" FROM "tracks"
                       WHERE "path" GLOB ?1 OR "cue_path" GLOB ?1
                          OR "track_key" GLOB ?2 OR "track_key" GLOB ?3
                          OR "track_key" GLOB ?4 OR "track_key" GLOB ?5
                       ORDER BY ("track_key" GLOB ?2 OR "track_key" GLOB ?3
                              OR "track_key" GLOB ?4 OR "track_key" GLOB ?5)"#,
                )?;
                statement
                    .query_map(
                        params![
                            pattern,
                            format!("file:{pattern}"),
                            format!("cue:{pattern}"),
                            format!("sacd:{pattern}#*"),
                            format!("dff:{pattern}#*"),
                        ],
                        |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, Option<String>>(3)?,
                            ))
                        },
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (id, path, key, cue_path) in tracks {
                let ordinary_path = respell(&path);
                let ordinary_cue = cue_path.as_deref().map(&respell);
                let ordinary_key = match key.split_once(':') {
                    Some((kind @ ("file" | "cue"), spelling)) => {
                        format!("{kind}:{}", respell(spelling))
                    }
                    Some((kind @ ("sacd" | "dff"), spelling)) => {
                        if let Some((path_part, suffix)) = spelling.rsplit_once('#') {
                            format!("{kind}:{}#{suffix}", respell(path_part))
                        } else {
                            format!("{kind}:{}", respell(spelling))
                        }
                    }
                    _ => key.clone(),
                };
                if ordinary_key != key {
                    let existing: Option<i64> = tx
                        .prepare_cached(r#"SELECT "id" FROM "tracks" WHERE "track_key" = ?1"#)?
                        .query_row([&ordinary_key], |row| row.get(0))
                        .optional()?;
                    if let Some(existing) = existing {
                        merge_track(
                            tx,
                            id,
                            existing,
                            ordinary_path.as_ref(),
                            ordinary_cue.as_deref(),
                        )?;
                        on_merge(tx, id, existing)?;
                        tx.prepare_cached(r#"DELETE FROM "tracks" WHERE "id" = ?1"#)?
                            .execute([id])?;
                        continue;
                    }
                }
                if ordinary_path != path
                    || ordinary_key != key
                    || ordinary_cue.as_deref() != cue_path.as_deref()
                {
                    tx.prepare_cached(
                        r#"UPDATE "tracks" SET "path" = ?2, "track_key" = ?3, "cue_path" = ?4
                           WHERE "id" = ?1"#,
                    )?
                    .execute(params![
                        id,
                        ordinary_path.as_ref(),
                        ordinary_key,
                        ordinary_cue.as_deref()
                    ])?;
                }
            }
            Ok(())
        })
    }
}

fn respell_roots(
    tx: &Connection,
    pattern: &str,
    respell: &impl Fn(&str) -> Cow<'_, str>,
) -> DbResult<()> {
    let roots = {
        let mut statement = tx.prepare_cached(
            r#"SELECT "path", "added_at", "last_scan_at" FROM "library_roots" WHERE "path" GLOB ?1"#,
        )?;
        statement
            .query_map([pattern], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (path, added, last_scan) in roots {
        let ordinary = respell(&path);
        if ordinary == path {
            continue;
        }
        let changed = tx
            .prepare_cached(
                r#"UPDATE OR IGNORE "library_roots" SET "path" = ?2 WHERE "path" = ?1"#,
            )?
            .execute(params![path, ordinary.as_ref()])?;
        if changed == 0 {
            tx.prepare_cached(
                r#"UPDATE "library_roots"
                   SET "added_at" = MIN("added_at", ?2),
                       "last_scan_at" = COALESCE(MAX("last_scan_at", ?3), "last_scan_at", ?3)
                   WHERE "path" = ?1"#,
            )?
            .execute(params![ordinary.as_ref(), added, last_scan])?;
            tx.prepare_cached(r#"DELETE FROM "library_roots" WHERE "path" = ?1"#)?
                .execute([&path])?;
        }
    }
    Ok(())
}

/// Copies `legacy`'s row into `ordinary` when it is the better of the two (present over
/// missing, then newer), and gives `ordinary` every worklist membership `legacy` had.
fn merge_track(
    tx: &Connection,
    legacy: i64,
    ordinary: i64,
    ordinary_path: &str,
    ordinary_cue: Option<&str>,
) -> DbResult<()> {
    tx.prepare_cached(
        r#"UPDATE "tracks" AS ordinary
           SET ("path", "cue_path", "cue_track_no", "cue_start_ms", "cue_end_ms",
                "size", "mtime", "container", "codec", "duration_ms", "bitrate",
                "sample_rate", "channels", "bit_depth", "title", "artist", "album",
                "album_artist", "artist_key", "artist_spelling", "artist_spelling_fold",
                "album_fold", "group_artist_fold", "album_key", "album_id", "artist_id",
                "genre", "year", "track_no", "track_total", "disc_no", "disc_total",
                "comment", "has_cover", "cover_hash", "tags", "writable", "missing",
                "scan_error", "updated_at") =
               (?3, ?4, legacy."cue_track_no", legacy."cue_start_ms", legacy."cue_end_ms",
                legacy."size", legacy."mtime", legacy."container", legacy."codec",
                legacy."duration_ms", legacy."bitrate", legacy."sample_rate",
                legacy."channels", legacy."bit_depth", legacy."title", legacy."artist",
                legacy."album", legacy."album_artist", legacy."artist_key",
                legacy."artist_spelling", legacy."artist_spelling_fold", legacy."album_fold",
                legacy."group_artist_fold", legacy."album_key", legacy."album_id",
                legacy."artist_id", legacy."genre", legacy."year", legacy."track_no",
                legacy."track_total", legacy."disc_no", legacy."disc_total", legacy."comment",
                legacy."has_cover", legacy."cover_hash", legacy."tags", legacy."writable",
                legacy."missing", legacy."scan_error", legacy."updated_at")
           FROM "tracks" AS legacy
           WHERE ordinary."id" = ?2 AND legacy."id" = ?1
             AND ((legacy."missing" = 0 AND ordinary."missing" != 0)
               OR (legacy."missing" = ordinary."missing"
                 AND (legacy."updated_at" > ordinary."updated_at"
                   OR (legacy."updated_at" = ordinary."updated_at"
                     AND legacy."mtime" > ordinary."mtime"))))"#,
    )?
    .execute(params![legacy, ordinary, ordinary_path, ordinary_cue])?;
    // Keep references from both spellings if an earlier scan inserted a duplicate.
    tx.prepare_cached(
        r#"INSERT INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
           SELECT "worklist_id", ?2, "position", "added_at" FROM "worklist_tracks"
           WHERE "track_id" = ?1
           ON CONFLICT ("worklist_id", "track_id") DO UPDATE
           SET "position" = MIN("position", excluded."position"),
               "added_at" = MIN("added_at", excluded."added_at")"#,
    )?
    .execute(params![legacy, ordinary])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::collections::{BTreeMap, HashMap};

    use crate::{LibraryDatabase, LibraryRepository, NewTrack};

    fn virtual_track(
        path: &str,
        track_key: &str,
        container: &str,
        codec: &str,
        title: &str,
    ) -> NewTrack {
        let mut tags = BTreeMap::new();
        tags.insert("TITLE".to_owned(), vec![title.to_owned()]);
        tags.insert("ARTIST".to_owned(), vec!["DSD Artist".to_owned()]);
        tags.insert("CUSTOM".to_owned(), vec!["virtual".to_owned()]);
        NewTrack {
            path: path.to_owned(),
            track_key: track_key.to_owned(),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: 4_096_000,
            mtime: 1_700_000_000,
            container: container.to_owned(),
            codec: codec.to_owned(),
            duration_ms: 215_000,
            bitrate: Some(5_644),
            sample_rate: Some(2_822_400),
            channels: Some(2),
            bit_depth: Some(1),
            title: Some(title.to_owned()),
            artist: Some("DSD Artist".to_owned()),
            album: Some("SACD Album".to_owned()),
            album_artist: Some("SACD Album Artist".to_owned()),
            genre: Some("Classical".to_owned()),
            year: Some(2004),
            track_no: Some(1),
            track_total: Some(10),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: Some("Virtual subtrack".to_owned()),
            has_cover: true,
            cover_hash: Some("coverhash1".to_owned()),
            tags,
            writable: false,
            scan_error: None,
        }
    }

    fn ordinary_test_windows_path(path: &str) -> Cow<'_, str> {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            Cow::Owned(format!(r"\\{rest}"))
        } else if let Some(rest) = path.strip_prefix(r"\\?\") {
            Cow::Owned(rest.to_owned())
        } else {
            Cow::Borrowed(path)
        }
    }

    #[test]
    fn for_each_track_scan_state_populates_metadata_and_tags_for_sacd_and_dff_virtual_rows() {
        let db = LibraryDatabase::open_in_memory().expect("memory db");
        let repo = LibraryRepository::new(db);

        let file_row = virtual_track(
            "/music/standalone.flac",
            "file:/music/standalone.flac",
            "flac",
            "flac",
            "Standalone Song",
        );
        let mut cue_row = virtual_track(
            "/music/sheet.flac",
            "cue:/music/sheet.cue#1",
            "flac",
            "flac",
            "CUE Song",
        );
        cue_row.cue_path = Some("/music/sheet.cue".to_owned());
        cue_row.cue_track_no = Some(1);
        cue_row.cue_start_ms = Some(0);
        cue_row.cue_end_ms = Some(120_000);

        let sacd_stereo = virtual_track(
            "/music/disc.iso",
            "sacd:/music/disc.iso#stereo:1",
            "sacd-iso",
            "dst",
            "SACD Stereo 1",
        );
        let sacd_multi = virtual_track(
            "/music/disc.iso",
            "sacd:/music/disc.iso#multi:2",
            "sacd-iso",
            "dsd",
            "SACD Multi 2",
        );
        let dff_track = virtual_track(
            "/music/master.dff",
            "dff:/music/master.dff#track:3",
            "dsdiff",
            "dsd",
            "DFF Chapter 3",
        );

        repo.upsert_tracks(&[file_row, cue_row, sacd_stereo, sacd_multi, dff_track])
            .expect("upsert");

        let mut states = HashMap::new();
        repo.for_each_track_scan_state(|state| {
            states.insert(state.track_key.clone(), state);
        })
        .expect("scan state");

        let file_state = &states["file:/music/standalone.flac"];
        assert_eq!(file_state.cue_path, None);
        assert_eq!(file_state.cue_start_ms, None);
        assert_eq!(file_state.cue_end_ms, None);
        assert_eq!(file_state.title, None);
        assert_eq!(file_state.artist, None);
        assert_eq!(file_state.album, None);
        assert_eq!(file_state.album_artist, None);
        assert_eq!(file_state.genre, None);
        assert_eq!(file_state.year, None);
        assert_eq!(file_state.comment, None);
        assert_eq!(file_state.cue_tags_json, None);
        assert_eq!(file_state.duration_ms, 215_000);

        let cue_state = &states["cue:/music/sheet.cue#1"];
        assert_eq!(cue_state.cue_path.as_deref(), Some("/music/sheet.cue"));
        assert_eq!(cue_state.cue_start_ms, Some(0));
        assert_eq!(cue_state.cue_end_ms, Some(120_000));
        assert_eq!(cue_state.title.as_deref(), Some("CUE Song"));
        assert!(cue_state.cue_tags_json.is_some());

        for (key, expected_title, expected_container, expected_codec) in [
            (
                "sacd:/music/disc.iso#stereo:1",
                "SACD Stereo 1",
                "sacd-iso",
                "dst",
            ),
            (
                "sacd:/music/disc.iso#multi:2",
                "SACD Multi 2",
                "sacd-iso",
                "dsd",
            ),
            (
                "dff:/music/master.dff#track:3",
                "DFF Chapter 3",
                "dsdiff",
                "dsd",
            ),
        ] {
            let state = &states[key];
            assert_eq!(state.cue_path, None);
            assert_eq!(state.cue_start_ms, None);
            assert_eq!(state.cue_end_ms, None);
            assert_eq!(state.container, expected_container);
            assert_eq!(state.codec, expected_codec);
            assert_eq!(state.duration_ms, 215_000);
            assert_eq!(state.sample_rate, Some(2_822_400));
            assert_eq!(state.bit_depth, Some(1));
            assert_eq!(state.title.as_deref(), Some(expected_title));
            assert_eq!(state.artist.as_deref(), Some("DSD Artist"));
            assert_eq!(state.album.as_deref(), Some("SACD Album"));
            assert_eq!(state.album_artist.as_deref(), Some("SACD Album Artist"));
            assert_eq!(state.genre.as_deref(), Some("Classical"));
            assert_eq!(state.year, Some(2004));
            assert_eq!(state.comment.as_deref(), Some("Virtual subtrack"));
            let tags_json = state.cue_tags_json.as_deref().expect("tags json");
            let parsed: BTreeMap<String, Vec<String>> =
                serde_json::from_str(tags_json).expect("valid tags json");
            assert_eq!(
                parsed.get("CUSTOM").map(Vec::as_slice),
                Some(["virtual".to_owned()].as_slice())
            );
        }
    }

    #[test]
    fn respell_stored_paths_rewrites_and_merges_sacd_and_dff_track_keys() {
        let db = LibraryDatabase::open_in_memory().expect("memory db");
        let repo = LibraryRepository::new(db.clone());

        // 1. Standalone rewrites (including `#` inside the filesystem path itself).
        let sacd_rewrite = virtual_track(
            r"\\?\C:\Music\Disc#1.iso",
            r"sacd:\\?\C:\Music\Disc#1.iso#stereo:1",
            "sacd-iso",
            "dst",
            "SACD Rewrite",
        );
        let dff_rewrite = virtual_track(
            r"\\?\UNC\server\share\Master#A.dff",
            r"dff:\\?\UNC\server\share\Master#A.dff#track:4",
            "dsdiff",
            "dsd",
            "DFF Rewrite",
        );

        // 2. Collision/merge pairs: legacy spelling collides with an already-ordinary track_key.
        let mut sacd_legacy_dup = virtual_track(
            r"\\?\UNC\server\share\Dup.iso",
            r"sacd:\\?\UNC\server\share\Dup.iso#multi:2",
            "sacd-iso",
            "dsd",
            "SACD Legacy Newer",
        );
        sacd_legacy_dup.mtime = 2_000_000_000;
        let mut sacd_ordinary_dup = virtual_track(
            r"\\server\share\Dup.iso",
            r"sacd:\\server\share\Dup.iso#multi:2",
            "sacd-iso",
            "dsd",
            "SACD Ordinary Older",
        );
        sacd_ordinary_dup.mtime = 1_000_000_000;

        // Also test ordering when ordinary track_key already has clean key but legacy `path`.
        let mut dff_legacy_dup = virtual_track(
            r"\\?\C:\Music\Dup.dff",
            r"dff:\\?\C:\Music\Dup.dff#track:1",
            "dsdiff",
            "dsd",
            "DFF Legacy Older",
        );
        dff_legacy_dup.mtime = 1_000_000_000;
        let mut dff_ordinary_dup = virtual_track(
            r"\\?\C:\Music\Dup.dff",
            r"dff:C:\Music\Dup.dff#track:1",
            "dsdiff",
            "dsd",
            "DFF Ordinary Newer",
        );
        dff_ordinary_dup.mtime = 2_000_000_000;

        let report = repo
            .upsert_tracks(&[
                sacd_rewrite.clone(),
                dff_rewrite.clone(),
                sacd_legacy_dup.clone(),
                sacd_ordinary_dup.clone(),
                dff_legacy_dup.clone(),
                dff_ordinary_dup.clone(),
            ])
            .expect("upsert");

        let sacd_rewrite_id = report.track_ids_by_key[&sacd_rewrite.track_key];
        let dff_rewrite_id = report.track_ids_by_key[&dff_rewrite.track_key];
        let sacd_legacy_id = report.track_ids_by_key[&sacd_legacy_dup.track_key];
        let sacd_ordinary_id = report.track_ids_by_key[&sacd_ordinary_dup.track_key];
        let dff_legacy_id = report.track_ids_by_key[&dff_legacy_dup.track_key];
        let dff_ordinary_id = report.track_ids_by_key[&dff_ordinary_dup.track_key];

        // Make legacy SACD newer in `updated_at` so merge prefers its metadata, while
        // ordinary DFF stays newer so merge keeps ordinary DFF's metadata.
        db.with_conn_mut(|conn| {
            conn.execute(
                r#"UPDATE "tracks" SET "updated_at" = '2026-12-12T02:00:00Z' WHERE "id" = ?1"#,
                [sacd_legacy_id],
            )?;
            conn.execute(
                r#"UPDATE "tracks" SET "updated_at" = '2026-12-12T01:00:00Z' WHERE "id" = ?1"#,
                [sacd_ordinary_id],
            )?;
            conn.execute(
                r#"UPDATE "tracks" SET "updated_at" = '2026-12-12T01:00:00Z' WHERE "id" = ?1"#,
                [dff_legacy_id],
            )?;
            conn.execute(
                r#"UPDATE "tracks" SET "updated_at" = '2026-12-12T02:00:00Z' WHERE "id" = ?1"#,
                [dff_ordinary_id],
            )?;
            Ok(())
        })
        .expect("timestamps");

        let custom_wl = repo.create_worklist("SACD/DFF Keep", None).expect("wl");
        repo.add_tracks_to_worklist(custom_wl.id, &[sacd_legacy_id, dff_legacy_id])
            .expect("add worklist");

        let mut merged_pairs = Vec::new();
        repo.respell_stored_paths(
            r"\\[?]\*",
            |path| {
                assert!(
                    !path.contains("#stereo:")
                        && !path.contains("#multi:")
                        && !path.contains("#track:"),
                    "respell must receive only the filesystem path portion, got: {path}"
                );
                ordinary_test_windows_path(path)
            },
            |_tx, from_id, into_id| {
                merged_pairs.push((from_id, into_id));
                Ok(())
            },
        )
        .expect("respell windows");

        // Idempotent second call performs no further merges.
        repo.respell_stored_paths(
            r"\\[?]\*",
            ordinary_test_windows_path,
            |_tx, from_id, into_id| {
                merged_pairs.push((from_id, into_id));
                Ok(())
            },
        )
        .expect("respell idempotent");

        assert_eq!(
            merged_pairs,
            vec![
                (sacd_legacy_id, sacd_ordinary_id),
                (dff_legacy_id, dff_ordinary_id),
            ]
        );

        let rows = repo
            .get_tracks(&[
                sacd_rewrite_id,
                dff_rewrite_id,
                sacd_ordinary_id,
                sacd_legacy_id,
                dff_ordinary_id,
                dff_legacy_id,
            ])
            .expect("get_tracks");
        assert_eq!(rows.len(), 4);

        let sacd_rewritten = rows
            .iter()
            .find(|t| t.row.id == sacd_rewrite_id)
            .expect("sacd rewrite");
        assert_eq!(sacd_rewritten.row.path, r"C:\Music\Disc#1.iso");
        assert_eq!(
            sacd_rewritten.track_key,
            r"sacd:C:\Music\Disc#1.iso#stereo:1"
        );

        let dff_rewritten = rows
            .iter()
            .find(|t| t.row.id == dff_rewrite_id)
            .expect("dff rewrite");
        assert_eq!(dff_rewritten.row.path, r"\\server\share\Master#A.dff");
        assert_eq!(
            dff_rewritten.track_key,
            r"dff:\\server\share\Master#A.dff#track:4"
        );

        let sacd_merged = rows
            .iter()
            .find(|t| t.row.id == sacd_ordinary_id)
            .expect("sacd merged");
        assert_eq!(sacd_merged.row.path, r"\\server\share\Dup.iso");
        assert_eq!(
            sacd_merged.track_key,
            r"sacd:\\server\share\Dup.iso#multi:2"
        );
        assert_eq!(sacd_merged.row.title.as_deref(), Some("SACD Legacy Newer"));
        assert_eq!(
            repo.list_track_worklist_ids(sacd_ordinary_id).expect("wl"),
            vec![custom_wl.id]
        );

        let dff_merged = rows
            .iter()
            .find(|t| t.row.id == dff_ordinary_id)
            .expect("dff merged");
        assert_eq!(dff_merged.row.path, r"C:\Music\Dup.dff");
        assert_eq!(dff_merged.track_key, r"dff:C:\Music\Dup.dff#track:1");
        assert_eq!(dff_merged.row.title.as_deref(), Some("DFF Ordinary Newer"));
        assert_eq!(
            repo.list_track_worklist_ids(dff_ordinary_id).expect("wl"),
            vec![custom_wl.id]
        );

        // 3. Unix slash exact-path GLOB pattern (without trailing `*`) also matches `sacd:`/`dff:`
        // keys where `path` was already updated and only `track_key` still holds the old path.
        let unix_sacd = virtual_track(
            "/new/sacd/album.iso",
            "sacd:/old/sacd/album.iso#stereo:3",
            "sacd-iso",
            "dst",
            "Unix SACD",
        );
        let unix_dff = virtual_track(
            "/new/dff/album.dff",
            "dff:/old/dff/album.dff#track:5",
            "dsdiff",
            "dsd",
            "Unix DFF",
        );
        let unix_report = repo
            .upsert_tracks(&[unix_sacd.clone(), unix_dff.clone()])
            .expect("upsert unix");
        let unix_sacd_id = unix_report.track_ids_by_key[&unix_sacd.track_key];
        let unix_dff_id = unix_report.track_ids_by_key[&unix_dff.track_key];

        repo.respell_stored_paths(
            "/old/*",
            |path| match path.strip_prefix("/old/") {
                Some(rest) => Cow::Owned(format!("/new/{rest}")),
                None => Cow::Borrowed(path),
            },
            |_tx, _, _| Ok(()),
        )
        .expect("respell unix");

        let unix_rows = repo
            .get_tracks(&[unix_sacd_id, unix_dff_id])
            .expect("unix rows");
        assert_eq!(unix_rows[0].track_key, "sacd:/new/sacd/album.iso#stereo:3");
        assert_eq!(unix_rows[1].track_key, "dff:/new/dff/album.dff#track:5");

        // 4. Directory AND filename containing `#` must preserve the full path before `#stereo:`/`#track:`.
        let hash_dir_sacd = virtual_track(
            "/old/Live #1/Sub #A/Disc#2.iso",
            "sacd:/old/Live #1/Sub #A/Disc#2.iso#stereo:1",
            "sacd-iso",
            "dsd",
            "Hash Dir SACD",
        );
        let hash_dir_dff = virtual_track(
            "/old/Live #1/Sub #A/File#9.dff",
            "dff:/old/Live #1/Sub #A/File#9.dff#track:2",
            "dsdiff",
            "dst",
            "Hash Dir DFF",
        );
        let hash_report = repo
            .upsert_tracks(&[hash_dir_sacd.clone(), hash_dir_dff.clone()])
            .expect("upsert hash dir");
        let h_sacd_id = hash_report.track_ids_by_key[&hash_dir_sacd.track_key];
        let h_dff_id = hash_report.track_ids_by_key[&hash_dir_dff.track_key];

        repo.respell_stored_paths(
            "/old/*",
            |path| match path.strip_prefix("/old/") {
                Some(rest) => Cow::Owned(format!("/new/{rest}")),
                None => Cow::Borrowed(path),
            },
            |_tx, _, _| Ok(()),
        )
        .expect("respell hash dir");

        let hash_rows = repo.get_tracks(&[h_sacd_id, h_dff_id]).expect("hash rows");
        assert_eq!(hash_rows[0].row.path, "/new/Live #1/Sub #A/Disc#2.iso");
        assert_eq!(
            hash_rows[0].track_key,
            "sacd:/new/Live #1/Sub #A/Disc#2.iso#stereo:1"
        );
        assert_eq!(hash_rows[1].row.path, "/new/Live #1/Sub #A/File#9.dff");
        assert_eq!(
            hash_rows[1].track_key,
            "dff:/new/Live #1/Sub #A/File#9.dff#track:2"
        );
    }
}
