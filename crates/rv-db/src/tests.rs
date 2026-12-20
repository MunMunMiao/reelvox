use crate::{
    ALL_SEARCH_COLUMNS, CORE_TABLES_DDL, CURRENT_SCHEMA_VERSION, CatalogFields, DatabaseError,
    DatabaseErrorCode, FTS_SCHEMA, LIBRARY_INDEXES_DDL, LibraryDatabase, LibraryRepository,
    MAX_QUERY_LIMIT, NewTrack, SettingsService, TrackQueryOptions, album_key, artist_key,
    below_root_patterns, blake3, compute_catalog_fields, cover_hash, escape_like, group_id,
    is_below, run_schema_migrations, split_album_key, sqlite_version, to_hex, trim_separators,
    validate_database_path,
};
use rusqlite::Connection;
use rv_core::{
    AppSettings, AttentionReason, ColorThemeId, ColumnId, LibraryFilters, LibraryQuery, ListField,
    Locale, LogLevel, MissingField, PlaybackSettings, RpcErrorCode, SearchColumn, SettingsKey,
    SettingsPatch, SortDir, SortField, SortSpec, ThemePreference, UiFontSize, WorkspaceState,
};
use std::collections::BTreeMap;
use std::path::Path;

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|index| (index % 251) as u8).collect()
}

fn memory() -> LibraryDatabase {
    LibraryDatabase::open_in_memory().expect("memory database")
}

fn repo() -> (LibraryDatabase, LibraryRepository) {
    let db = memory();
    let repository = LibraryRepository::new(db.clone());
    (db, repository)
}

fn track(path: &str, key: &str) -> NewTrack {
    let mut tags = BTreeMap::new();
    tags.insert("TITLE".to_owned(), vec!["Track Title".to_owned()]);
    tags.insert("ARTIST".to_owned(), vec!["Some Artist".to_owned()]);
    tags.insert("CUSTOM_TAG".to_owned(), vec!["ok".to_owned()]);
    NewTrack {
        path: path.to_owned(),
        track_key: key.to_owned(),
        cue_path: None,
        cue_track_no: None,
        cue_start_ms: None,
        cue_end_ms: None,
        size: 1024,
        mtime: 1_700_000_000,
        container: "flac".to_owned(),
        codec: "flac".to_owned(),
        duration_ms: 180_000,
        bitrate: Some(900),
        sample_rate: Some(44100),
        channels: Some(2),
        bit_depth: Some(16),
        title: Some("Track Title".to_owned()),
        artist: Some("Some Artist".to_owned()),
        album: Some("Some Album".to_owned()),
        album_artist: None,
        genre: Some("Rock".to_owned()),
        year: Some(2020),
        track_no: Some(1),
        track_total: Some(10),
        disc_no: Some(1),
        disc_total: Some(1),
        comment: None,
        has_cover: true,
        cover_hash: Some("abc123".to_owned()),
        tags,
        writable: true,
        scan_error: None,
    }
}

fn names(db: &LibraryDatabase, sql: &str) -> Vec<String> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map((), |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })
    .expect("name query")
}

#[test]
fn blake3_vectors_catalog_keys_and_path_rules() {
    assert_eq!(
        to_hex(&blake3(&[])),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert_eq!(
        to_hex(&blake3(b"abc")),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
    assert_eq!(
        to_hex(&blake3(&pattern(1025))),
        "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"
    );
    assert_eq!(
        to_hex(&blake3(&pattern(4096))),
        "015094013f57a5277b59d8475c0501042c0b642e531b0a1c8f58d2163229e969"
    );
    assert_eq!(
        to_hex(&blake3(&pattern(1024))),
        to_hex(&blake3(&pattern(1024)))
    );
    assert_eq!(cover_hash(b"abc"), to_hex(&blake3(b"abc")));
    assert_eq!(
        group_id("album:v1", "artist\u{1f}album"),
        "feacc16f69eef17373be743d3ae3ee47"
    );
    assert_eq!(
        group_id("artist:v1", "some artist"),
        "a2e577523868dd33d11ac2996b710285"
    );

    assert_eq!(artist_key("  Straße   Band  "), "strasse band");
    assert_eq!(artist_key("ＳＴＲＡＳＳＥ band"), "strasse band");
    assert_eq!(artist_key("ẞ"), "ss");
    assert_eq!(artist_key("\u{1e9e} Band"), "ss band");

    assert_eq!(
        compute_catalog_fields(Some("  "), Some(""), None),
        CatalogFields {
            artist_key: String::new(),
            artist_spelling: String::new(),
            artist_spelling_fold: String::new(),
            album_fold: String::new(),
            group_artist_fold: "  ".to_owned(),
            album_key: String::new(),
            album_id: String::new(),
            artist_id: String::new(),
        }
    );
    assert_eq!(
        compute_catalog_fields(None, Some(""), None).group_artist_fold,
        ""
    );

    let escaped = album_key("a\u{1f}artist", "b\u{1e}album");
    assert_eq!(
        split_album_key(&escaped),
        Some(("a\u{1f}artist".to_owned(), "b\u{1e}album".to_owned()))
    );
    for bad in [
        "",
        "a",
        "a\u{1e}",
        "a\u{1f}b\u{1f}c",
        "a\u{1e}x\u{1f}b",
        "a\u{1f}b\u{1e}",
    ] {
        assert_eq!(split_album_key(bad), None, "{bad}");
    }

    assert_eq!(trim_separators("/music/a//", false), "/music/a");
    assert_eq!(trim_separators("C:\\Music\\/\\", true), "C:\\Music");
    assert!(is_below("/music/a/x.flac", "/music/a//", false));
    assert!(!is_below("/music/ab/x.flac", "/music/a", false));
    assert!(is_below("C:\\Music\\x.flac", "C:\\Music\\", true));
    assert!(!is_below("C:\\Music\\x.flac", "C:\\Music\\", false));
    assert_eq!(escape_like("100%_hits\\a"), "100\\%\\_hits\\\\a");
    assert_eq!(
        below_root_patterns("/music/100%_hits", false),
        vec!["/music/100\\%\\_hits/%"]
    );
    assert_eq!(
        below_root_patterns("C:\\Music", true),
        vec!["C:\\\\Music/%".to_owned(), "C:\\\\Music\\\\%".to_owned()]
    );
}

#[test]
fn database_error_maps_sqlite_and_rpc_codes() {
    let db = memory();
    let constraint = db
        .with_conn_mut(|conn| {
            conn.execute(
                r#"INSERT INTO "settings" ("key", "value") VALUES ('dup', '1')"#,
                (),
            )?;
            conn.execute(
                r#"INSERT INTO "settings" ("key", "value") VALUES ('dup', '2')"#,
                (),
            )?;
            Ok(())
        })
        .expect_err("unique key");
    assert_eq!(constraint.code, DatabaseErrorCode::Constraint);
    assert_eq!(constraint.to_rpc_code(), RpcErrorCode::Conflict);
    assert_eq!(constraint.to_rpc_payload().code, RpcErrorCode::Conflict);

    let io = db
        .with_conn(|conn| {
            conn.execute("NOT SQL", ())?;
            Ok(())
        })
        .expect_err("syntax");
    assert_eq!(io.code, DatabaseErrorCode::Io);
    assert_eq!(io.to_rpc_code(), RpcErrorCode::DatabaseError);

    let missing = DatabaseError::not_found("gone");
    assert_eq!(missing.to_rpc_code(), RpcErrorCode::NotFound);
    let invalid = DatabaseError::invalid_input("bad");
    assert_eq!(invalid.to_rpc_code(), RpcErrorCode::InvalidArgument);
}

#[test]
fn path_validation_wal_and_memory_pragmas() {
    let dir = tempfile::tempdir().unwrap();
    let code = |path: &Path| validate_database_path(path).expect_err("rejected").code;
    assert_eq!(code(Path::new("")), DatabaseErrorCode::InvalidInput);
    assert_eq!(code(Path::new("   ")), DatabaseErrorCode::InvalidInput);
    assert_eq!(code(Path::new(":memory:")), DatabaseErrorCode::InvalidInput);
    assert_eq!(
        code(Path::new("file:test.db")),
        DatabaseErrorCode::InvalidInput
    );
    assert_eq!(code(dir.path()), DatabaseErrorCode::InvalidInput);
    assert_eq!(
        code(&dir.path().join("missing-sub").join("lib.db")),
        DatabaseErrorCode::Io
    );
    let not_dir = dir.path().join("file-parent");
    std::fs::write(&not_dir, b"x").unwrap();
    assert_eq!(code(&not_dir.join("lib.db")), DatabaseErrorCode::Io);
    assert_eq!(
        LibraryDatabase::open(not_dir.join("lib.db"))
            .expect_err("parent file")
            .code,
        DatabaseErrorCode::Io
    );
    assert_eq!(
        LibraryDatabase::open(dir.path().join("missing-sub").join("lib.db"))
            .expect_err("missing parent")
            .code,
        DatabaseErrorCode::Io
    );

    let nested = dir.path().join("nested").join("deeper").join("lib.db");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    let disk = LibraryDatabase::open(&nested).expect("open existing parent");
    assert!(nested.is_file());
    assert!(!sqlite_version().is_empty());
    assert_eq!(disk.sqlite_version(), rusqlite::version());
    let journal: String = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA journal_mode", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(journal.to_lowercase(), "wal");
    let foreign_keys: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA foreign_keys", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(foreign_keys, 1);
    let synchronous: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA synchronous", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(synchronous, 1);
    let busy: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA busy_timeout", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(busy, 5000);
    let temp_store: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA temp_store", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(temp_store, 2);
    let cache_size: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA cache_size", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(cache_size, -8_192);
    let mmap_size: i64 = disk
        .with_conn(|conn| Ok(conn.query_row("PRAGMA mmap_size", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(mmap_size, 0);
    assert!(disk.default_worklist_id() > 0);

    let mem = memory();
    let mem_journal: String = mem
        .with_conn(|conn| Ok(conn.query_row("PRAGMA journal_mode", (), |row| row.get(0))?))
        .unwrap();
    assert_ne!(mem_journal.to_lowercase(), "wal");
    let mem_fk: i64 = mem
        .with_conn(|conn| Ok(conn.query_row("PRAGMA foreign_keys", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(mem_fk, 1);
    let mem_temp_store: i64 = mem
        .with_conn(|conn| Ok(conn.query_row("PRAGMA temp_store", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(mem_temp_store, 2);
}

fn fresh_schema_inventory(db: &LibraryDatabase) {
    assert_eq!(CORE_TABLES_DDL.len(), 18);
    assert_eq!(FTS_SCHEMA.len(), 4);
    assert_eq!(LIBRARY_INDEXES_DDL.len(), 36);
    let tables = names(
        db,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    );
    let tables: Vec<String> = tables
        .into_iter()
        .filter(|name| name == "tracks_fts" || !name.starts_with("tracks_fts"))
        .collect();
    assert_eq!(
        tables,
        vec![
            "column_presets",
            "conversations",
            "edit_batches",
            "edit_items",
            "encrypted_secrets",
            "library_roots",
            "mcp_servers",
            "messages",
            "provider_models",
            "providers",
            "settings",
            "skill_resources",
            "skills",
            "track_forensics",
            "tracks",
            "tracks_fts",
            "worklist_column_overrides",
            "worklist_tracks",
            "worklists",
        ]
    );
    let columns: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tracks')",
                (),
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(columns, 43);
    let triggers = names(
        db,
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'tracks_fts_%' ORDER BY name",
    );
    assert_eq!(
        triggers,
        vec!["tracks_fts_ad", "tracks_fts_ai", "tracks_fts_au"]
    );
    let mut indexes = names(
        db,
        "SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_autoindex%' ORDER BY name",
    );
    indexes.sort();
    let mut expected = vec![
        "conversations_worklist_id_idx",
        "edit_items_batch_id_idx",
        "edit_items_track_id_idx",
        "idx_track_forensics_verdict",
        "messages_conversation_id_idx",
        "tracks_added_at_idx",
        "tracks_added_desc_id",
        "tracks_album_artist_desc_id",
        "tracks_album_artist_id",
        "tracks_album_desc_id",
        "tracks_album_group_cover",
        "tracks_album_id",
        "tracks_artist_desc_id",
        "tracks_artist_group_cover",
        "tracks_artist_idx",
        "tracks_container_desc_id",
        "tracks_container_id",
        "tracks_container_path_id",
        "tracks_contract_order",
        "tracks_disc_no_desc_id",
        "tracks_disc_no_id",
        "tracks_duration_desc_id",
        "tracks_duration_id",
        "tracks_genre_idx",
        "tracks_id_facet_cover",
        "tracks_missing_idx",
        "tracks_path_desc_id",
        "tracks_path_id",
        "tracks_title_desc_id",
        "tracks_title_id",
        "tracks_track_no_desc_id",
        "tracks_track_no_id",
        "tracks_year_desc_id",
        "tracks_year_id",
        "worklist_tracks_track_worklist",
        "worklist_tracks_worklist_position",
    ];
    expected.sort();
    assert_eq!(indexes, expected);
}

#[test]
fn legacy_migrations_rebuild_fts_and_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy.db");
    {
        let raw = Connection::open(&legacy_path).unwrap();
        raw.execute_batch(
            r#"
            CREATE TABLE tracks (
              id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
              path TEXT NOT NULL UNIQUE,
              size INTEGER NOT NULL,
              mtime INTEGER NOT NULL,
              container TEXT NOT NULL,
              codec TEXT NOT NULL,
              duration_ms INTEGER NOT NULL,
              bitrate INTEGER,
              sample_rate INTEGER,
              channels INTEGER,
              bit_depth INTEGER,
              title TEXT,
              artist TEXT,
              album TEXT,
              album_artist TEXT,
              genre TEXT,
              year INTEGER,
              track_no INTEGER,
              track_total INTEGER,
              disc_no INTEGER,
              disc_total INTEGER,
              comment TEXT,
              has_cover INTEGER NOT NULL DEFAULT 0,
              tags TEXT NOT NULL DEFAULT '{}',
              writable INTEGER NOT NULL DEFAULT 1,
              missing INTEGER NOT NULL DEFAULT 0,
              scan_error TEXT,
              added_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            INSERT INTO tracks (path, size, mtime, container, codec, duration_ms, title, added_at, updated_at)
              VALUES ('/legacy/song.mp3', 100, 1, 'mp3', 'mp3', 1000, 'Legacy Song', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
            CREATE TABLE edit_batches (id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, summary TEXT NOT NULL, created_at TEXT NOT NULL, undone_at TEXT);
            CREATE TABLE edit_items (id INTEGER PRIMARY KEY AUTOINCREMENT, batch_id INTEGER NOT NULL, track_id INTEGER NOT NULL, before TEXT NOT NULL, after TEXT NOT NULL, before_cover_file TEXT);
            INSERT INTO edit_batches (id, source, summary, created_at) VALUES (1, 'ui', 'single', '2026-01-01T00:00:00Z');
            INSERT INTO edit_batches (id, source, summary, created_at) VALUES (2, 'ui', 'multi', '2026-01-01T00:00:00Z');
            INSERT INTO edit_batches (id, source, summary, created_at) VALUES (3, 'agent', 'keep', '2026-01-01T00:00:00Z');
            INSERT INTO edit_items (batch_id, track_id, before, after) VALUES (1, 1, '{}', '{}');
            INSERT INTO edit_items (batch_id, track_id, before, after) VALUES (2, 1, '{}', '{}');
            INSERT INTO edit_items (batch_id, track_id, before, after) VALUES (2, 2, '{}', '{}');
            CREATE TABLE conversations (id INTEGER PRIMARY KEY AUTOINCREMENT, provider_id INTEGER NOT NULL, model TEXT NOT NULL, title TEXT, created_at TEXT NOT NULL);
            INSERT INTO conversations (provider_id, model, title, created_at) VALUES (1, 'gpt', 'Legacy Chat', '2026-01-01T00:00:00Z');
            CREATE TABLE messages (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              conversation_id INTEGER NOT NULL,
              role TEXT NOT NULL,
              message TEXT NOT NULL,
              created_at TEXT NOT NULL
            );
            INSERT INTO messages (conversation_id, role, message, created_at) VALUES (1, 'user', 'kept', '2026-01-01T00:00:00Z');
            INSERT INTO messages (conversation_id, role, message, created_at) VALUES (99, 'user', 'orphan', '2026-01-01T00:00:00Z');
            "#,
        )
        .unwrap();
    }

    let db = LibraryDatabase::open(&legacy_path).expect("migrate legacy");
    fresh_schema_inventory(&db);
    let repository = LibraryRepository::new(db.clone());
    let worklists = repository.list_worklists().unwrap();
    assert_eq!(worklists.len(), 1);
    assert!(worklists[0].is_default);
    assert_eq!(worklists[0].track_count, 1);
    assert_eq!(worklists[0].name, "Default List");
    let migrated = repository.get_tracks(&[1]).unwrap();
    assert_eq!(migrated[0].track_key, "file:/legacy/song.mp3");
    let sources: Vec<(i64, String)> = db
        .with_conn(|conn| {
            let mut stmt =
                conn.prepare(r#"SELECT "id", "source" FROM "edit_batches" ORDER BY "id""#)?;
            let rows = stmt.query_map((), |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
        .unwrap();
    assert_eq!(
        sources,
        vec![
            (1, "ui_single".to_owned()),
            (2, "ui_batch".to_owned()),
            (3, "agent".to_owned()),
        ]
    );
    let messages: i64 = db
        .with_conn(|conn| {
            Ok(conn.query_row(r#"SELECT COUNT(*) FROM "messages""#, (), |row| row.get(0))?)
        })
        .unwrap();
    assert_eq!(messages, 1);
    let message_fk: String = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                r#"SELECT "on_delete" FROM pragma_foreign_key_list('messages') WHERE "table" = 'conversations'"#,
                (),
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(message_fk.to_uppercase(), "CASCADE");
    let conversation_fk: String = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                r#"SELECT "on_delete" FROM pragma_foreign_key_list('conversations') WHERE "table" = 'worklists'"#,
                (),
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(conversation_fk.to_uppercase(), "SET NULL");
    let found = repository
        .query_tracks(&LibraryQuery {
            text: Some("Legacy".to_owned()),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(found.total, 1);
    drop(db);
    let reopened = LibraryDatabase::open(&legacy_path).expect("idempotent reopen");
    let again = LibraryRepository::new(reopened.clone());
    assert_eq!(again.list_worklists().unwrap().len(), 1);
    assert_eq!(
        again.get_tracks(&[1]).unwrap()[0].track_key,
        "file:/legacy/song.mp3"
    );
    fresh_schema_inventory(&reopened);

    let broken = dir.path().join("broken.db");
    {
        let raw = Connection::open(&broken).unwrap();
        raw.execute_batch("CREATE TABLE tracks (title TEXT)")
            .unwrap();
    }
    let mut broken_conn = Connection::open(&broken).unwrap();
    let err = run_schema_migrations(&mut broken_conn).expect_err("broken legacy");
    assert_eq!(err.code, DatabaseErrorCode::InvalidInput);

    let missing_path = dir.path().join("missing-path.db");
    {
        let raw = Connection::open(&missing_path).unwrap();
        raw.execute_batch("CREATE TABLE tracks (id INTEGER PRIMARY KEY, title TEXT)")
            .unwrap();
    }
    let err = LibraryDatabase::open(&missing_path).expect_err("missing path");
    assert_eq!(err.code, DatabaseErrorCode::InvalidInput);

    let mid_path = dir.path().join("mid-legacy.db");
    {
        let raw = Connection::open(&mid_path).unwrap();
        raw.execute_batch(
            r#"
            CREATE TABLE tracks (
              id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
              path TEXT NOT NULL UNIQUE,
              size INTEGER NOT NULL,
              mtime INTEGER NOT NULL,
              container TEXT NOT NULL,
              codec TEXT NOT NULL,
              duration_ms INTEGER NOT NULL,
              title TEXT,
              artist TEXT,
              album TEXT,
              album_artist TEXT,
              genre TEXT,
              added_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            INSERT INTO tracks (path, size, mtime, container, codec, duration_ms, title, added_at, updated_at)
              VALUES ('/mid/song.flac', 10, 1, 'flac', 'flac', 1000, 'Mid', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
            CREATE VIRTUAL TABLE tracks_fts USING fts5(title, artist, album, album_artist, genre, path, content='tracks', content_rowid='id', tokenize='trigram');
            CREATE TABLE conversations (
              id INTEGER PRIMARY KEY AUTOINCREMENT,
              provider_id INTEGER NOT NULL,
              model TEXT NOT NULL,
              title TEXT,
              worklist_id INTEGER,
              created_at TEXT NOT NULL
            );
            INSERT INTO conversations (provider_id, model, title, worklist_id, created_at)
              VALUES (1, 'claude', 'Mid Chat', 4, '2026-01-01T00:00:00Z');
            "#,
        )
        .unwrap();
    }
    let mid = LibraryDatabase::open(&mid_path).expect("mid legacy");
    let kept_worklist: Option<i64> = mid
        .with_conn(|conn| {
            Ok(conn.query_row(
                r#"SELECT "worklist_id" FROM "conversations" WHERE "title" = 'Mid Chat'"#,
                (),
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(kept_worklist, Some(4));

    let partial_path = dir.path().join("partial-col.db");
    {
        let raw = Connection::open(&partial_path).unwrap();
        raw.execute_batch(
            r#"
            CREATE TABLE tracks (
              id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
              path TEXT NOT NULL UNIQUE,
              track_key TEXT NOT NULL UNIQUE,
              cue_path TEXT,
              cue_track_no INTEGER,
              cue_start_ms INTEGER,
              cue_end_ms INTEGER,
              size INTEGER NOT NULL,
              mtime INTEGER NOT NULL,
              container TEXT NOT NULL,
              codec TEXT NOT NULL,
              duration_ms INTEGER NOT NULL,
              bitrate INTEGER,
              sample_rate INTEGER,
              channels INTEGER,
              bit_depth INTEGER,
              title TEXT,
              artist TEXT,
              album TEXT,
              album_artist TEXT,
              genre TEXT,
              year INTEGER,
              track_no INTEGER,
              track_total INTEGER,
              disc_no INTEGER,
              disc_total INTEGER,
              comment TEXT,
              has_cover INTEGER NOT NULL DEFAULT 0,
              tags TEXT NOT NULL DEFAULT '{}',
              writable INTEGER NOT NULL DEFAULT 1,
              missing INTEGER NOT NULL DEFAULT 0,
              scan_error TEXT,
              added_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            CREATE TABLE worklists (
              id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
              name TEXT NOT NULL,
              position INTEGER NOT NULL DEFAULT 0,
              is_default INTEGER NOT NULL DEFAULT 0,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            INSERT INTO worklists (name, position, is_default, created_at, updated_at)
              VALUES ('Existing Custom', 0, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
            "#,
        )
        .unwrap();
    }
    let partial = LibraryDatabase::open(&partial_path).expect("partial columns");
    assert_eq!(partial.default_worklist_id(), 1);
    let cols = names(
        db_ref(&partial),
        "SELECT name FROM pragma_table_info('tracks')",
    );
    for required in [
        "artist_key",
        "artist_spelling",
        "artist_spelling_fold",
        "album_fold",
        "group_artist_fold",
        "album_key",
        "album_id",
        "artist_id",
        "cover_hash",
    ] {
        assert!(cols.iter().any(|name| name == required), "{required}");
    }
    let summaries = LibraryRepository::new(partial).list_worklists().unwrap();
    assert_eq!(summaries.len(), 1);
    assert!(!summaries[0].is_default);

    let fresh = memory();
    fresh_schema_inventory(&fresh);
}

fn db_ref(db: &LibraryDatabase) -> &LibraryDatabase {
    db
}

#[test]
fn repository_search_filters_worklists_and_roots() {
    let (db, repository) = repo();
    let empty = repository.overview(None).unwrap();
    assert_eq!(empty.total_tracks, 0);
    assert_eq!(empty.total_duration_ms, 0);
    assert_eq!(empty.total_size, 0);
    assert_eq!(empty.last_scan_at, None);
    assert_eq!(repository.mark_missing_paths(&[]).unwrap(), 0);
    assert_eq!(repository.unmark_missing_paths(&[]).unwrap(), 0);
    assert_eq!(repository.remove_tracks(&[]).unwrap(), 0);
    assert_eq!(
        repository
            .add_tracks_to_worklist(db.default_worklist_id(), &[])
            .unwrap(),
        0
    );
    assert_eq!(
        repository
            .remove_tracks_from_worklist(db.default_worklist_id(), &[])
            .unwrap(),
        0
    );
    let empty_report = repository.upsert_tracks(&[]).unwrap();
    assert_eq!(empty_report.inserted, 0);
    assert_eq!(empty_report.updated, 0);
    assert!(empty_report.track_ids_by_key.is_empty());

    let mut flac = track("/lib/alpha.flac", "file:/lib/alpha.flac");
    flac.title = Some("夜曲 Nocturne".to_owned());
    flac.artist = Some("Jay Chou".to_owned());
    flac.album = Some("November Chopin".to_owned());
    flac.album_artist = Some("Jay Chou".to_owned());
    flac.container = "flac".to_owned();
    flac.codec = "flac".to_owned();
    flac.bitrate = Some(1000);
    flac.bit_depth = Some(24);
    flac.sample_rate = Some(96000);
    flac.year = Some(2005);
    flac.duration_ms = 226_000;

    let mut mp3 = track("/lib/alpha.mp3", "file:/lib/alpha.mp3");
    mp3.title = Some("夜曲 Nocturne".to_owned());
    mp3.artist = Some("Jay Chou".to_owned());
    mp3.album = Some("November Chopin".to_owned());
    mp3.container = "mp3".to_owned();
    mp3.codec = "mp3".to_owned();
    mp3.bitrate = Some(320);
    mp3.bit_depth = None;
    mp3.sample_rate = Some(44100);
    mp3.year = Some(2005);
    mp3.duration_ms = 226_200;
    mp3.has_cover = false;
    mp3.cover_hash = None;
    mp3.tags
        .insert("TITLE".to_owned(), vec!["夜曲 Nocturne".to_owned()]);
    mp3.tags.insert("ARTIST".to_owned(), vec![String::new()]);

    let mut opus = track("/lib/beta.opus", "file:/lib/beta.opus");
    opus.title = Some("AB Short".to_owned());
    opus.artist = Some("JAY   CHOU".to_owned());
    opus.album = Some(String::new());
    opus.genre = None;
    opus.year = None;
    opus.track_no = None;
    opus.container = "ogg".to_owned();
    opus.codec = "opus".to_owned();
    opus.bitrate = Some(160);
    opus.duration_ms = 90_000;
    opus.has_cover = false;
    opus.cover_hash = None;
    opus.scan_error = Some("partial warning".to_owned());
    opus.writable = false;
    opus.tags.clear();

    let report = repository
        .upsert_tracks(&[flac.clone(), mp3, opus])
        .unwrap();
    assert_eq!(report.inserted, 3);
    let id_flac = report.track_ids_by_key["file:/lib/alpha.flac"];
    let id_mp3 = report.track_ids_by_key["file:/lib/alpha.mp3"];
    let id_opus = report.track_ids_by_key["file:/lib/beta.opus"];

    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "added_at" = '2000-01-01T00:00:00.000Z', "missing" = 1 WHERE "id" = ?1"#,
            [id_flac],
        )?;
        Ok(())
    })
    .unwrap();
    flac.bitrate = Some(1050);
    let updated = repository.upsert_tracks(&[flac]).unwrap();
    assert_eq!(updated.updated, 1);
    let detail = &repository.get_tracks(&[id_flac]).unwrap()[0];
    assert_eq!(detail.row.added_at, "2000-01-01T00:00:00.000Z");
    assert!(!detail.row.missing);
    assert_eq!(detail.row.bitrate, Some(1050));
    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "added_at" = ?1 WHERE "id" = ?2"#,
            rusqlite::params![rv_core::now_iso(), id_flac],
        )?;
        Ok(())
    })
    .unwrap();

    assert!(repository.get_tracks(&[]).unwrap().is_empty());
    let details = repository.get_tracks(&[id_opus, id_flac, 999_999]).unwrap();
    assert_eq!(
        details.iter().map(|item| item.row.id).collect::<Vec<_>>(),
        vec![id_opus, id_flac]
    );
    assert_eq!(
        details[1].tags.get("CUSTOM_TAG").map(Vec::as_slice),
        Some(["ok".to_owned()].as_slice())
    );

    assert_eq!(query_total(&repository, "Nocturne", None), 2);
    assert_eq!(query_total(&repository, "Noct\0urne", None), 2);
    assert_eq!(query_total(&repository, "  Nocturne  ", None), 2);
    assert_eq!(
        query_total(&repository, "Chopin", Some(vec![SearchColumn::Album])),
        2
    );
    assert_eq!(
        query_total(&repository, "Nocturne", Some(vec![SearchColumn::Path])),
        0
    );
    assert_eq!(
        query_total(&repository, "AB", Some(vec![SearchColumn::Title])),
        1
    );
    assert_eq!(query_total(&repository, "東京", None), 0);
    for column in ALL_SEARCH_COLUMNS {
        assert!(query_total(&repository, "lib", Some(vec![column])) >= 0);
        assert!(query_total(&repository, "a", Some(vec![column])) >= 0);
    }

    let mut cjk = track("/lib/tokyo.flac", "file:/lib/tokyo.flac");
    cjk.title = Some("東京タワーTokyo".to_owned());
    repository.upsert_tracks(&[cjk]).unwrap();
    assert_eq!(
        query_total(&repository, "東京タ", Some(vec![SearchColumn::Title])),
        1
    );
    assert_eq!(
        query_total(&repository, "東", Some(vec![SearchColumn::Title])),
        1
    );
    repository
        .remove_tracks(&[repository
            .query_tracks(&LibraryQuery {
                text: Some("東京タ".to_owned()),
                search_fields: Some(vec![SearchColumn::Title]),
                ..LibraryQuery::default()
            })
            .unwrap()
            .rows[0]
            .id])
        .unwrap();

    for field in [
        SortField::Title,
        SortField::Artist,
        SortField::Album,
        SortField::AlbumArtist,
        SortField::Duration,
        SortField::Format,
        SortField::AddedAt,
        SortField::Path,
        SortField::Year,
        SortField::DiscNo,
        SortField::TrackNo,
    ] {
        for dir in [SortDir::Asc, SortDir::Desc] {
            let page = repository
                .query_tracks(&LibraryQuery {
                    sort: Some(SortSpec { field, dir }),
                    offset: Some(0),
                    limit: Some(10),
                    ..LibraryQuery::default()
                })
                .unwrap();
            assert_eq!(page.total, 3);
        }
    }
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                then_by: Some(vec![
                    SortSpec {
                        field: SortField::Year,
                        dir: SortDir::Desc
                    },
                    SortSpec {
                        field: SortField::Title,
                        dir: SortDir::Asc
                    },
                    SortSpec {
                        field: SortField::Path,
                        dir: SortDir::Desc
                    },
                ]),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        3
    );
    let too_many = repository
        .query_tracks(&LibraryQuery {
            then_by: Some(vec![
                SortSpec {
                    field: SortField::Title,
                    dir: SortDir::Asc,
                },
                SortSpec {
                    field: SortField::Artist,
                    dir: SortDir::Asc,
                },
                SortSpec {
                    field: SortField::Album,
                    dir: SortDir::Asc,
                },
                SortSpec {
                    field: SortField::Year,
                    dir: SortDir::Desc,
                },
            ]),
            ..LibraryQuery::default()
        })
        .expect_err("too many sorts");
    assert_eq!(too_many.code, DatabaseErrorCode::InvalidInput);
    let missing_worklist = repository
        .query_tracks(&LibraryQuery {
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            ..LibraryQuery::default()
        })
        .expect_err("worklist sort");
    assert_eq!(missing_worklist.code, DatabaseErrorCode::InvalidInput);

    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "tags" = '{not-json' WHERE "id" = ?1"#,
            [id_opus],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(
        repository.get_tracks(&[id_opus]).unwrap()[0]
            .tags
            .is_empty()
    );
    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "tags" = '{"A":[1]}' WHERE "id" = ?1"#,
            [id_opus],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(
        repository.get_tracks(&[id_opus]).unwrap()[0]
            .tags
            .is_empty()
    );
    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "tags" = '{}' WHERE "id" = ?1"#,
            [id_opus],
        )?;
        Ok(())
    })
    .unwrap();

    let filtered = repository
        .query_tracks(&LibraryQuery {
            view: Some(rv_core::LibraryView::NeedsAttention),
            filters: Some(LibraryFilters {
                formats: Some(vec!["flac".to_owned(), "ogg".to_owned()]),
                has_cover: Some(false),
                min_bitrate: Some(100.0),
                max_bitrate: Some(500.0),
                missing_fields: Some(vec![
                    MissingField::Title,
                    MissingField::Artist,
                    MissingField::Album,
                    MissingField::AlbumArtist,
                    MissingField::Genre,
                    MissingField::Year,
                    MissingField::TrackNo,
                    MissingField::Cover,
                ]),
                missing_tags: Some(vec!["CUSTOM_TAG".to_owned()]),
                attention: Some(vec![
                    AttentionReason::MissingFile,
                    AttentionReason::Unreadable,
                    AttentionReason::NoCover,
                    AttentionReason::NoTitle,
                    AttentionReason::NoArtist,
                    AttentionReason::NoAlbum,
                ]),
                ..LibraryFilters::default()
            }),
            sort: Some(SortSpec {
                field: SortField::Duration,
                dir: SortDir::Desc,
            }),
            then_by: Some(vec![
                SortSpec {
                    field: SortField::Format,
                    dir: SortDir::Asc,
                },
                SortSpec {
                    field: SortField::Path,
                    dir: SortDir::Asc,
                },
            ]),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(filtered.total, 0);
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    has_cover: Some(true),
                    missing_fields: Some(vec![]),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    missing_tags: Some(vec!["BAD;KEY".to_owned()]),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .expect_err("tag key")
            .code,
        DatabaseErrorCode::InvalidInput
    );

    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "added_at" = '2000-01-01T00:00:00.000Z' WHERE "id" = ?1"#,
            [id_opus],
        )?;
        Ok(())
    })
    .unwrap();
    let recent = repository
        .query_tracks(&LibraryQuery {
            view: Some(rv_core::LibraryView::RecentlyAdded),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(recent.total, 2);
    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "added_at" = ?1 WHERE "id" = ?2"#,
            rusqlite::params![rv_core::now_iso(), id_opus],
        )?;
        Ok(())
    })
    .unwrap();

    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    format: Some("flac".to_owned()),
                    codec: Some("flac".to_owned()),
                    path_prefix: Some("/lib/alpha".to_owned()),
                    min_year: Some(2000),
                    max_year: Some(2010),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        1
    );
    let zero = repository
        .query_tracks(&LibraryQuery {
            limit: Some(0),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert!(zero.rows.is_empty());
    assert_eq!(zero.total, 3);
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                limit: Some(-4),
                ..LibraryQuery::default()
            })
            .unwrap()
            .rows
            .len(),
        1
    );

    let mut loud = track("/lib/FLAC-case.flac", "file:/lib/FLAC-case.flac");
    loud.container = "FLAC".to_owned();
    loud.codec = "FLAC".to_owned();
    repository.upsert_tracks(&[loud]).unwrap();
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    formats: Some(vec!["flac".to_owned()]),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        2
    );
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    format: Some("flac".to_owned()),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        1
    );

    let mut special = track("/lib/100%_hits\\a/song.flac", "file:/lib/special");
    let mut sibling = track("/lib/100X_hits\\a/song.flac", "file:/lib/sibling");
    let mut other = track("/lib/100%Xhits\\a/song.flac", "file:/lib/other");
    special.title = Some("Special".to_owned());
    sibling.title = Some("Sibling".to_owned());
    other.title = Some("Other".to_owned());
    repository
        .upsert_tracks(&[special, sibling, other])
        .unwrap();
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                filters: Some(LibraryFilters {
                    path_prefix: Some("/lib/100%_hits\\a".to_owned()),
                    ..LibraryFilters::default()
                }),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        1
    );

    assert_eq!(
        repository
            .mark_missing_paths(&["/lib/beta.opus".to_owned()])
            .unwrap(),
        1
    );
    assert_eq!(
        repository
            .mark_missing_paths(&["/lib/beta.opus".to_owned()])
            .unwrap(),
        0
    );
    assert_eq!(
        repository
            .query_tracks(&LibraryQuery {
                view: Some(rv_core::LibraryView::Missing),
                ..LibraryQuery::default()
            })
            .unwrap()
            .total,
        1
    );
    assert_eq!(
        repository
            .unmark_missing_paths(&["/lib/beta.opus".to_owned()])
            .unwrap(),
        1
    );
    let rooted = repository.mark_missing_in_root("/lib").unwrap();
    assert!(rooted >= 3);
    assert_eq!(repository.mark_missing_in_root("/library").unwrap(), 0);
    repository
        .unmark_missing_paths(&[
            "/lib/alpha.flac".to_owned(),
            "/lib/alpha.mp3".to_owned(),
            "/lib/beta.opus".to_owned(),
        ])
        .unwrap();

    let mut win_inside = track("C:\\Music\\a.flac", "file:win-inside");
    let mut win_sibling = track("C:\\MusicOther\\a.flac", "file:win-sibling");
    win_inside.title = Some("Win".to_owned());
    win_sibling.title = Some("Win Sibling".to_owned());
    repository
        .upsert_tracks(&[win_inside, win_sibling])
        .unwrap();
    assert_eq!(
        repository
            .mark_missing_in_root_with_platform("C:\\Music\\", true)
            .unwrap(),
        1
    );
    repository
        .unmark_missing_paths(&["C:\\Music\\a.flac".to_owned()])
        .unwrap();

    let paths = repository.managed_track_paths().unwrap();
    assert!(paths.contains(&"/lib/beta.opus".to_owned()));

    let counts = repository.view_counts(None).unwrap();
    assert!(counts.all >= 3);
    assert!(counts.needs_attention >= 2);
    let overview = repository.overview(None).unwrap();
    assert!(overview.missing.album >= 1);
    assert!(!overview.by_format.is_empty());

    let albums = repository.list_albums(None).unwrap();
    assert!(albums.iter().any(|album| album.title == "November Chopin"));
    let chopin = albums
        .iter()
        .find(|album| album.title == "November Chopin")
        .unwrap();
    assert_eq!(repository.album_tracks(&chopin.key, None).unwrap().len(), 2);
    assert_eq!(
        repository
            .album_tracks("malformed-key", None)
            .expect_err("album key")
            .code,
        DatabaseErrorCode::InvalidInput
    );

    let artists = repository.list_artists(None).unwrap();
    let jay = artists
        .iter()
        .find(|artist| artist.key == "jay chou")
        .unwrap();
    assert_eq!(jay.variants.len(), 2);
    assert_eq!(jay.track_count, 3);
    db.with_conn_mut(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "artist_key" = NULL WHERE "id" = ?1"#,
            [id_mp3],
        )?;
        Ok(())
    })
    .unwrap();
    let artists_no_key = repository.list_artists(None).unwrap();
    let jay = artists_no_key
        .iter()
        .find(|artist| artist.key == "jay chou")
        .unwrap();
    assert_eq!(
        jay.variants
            .iter()
            .map(|variant| variant.value.as_str())
            .collect::<Vec<_>>(),
        vec!["Jay Chou", "JAY   CHOU"]
    );

    let mut blank = track("/lib/blank-artist.flac", "file:/lib/blank-artist.flac");
    blank.artist = Some("   ".to_owned());
    blank.album = Some(String::new());
    let blank_ids = repository.upsert_tracks(&[blank]).unwrap();
    let mut tie_a = track("/lib/variant-a.flac", "file:/lib/variant-a.flac");
    tie_a.artist = Some("Beta Tie".to_owned());
    tie_a.album = Some("V".to_owned());
    let mut tie_b = track("/lib/variant-b.flac", "file:/lib/variant-b.flac");
    tie_b.artist = Some("beta tie".to_owned());
    tie_b.album = Some("V".to_owned());
    let tie_ids = repository.upsert_tracks(&[tie_a, tie_b]).unwrap();
    let tie_group = repository
        .list_artists(None)
        .unwrap()
        .into_iter()
        .find(|artist| artist.key == "beta tie")
        .unwrap();
    assert_eq!(tie_group.variants.len(), 2);
    assert!(
        repository
            .list_artists(None)
            .unwrap()
            .iter()
            .all(|artist| artist.name.trim() != "")
    );
    let mut remove_ids: Vec<i64> = blank_ids.track_ids_by_key.into_values().collect();
    remove_ids.extend(tie_ids.track_ids_by_key.into_values());
    repository.remove_tracks(&remove_ids).unwrap();

    assert_eq!(
        repository
            .delete_worklist(db.default_worklist_id())
            .expect_err("default")
            .code,
        DatabaseErrorCode::Constraint
    );
    assert_eq!(
        repository
            .create_worklist("  ", None)
            .expect_err("blank name")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    let wl1 = repository.create_worklist("Session A", None).unwrap();
    assert_eq!(
        repository
            .add_tracks_to_worklist(wl1.id, &[id_mp3, id_flac, id_opus, id_flac])
            .unwrap(),
        3
    );
    assert_eq!(
        repository
            .add_tracks_to_worklist(wl1.id, &[id_flac])
            .unwrap(),
        0
    );
    assert_eq!(repository.view_counts(Some(wl1.id)).unwrap().all, 3);
    assert_eq!(repository.overview(Some(wl1.id)).unwrap().total_tracks, 3);
    assert_eq!(repository.list_albums(Some(wl1.id)).unwrap().len(), 1);
    assert_eq!(
        repository
            .album_tracks(&chopin.key, Some(wl1.id))
            .unwrap()
            .len(),
        2
    );
    assert_eq!(repository.list_artists(Some(wl1.id)).unwrap().len(), 1);

    for field in [
        ListField::Artist,
        ListField::Album,
        ListField::AlbumArtist,
        ListField::Genre,
        ListField::Year,
        ListField::Format,
    ] {
        let all = repository.list_field_values(field, None).unwrap();
        let scoped = repository.list_field_values(field, Some(wl1.id)).unwrap();
        assert!(!all.is_empty() || field == ListField::Genre);
        if field == ListField::Year {
            assert!(all.iter().any(|item| item.value == "2005"));
        }
        if field == ListField::Format {
            assert!(
                all.iter().any(|item| item.value == "flac"
                    || item.value == "FLAC"
                    || item.value == "mp3")
            );
        }
        assert!(
            scoped.iter().map(|item| item.count).sum::<i64>()
                <= all.iter().map(|item| item.count).sum::<i64>()
        );
    }

    repository
        .reorder_worklist_tracks(wl1.id, &[id_opus, id_flac, id_mp3])
        .unwrap();
    let ordered = repository
        .query_tracks(&LibraryQuery {
            worklist_id: Some(wl1.id),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(
        ordered.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![id_opus, id_flac, id_mp3]
    );

    let wl2 = repository.duplicate_worklist(wl1.id, "Session B").unwrap();
    assert_eq!(wl2.track_count, 3);
    let renamed = repository
        .rename_worklist(wl2.id, "Session B Renamed")
        .unwrap();
    assert_eq!(renamed.name, "Session B Renamed");
    repository
        .reorder_worklists(&[wl2.id, db.default_worklist_id(), wl1.id])
        .unwrap();
    let positions = repository.list_worklists().unwrap();
    assert_eq!(positions[0].id, wl2.id);
    assert_eq!(
        repository
            .move_tracks_between_worklists(wl1.id, wl1.id, &[id_opus])
            .unwrap(),
        0
    );
    assert_eq!(
        repository
            .move_tracks_between_worklists(wl1.id, wl2.id, &[id_opus])
            .unwrap(),
        0
    );
    let target = repository.create_worklist("Target", Some(1)).unwrap();
    assert_eq!(target.position, 1);
    assert_eq!(
        repository
            .move_tracks_between_worklists(wl1.id, target.id, &[id_mp3])
            .unwrap(),
        1
    );
    repository.delete_worklist(target.id).unwrap();
    assert_eq!(
        repository
            .remove_tracks_from_worklist(wl1.id, &[id_flac])
            .unwrap(),
        1
    );
    repository.clear_worklist(wl2.id).unwrap();
    assert_eq!(
        repository
            .list_worklists()
            .unwrap()
            .iter()
            .find(|item| item.id == wl2.id)
            .unwrap()
            .track_count,
        0
    );
    repository.delete_worklist(wl2.id).unwrap();
    assert_eq!(
        repository
            .rename_worklist(wl1.id, "   ")
            .expect_err("rename")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    assert_eq!(
        repository
            .duplicate_worklist(wl1.id, "   ")
            .expect_err("dup")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    assert_eq!(
        repository
            .reorder_worklists(&[999_999])
            .expect_err("missing ids")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    let current = repository.list_worklists().unwrap();
    let mut duplicated = current.iter().map(|item| item.id).collect::<Vec<_>>();
    duplicated.push(duplicated[0]);
    assert_eq!(
        repository
            .reorder_worklists(&duplicated)
            .expect_err("duplicate ids")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    assert_eq!(
        repository
            .rename_worklist(999_999, "Missing")
            .expect_err("rename missing")
            .code,
        DatabaseErrorCode::NotFound
    );
    assert_eq!(
        repository.clear_worklist(999_999).expect_err("clear").code,
        DatabaseErrorCode::NotFound
    );

    assert!(
        repository
            .list_track_worklist_ids(999_999)
            .unwrap()
            .is_empty()
    );
    repository
        .add_tracks_to_worklist(db.default_worklist_id(), &[id_flac])
        .unwrap();
    repository
        .add_tracks_to_worklist(wl1.id, &[id_flac])
        .unwrap();
    let owning = repository.list_track_worklist_ids(id_flac).unwrap();
    let mut sorted = owning.clone();
    sorted.sort();
    assert_eq!(owning, sorted);
    assert!(owning.contains(&db.default_worklist_id()));

    let root = repository.upsert_library_root("/lib").unwrap();
    assert_eq!(root.path, "/lib");
    let again = repository.upsert_library_root("/lib").unwrap();
    assert_eq!(again.id, root.id);
    assert_eq!(again.added_at, root.added_at);
    repository
        .update_root_last_scan("/lib", "2026-11-24T00:00:00Z")
        .unwrap();
    assert_eq!(
        repository.list_library_roots().unwrap()[0]
            .last_scan_at
            .as_deref(),
        Some("2026-11-24T00:00:00Z")
    );
    assert_eq!(
        repository.overview(None).unwrap().last_scan_at.as_deref(),
        Some("2026-11-24T00:00:00Z")
    );
    let before_tracks = repository.managed_track_paths().unwrap().len();
    assert_eq!(repository.remove_library_root("/lib").unwrap(), 1);
    assert_eq!(repository.remove_library_root("/lib").unwrap(), 0);
    assert_eq!(
        repository.managed_track_paths().unwrap().len(),
        before_tracks
    );

    repository.set_setting("theme", "\"dark\"").unwrap();
    assert_eq!(
        repository.get_setting("theme").unwrap().as_deref(),
        Some("\"dark\"")
    );
    assert_eq!(repository.delete_setting("theme").unwrap(), 1);
    assert_eq!(repository.get_setting("theme").unwrap(), None);
    assert_eq!(repository.remove_tracks(&[id_opus]).unwrap(), 1);
}

fn worklist_reorder_fixture() -> (LibraryDatabase, LibraryRepository, [i64; 4]) {
    let (db, repository) = repo();
    let paths = ["/lib/a.flac", "/lib/b.flac", "/lib/c.flac", "/lib/d.flac"];
    let ids = repository
        .upsert_tracks(&paths.map(|path| track(path, path)))
        .unwrap()
        .track_ids_by_key;
    (db, repository, paths.map(|path| ids[path]))
}

fn worklist_track_positions(db: &LibraryDatabase, worklist_id: i64) -> Vec<(i64, i64)> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            r#"SELECT "track_id", "position" FROM "worklist_tracks" WHERE "worklist_id" = ?1
               ORDER BY "position" ASC, "track_id" ASC"#,
        )?;
        let rows = stmt.query_map([worklist_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
    .unwrap()
}

#[test]
fn reorder_worklist_tracks_renumbers_subset_and_preserves_remaining_order() {
    let (db, repository, [first, second, third, fourth]) = worklist_reorder_fixture();
    let worklist_id = db.default_worklist_id();
    repository
        .add_tracks_to_worklist(worklist_id, &[fourth, third, first, second])
        .unwrap();
    let previous_updated_at = "2000-01-01T00:00:00.000Z";
    db.with_conn(|conn| {
        conn.execute(
            r#"UPDATE "worklist_tracks" SET "position" = 1 WHERE "worklist_id" = ?1 AND "track_id" = ?2"#,
            [worklist_id, first],
        )?;
        conn.execute(
            r#"UPDATE "worklists" SET "updated_at" = ?1 WHERE "id" = ?2"#,
            rusqlite::params![previous_updated_at, worklist_id],
        )?;
        Ok(())
    })
    .unwrap();

    repository
        .reorder_worklist_tracks(worklist_id, &[second])
        .unwrap();

    assert_eq!(
        worklist_track_positions(&db, worklist_id),
        [(second, 0), (fourth, 1), (first, 2), (third, 3)]
    );
    assert_ne!(
        repository.list_worklists().unwrap()[0].updated_at,
        previous_updated_at
    );
}

#[test]
fn reorder_worklist_tracks_appends_members_added_after_snapshot() {
    let (db, repository, [first, second, removed, added]) = worklist_reorder_fixture();
    let worklist_id = db.default_worklist_id();
    repository
        .add_tracks_to_worklist(worklist_id, &[first, removed, second])
        .unwrap();
    repository
        .remove_tracks_from_worklist(worklist_id, &[removed])
        .unwrap();
    let requested_order: Vec<_> = worklist_track_positions(&db, worklist_id)
        .into_iter()
        .rev()
        .map(|(track_id, _)| track_id)
        .collect();
    repository
        .add_tracks_to_worklist(worklist_id, &[added])
        .unwrap();

    repository
        .reorder_worklist_tracks(worklist_id, &requested_order)
        .unwrap();

    assert_eq!(
        worklist_track_positions(&db, worklist_id),
        [(second, 0), (first, 1), (added, 2)]
    );
}

#[test]
fn reorder_worklist_tracks_ignores_duplicate_and_non_member_ids() {
    let (db, repository, [first, second, third, non_member]) = worklist_reorder_fixture();
    let worklist_id = db.default_worklist_id();
    let other = repository.create_worklist("Other", None).unwrap();
    repository
        .add_tracks_to_worklist(worklist_id, &[first, second, third])
        .unwrap();
    repository
        .add_tracks_to_worklist(other.id, &[non_member])
        .unwrap();

    repository
        .reorder_worklist_tracks(worklist_id, &[non_member, third, first, third, 999_999])
        .unwrap();

    assert_eq!(
        worklist_track_positions(&db, worklist_id),
        [(third, 0), (first, 1), (second, 2)]
    );
    assert_eq!(worklist_track_positions(&db, other.id), [(non_member, 0)]);
}

#[test]
fn reorder_worklist_tracks_normalizes_positions_with_empty_order() {
    let (db, repository, [first, second, removed, _]) = worklist_reorder_fixture();
    let worklist_id = db.default_worklist_id();
    repository
        .add_tracks_to_worklist(worklist_id, &[second, removed, first])
        .unwrap();
    repository
        .remove_tracks_from_worklist(worklist_id, &[removed])
        .unwrap();

    repository
        .reorder_worklist_tracks(worklist_id, &[])
        .unwrap();

    assert_eq!(
        worklist_track_positions(&db, worklist_id),
        [(second, 0), (first, 1)]
    );
}

fn query_total(
    repository: &LibraryRepository,
    text: &str,
    fields: Option<Vec<SearchColumn>>,
) -> i64 {
    repository
        .query_tracks(&LibraryQuery {
            text: Some(text.to_owned()),
            search_fields: fields,
            ..LibraryQuery::default()
        })
        .unwrap()
        .total
}

#[test]
fn query_limit_is_capped_at_500() {
    let (_db, repository) = repo();
    let mut batch = Vec::new();
    for index in 0..501 {
        batch.push(track(
            &format!("/cap/{index}.flac"),
            &format!("file:/cap/{index}.flac"),
        ));
    }
    repository.upsert_tracks(&batch).unwrap();
    let page = repository
        .query_tracks(&LibraryQuery {
            limit: Some(MAX_QUERY_LIMIT + 50),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(page.total, 501);
    assert_eq!(page.rows.len(), 500);
}

#[test]
fn settings_round_trip_validation_and_reset() {
    let db = memory();
    let repository = LibraryRepository::new(db.clone());
    let service = SettingsService::new(db.clone());
    let initial = service.get().unwrap();
    assert_eq!(initial, AppSettings::default());
    assert_eq!(initial.locale, Locale::EnUs);
    assert_eq!(initial.theme, ThemePreference::System);
    assert_eq!(initial.color_theme, ColorThemeId::ArchivalStone);
    assert_eq!(initial.ui_font_size, UiFontSize::Default);

    repository.set_setting("locale", "\"zh-Hans\"").unwrap();
    assert_eq!(service.get().unwrap().locale, Locale::ZhHans);
    repository.set_setting("locale", "\"zh-CN\"").unwrap();
    assert_eq!(service.get().unwrap().locale, Locale::EnUs);
    repository.set_setting("locale", "\"en\"").unwrap();
    assert_eq!(service.get().unwrap().locale, Locale::EnUs);
    repository.set_setting("locale", "{bad-json").unwrap();
    repository.set_setting("theme", "\"neon\"").unwrap();
    repository
        .set_setting("colorTheme", "\"not-a-palette\"")
        .unwrap();
    repository
        .set_setting("uiFontSize", "\"not-a-size\"")
        .unwrap();
    assert_eq!(service.get().unwrap().locale, Locale::EnUs);
    assert_eq!(service.get().unwrap().theme, ThemePreference::System);
    assert_eq!(
        service.get().unwrap().color_theme,
        ColorThemeId::ArchivalStone
    );
    // Legacy v1 palette strings seamlessly migrate to ArchivalStone.
    repository
        .set_setting("colorTheme", "\"phosphor-jade\"")
        .unwrap();
    assert_eq!(
        service.get().unwrap().color_theme,
        ColorThemeId::ArchivalStone
    );
    assert_eq!(service.get().unwrap().ui_font_size, UiFontSize::Default);
    repository.set_setting("uiFontSize", "{").unwrap();
    assert_eq!(service.get().unwrap().ui_font_size, UiFontSize::Default);
    repository
        .set_setting(
            "playback",
            r#"{"volume":2,"transcodeFallback":true,"cacheLimitBytes":1,"mode":"sequential"}"#,
        )
        .unwrap();
    assert!((service.get().unwrap().playback.volume - 1.0).abs() < f64::EPSILON);
    repository
        .set_setting("library", r#"{"columns":[],"columnWidths":{}}"#)
        .unwrap();
    assert_eq!(
        service.get().unwrap().library.columns,
        AppSettings::default().library.columns
    );

    let mut workspace = AppSettings::default().workspace;
    workspace.main_window_bounds = Some(rv_core::WindowBounds {
        x: 0,
        y: 0,
        width: 100,
        height: 100,
    });
    repository
        .set_setting("workspace", &serde_json::to_string(&workspace).unwrap())
        .unwrap();
    assert_eq!(
        service.get().unwrap().workspace,
        AppSettings::default().workspace
    );

    let mut library = AppSettings::default().library;
    library.columns = vec![ColumnId::Cover, ColumnId::Title, ColumnId::Artist];
    library.column_widths.insert("title".to_owned(), 320);
    let updated = service
        .set(SettingsPatch {
            locale: Some(Some(Locale::ZhHans)),
            theme: Some(Some(ThemePreference::Dark)),
            color_theme: Some(Some(ColorThemeId::WalnutBrass)),
            ui_font_size: Some(Some(UiFontSize::Large)),
            library: Some(Some(library)),
            playback: Some(Some(PlaybackSettings {
                volume: 0.75,
                cache_limit_bytes: Some(128_000_000),
                mode: rv_core::PlaybackMode::Sequential,
                decoder_preferences: rv_core::DecoderPreferences {
                    auto_fallback: false,
                    ..rv_core::DecoderPreferences::default()
                },
                ..PlaybackSettings::default()
            })),
            proxy: Some(Some(rv_core::NetworkProxySettings::Direct)),
            lyrics: Some(Some(rv_core::LyricsSettings {
                read_source: rv_core::LyricsReadSource::EmbeddedOnly,
                ..rv_core::LyricsSettings::default()
            })),
            transcode_presets: Some(Some(vec![])),
            diagnostics: Some(Some(rv_core::DiagnosticSettings {
                log_level: LogLevel::Debug,
            })),
            workspace: None,
        })
        .unwrap();
    assert_eq!(
        updated.changed_keys,
        vec![
            SettingsKey::Locale,
            SettingsKey::Theme,
            SettingsKey::ColorTheme,
            SettingsKey::UiFontSize,
            SettingsKey::Library,
            SettingsKey::Playback,
            SettingsKey::Proxy,
            SettingsKey::Lyrics,
            SettingsKey::TranscodePresets,
            SettingsKey::Diagnostics,
        ]
    );
    assert_eq!(updated.settings.locale, Locale::ZhHans);
    assert_eq!(updated.settings.color_theme, ColorThemeId::WalnutBrass);
    assert_eq!(updated.settings.ui_font_size, UiFontSize::Large);
    assert_eq!(
        updated.settings.proxy,
        rv_core::NetworkProxySettings::Direct
    );
    assert_eq!(
        updated.settings.lyrics.read_source,
        rv_core::LyricsReadSource::EmbeddedOnly
    );
    assert_eq!(updated.settings.diagnostics.log_level, LogLevel::Debug);
    assert_eq!(
        updated.settings.library.column_widths.get("title"),
        Some(&320)
    );

    let ignored = service
        .set(SettingsPatch {
            locale: Some(None),
            theme: None,
            color_theme: Some(None),
            ui_font_size: Some(None),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(ignored.changed_keys.is_empty());
    assert_eq!(ignored.settings.locale, Locale::ZhHans);
    assert_eq!(ignored.settings.color_theme, ColorThemeId::WalnutBrass);
    assert_eq!(ignored.settings.ui_font_size, UiFontSize::Large);

    let rejected = service
        .set(SettingsPatch {
            theme: Some(Some(ThemePreference::Light)),
            workspace: Some(Some(workspace)),
            ..SettingsPatch::default()
        })
        .expect_err("invalid workspace");
    assert_eq!(rejected.code, DatabaseErrorCode::InvalidInput);
    assert_eq!(service.get().unwrap().theme, ThemePreference::Dark);

    assert_eq!(
        service
            .set(SettingsPatch {
                playback: Some(Some(PlaybackSettings {
                    volume: f64::NAN,
                    cache_limit_bytes: Some(-1),
                    mode: rv_core::PlaybackMode::Sequential,
                    ..PlaybackSettings::default()
                })),
                ..SettingsPatch::default()
            })
            .expect_err("volume")
            .code,
        DatabaseErrorCode::InvalidInput
    );
    let mut bad_library = AppSettings::default().library;
    bad_library.column_widths.insert("title".to_owned(), 31);
    assert_eq!(
        service
            .set(SettingsPatch {
                library: Some(Some(bad_library)),
                ..SettingsPatch::default()
            })
            .expect_err("width")
            .code,
        DatabaseErrorCode::InvalidInput
    );

    let reset = service
        .reset(vec![
            SettingsKey::Locale,
            SettingsKey::Locale,
            SettingsKey::Diagnostics,
        ])
        .unwrap();
    assert_eq!(
        reset.changed_keys,
        vec![SettingsKey::Locale, SettingsKey::Diagnostics]
    );
    assert_eq!(reset.settings.locale, Locale::EnUs);
    assert_eq!(reset.settings.diagnostics.log_level, LogLevel::Info);
    assert_eq!(reset.settings.theme, ThemePreference::Dark);
    assert_eq!(reset.settings.color_theme, ColorThemeId::WalnutBrass);
    assert_eq!(reset.settings.ui_font_size, UiFontSize::Large);

    // Every ColorThemeId persists under `"colorTheme"` and resets cleanly via SettingsKey::ALL.
    for color_theme in ColorThemeId::ALL {
        let patched = service
            .set(SettingsPatch {
                color_theme: Some(Some(color_theme)),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(patched.changed_keys, [SettingsKey::ColorTheme]);
        assert_eq!(patched.settings.color_theme, color_theme);
        assert_eq!(
            repository.get_setting("colorTheme").unwrap(),
            Some(serde_json::to_string(&color_theme).unwrap())
        );
        assert_eq!(service.get().unwrap().color_theme, color_theme);
    }
    // Every UiFontSize persists under `"uiFontSize"`. `Some(None)` leaves the last value alone.
    for ui_font_size in UiFontSize::ALL {
        let patched = service
            .set(SettingsPatch {
                ui_font_size: Some(Some(ui_font_size)),
                ..SettingsPatch::default()
            })
            .unwrap();
        assert_eq!(patched.changed_keys, [SettingsKey::UiFontSize]);
        assert_eq!(patched.settings.ui_font_size, ui_font_size);
        assert_eq!(
            repository.get_setting("uiFontSize").unwrap(),
            Some(serde_json::to_string(&ui_font_size).unwrap())
        );
        assert_eq!(service.get().unwrap().ui_font_size, ui_font_size);
    }
    let kept = service
        .set(SettingsPatch {
            ui_font_size: Some(None),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert!(kept.changed_keys.is_empty());
    assert_eq!(kept.settings.ui_font_size, UiFontSize::ExtraLarge);
    assert_eq!(service.get().unwrap().ui_font_size, UiFontSize::ExtraLarge);

    let reset_all = service.reset(SettingsKey::ALL.to_vec()).unwrap();
    assert!(reset_all.changed_keys.contains(&SettingsKey::ColorTheme));
    assert!(reset_all.changed_keys.contains(&SettingsKey::UiFontSize));
    assert_eq!(reset_all.changed_keys.len(), SettingsKey::ALL.len());
    assert_eq!(reset_all.settings, AppSettings::default());
    assert_eq!(reset_all.settings.color_theme, ColorThemeId::ArchivalStone);
    assert_eq!(reset_all.settings.ui_font_size, UiFontSize::Default);
    assert!(repository.get_setting("uiFontSize").unwrap().is_none());
}

#[test]
fn list_artists_uses_locale_collation_and_lowercase_case_tie() {
    let (_db, repository) = repo();
    let names = [
        "Zulu", "Æther", "æther", "Aether", "aether", "Zebra", "a", "B", "beta", "Élodie",
        "beatles", "Beatles", "Straße", "Strasse", "cafè", "café",
    ];
    let mut tracks = Vec::new();
    for name in names {
        let mut row = track(
            &format!("/lib/{name}.flac"),
            &format!("file:/lib/{name}.flac"),
        );
        row.artist = Some((*name).to_owned());
        row.album = Some("Collation".to_owned());
        tracks.push(row);
    }
    repository.upsert_tracks(&tracks).unwrap();
    let artists = repository.list_artists(None).unwrap();
    let order: Vec<&str> = artists.iter().map(|artist| artist.name.as_str()).collect();
    // Expected order from the TypeScript reference's default en-US localeCompare.
    assert_eq!(
        order,
        [
            "a", "aether", "æther", "B", "beatles", "beta", "café", "cafè", "Élodie", "Strasse",
            "Zebra", "Zulu"
        ]
    );
    let beatles = artists
        .iter()
        .find(|artist| artist.key == "beatles")
        .expect("beatles group");
    assert_eq!(beatles.name, "beatles");
    assert_eq!(
        beatles
            .variants
            .iter()
            .map(|variant| variant.value.as_str())
            .collect::<Vec<_>>(),
        vec!["beatles", "Beatles"]
    );
    let ligatures = artists
        .iter()
        .find(|artist| artist.name == "æther")
        .unwrap();
    assert_eq!(
        ligatures
            .variants
            .iter()
            .map(|value| value.value.as_str())
            .collect::<Vec<_>>(),
        ["æther", "Æther"]
    );
    let strasse = artists
        .iter()
        .find(|artist| artist.name == "Strasse")
        .unwrap();
    assert_eq!(
        strasse
            .variants
            .iter()
            .map(|value| value.value.as_str())
            .collect::<Vec<_>>(),
        ["Strasse", "Straße"]
    );
}

#[test]
fn list_artists_sorts_dotless_i_after_dotted_i_at_primary_strength() {
    let (_db, repository) = repo();
    let tracks = ["ıa", "J", "Iz", "i"].map(|name| {
        let path = format!("/lib/{name}.flac");
        let mut row = track(&path, &format!("file:{path}"));
        row.artist = Some(name.to_owned());
        row
    });
    repository.upsert_tracks(&tracks).unwrap();
    let artists = repository.list_artists(None).unwrap();
    let order: Vec<_> = artists.iter().map(|artist| artist.name.as_str()).collect();
    assert_eq!(order, ["i", "Iz", "ıa", "J"]);
}

#[test]
fn chunked_track_mutations_roll_back_after_a_later_chunk_fails() {
    let (db, repository) = repo();
    let paths = [
        "/active-first",
        "/active-rejected",
        "/missing-first",
        "/missing-rejected",
    ];
    let rows = paths.map(|path| track(path, path));
    let ids = repository.upsert_tracks(&rows).unwrap().track_ids_by_key;
    db.with_conn(|conn| {
        conn.execute_batch(
            "UPDATE tracks SET missing = 1 WHERE path LIKE '/missing-%';
             CREATE TRIGGER reject_missing BEFORE UPDATE OF missing ON tracks
             WHEN OLD.path LIKE '%-rejected'
             BEGIN SELECT RAISE(ABORT, 'later update rejected'); END;
             CREATE TRIGGER reject_delete BEFORE DELETE ON tracks
             WHEN OLD.path LIKE '%-rejected'
             BEGIN SELECT RAISE(ABORT, 'later delete rejected'); END;",
        )?;
        Ok(())
    })
    .unwrap();

    let chunks = |first: &str, last: &str| {
        let mut paths = vec![first.to_owned(); 400];
        paths.push(last.to_owned());
        paths
    };
    assert!(
        repository
            .mark_missing_paths(&chunks(paths[0], paths[1]))
            .is_err()
    );
    assert!(
        repository
            .unmark_missing_paths(&chunks(paths[2], paths[3]))
            .is_err()
    );
    let mut remove = vec![ids[paths[0]]; 400];
    remove.push(ids[paths[1]]);
    assert!(repository.remove_tracks(&remove).is_err());

    let ordered_ids = paths.map(|path| ids[path]);
    let tracks = repository.get_tracks(&ordered_ids).unwrap();
    assert_eq!(
        tracks
            .iter()
            .map(|track| track.row.missing)
            .collect::<Vec<_>>(),
        [false, false, true, true]
    );
}

#[test]
fn duplicate_worklist_rejects_blank_name_before_missing_source() {
    let (_db, repository) = repo();
    let err = repository
        .duplicate_worklist(999_999, "   ")
        .expect_err("blank name");
    assert_eq!(err.code, DatabaseErrorCode::InvalidInput);
}

#[test]
fn artist_key_follows_javascript_whitespace() {
    assert_eq!(artist_key("a\u{0085}b"), "a\u{0085}b");
    assert_eq!(artist_key("\u{FEFF}a\u{FEFF}\u{FEFF}b\u{FEFF}"), "a b");
    let fields = compute_catalog_fields(Some("\u{feff}Singer\u{feff}"), None, None);
    assert_eq!(fields.artist_spelling, "Singer");
    assert_eq!(fields.artist_id, group_id("artist:v1", "singer"));
    let blank = compute_catalog_fields(Some("\u{feff}"), None, None);
    assert!(blank.artist_id.is_empty());
    let nel = compute_catalog_fields(Some("\u{0085}"), None, None);
    assert_eq!(nel.artist_key, "\u{0085}");
}

#[test]
fn repository_uses_javascript_trim_and_utf16_fts_threshold() {
    let (db, repo) = repo();
    let mut first = track("/music/1.flac", "one");
    first.title = Some("😀x".into());
    first.artist = Some("\u{feff}Singer\u{feff}".into());
    let mut second = track("/music/2.flac", "two");
    second.title = Some("\u{feff}😀x\u{feff}".into());
    second.artist = Some("Singer".into());
    repo.upsert_tracks(&[first, second]).unwrap();
    let query = |text: &str| {
        repo.query_tracks(&LibraryQuery {
            text: Some(text.into()),
            search_fields: Some(vec![SearchColumn::Title]),
            ..LibraryQuery::default()
        })
        .unwrap()
        .total
    };
    assert_eq!(query("\u{feff}😀\u{feff}"), 2);
    assert_eq!(query("😀x"), 0, "three UTF-16 units use the trigram index");
    let artists = repo.list_artists(None).unwrap();
    assert_eq!(artists.len(), 1);
    assert_eq!(artists[0].name, "Singer");
    assert_eq!(artists[0].variants[0].count, 2);
    assert_eq!(
        repo.create_worklist("\u{feff}Playlist\u{feff}", None)
            .unwrap()
            .name,
        "Playlist"
    );
    assert!(
        repo.rename_worklist(db.default_worklist_id(), "\u{feff}")
            .is_err()
    );
    assert_eq!(
        validate_database_path(Path::new("\u{feff}"))
            .unwrap_err()
            .code,
        DatabaseErrorCode::InvalidInput
    );
    assert_eq!(
        repo.query_tracks(&LibraryQuery {
            filters: Some(LibraryFilters {
                missing_tags: Some(vec!["\u{feff}TITLE".into()]),
                ..LibraryFilters::default()
            }),
            ..LibraryQuery::default()
        })
        .unwrap()
        .total,
        0
    );
}

#[test]
fn stored_legacy_workspace_loads_as_default() {
    let (db, repository) = repo();
    let settings = SettingsService::new(db);
    let legacy = r#"{"docks":{"left":{"open":false,"size":300,"tabIds":[],"activeTabId":null},
        "right":{"open":true,"size":420,"tabIds":["chat"],"activeTabId":"chat"},
        "bottom":{"open":false,"size":240,"tabIds":[],"activeTabId":null}},
        "tabs":{"chat":{"kind":"chat","id":"chat","title":"Saved chat"}},"popouts":{}}"#;
    repository.set_setting("workspace", legacy).unwrap();
    assert_eq!(settings.get().unwrap().workspace, WorkspaceState::default());
}

#[test]
fn stored_playback_requires_nullable_cache_limit() {
    let (db, repo) = repo();
    let settings = SettingsService::new(db);
    repo.set_setting("playback", r#"{"volume":0.25,"transcodeFallback":false}"#)
        .unwrap();
    assert_eq!(
        settings.get().unwrap().playback,
        AppSettings::default().playback
    );
    repo.set_setting(
        "playback",
        r#"{"volume":0.25,"transcodeFallback":false,"cacheLimitBytes":null}"#,
    )
    .unwrap();
    let playback = settings.get().unwrap().playback;
    assert_eq!(playback.volume, 0.25);
    assert_eq!(playback.cache_limit_bytes, None);
    assert_eq!(playback.mode, rv_core::PlaybackMode::Sequential);
}

#[test]
fn settings_replies_reflect_the_same_transaction_as_their_changes() {
    let service = SettingsService::new(memory());
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        for theme in [ThemePreference::Light, ThemePreference::Dark] {
            let settings = &service;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for _ in 0..96 {
                    let receipt = settings
                        .set(SettingsPatch {
                            theme: Some(Some(theme)),
                            ..Default::default()
                        })
                        .unwrap();
                    assert_eq!(receipt.changed_keys, [SettingsKey::Theme]);
                    assert_eq!(receipt.settings.theme, theme);
                }
            });
        }
        scope.spawn(|| {
            start.wait();
            for _ in 0..96 {
                let receipt = service.reset(vec![SettingsKey::Theme]).unwrap();
                assert_eq!(receipt.settings.theme, ThemePreference::System);
            }
        });
    });
}

#[test]
fn upsert_tracks_skips_noop_rewrites_and_handles_batches_across_chunks() {
    let (db, repository) = repo();
    let mut base = track("/lib/noop.flac", "file:/lib/noop.flac");
    base.title = Some("Noop Title".to_owned());
    base.artist = Some("Noop Artist".to_owned());
    base.album = Some("Noop Album".to_owned());
    base.tags
        .insert("TITLE".to_owned(), vec!["Noop Title".to_owned()]);

    let first = repository
        .upsert_tracks(std::slice::from_ref(&base))
        .unwrap();
    assert_eq!((first.inserted, first.updated), (1, 0));
    let id = first.track_ids_by_key[&base.track_key];

    let frozen_updated_at = "2001-02-03T04:05:06.000Z";
    db.with_conn(|conn| {
        conn.execute(
            r#"UPDATE "tracks" SET "updated_at" = ?1 WHERE "id" = ?2"#,
            rusqlite::params![frozen_updated_at, id],
        )?;
        Ok(())
    })
    .unwrap();

    // Identical re-upsert must count as conflict-updated in UpsertReport while skipping
    // the physical row/index/FTS rewrite (`updated_at` stays untouched).
    let second = repository
        .upsert_tracks(std::slice::from_ref(&base))
        .unwrap();
    assert_eq!((second.inserted, second.updated), (0, 1));
    assert_eq!(second.track_ids_by_key[&base.track_key], id);
    let detail_after_noop = &repository.get_tracks(&[id]).unwrap()[0];
    assert_eq!(detail_after_noop.updated_at, frozen_updated_at);

    // Clearing `missing = 1` with otherwise identical fields must still write the row.
    db.with_conn(|conn| {
        conn.execute(r#"UPDATE "tracks" SET "missing" = 1 WHERE "id" = ?1"#, [id])?;
        Ok(())
    })
    .unwrap();
    let healed = repository
        .upsert_tracks(std::slice::from_ref(&base))
        .unwrap();
    assert_eq!((healed.inserted, healed.updated), (0, 1));
    let detail_after_heal = &repository.get_tracks(&[id]).unwrap()[0];
    assert!(!detail_after_heal.row.missing);
    assert_ne!(detail_after_heal.updated_at, frozen_updated_at);

    // Changing a tag/title must update row and FTS5 index, and intra-batch duplicate keys +
    // >400-track chunks must produce accurate counts and IDs.
    let mut changed = base.clone();
    changed.title = Some("Updated Symphony".to_owned());
    let mut batch = Vec::with_capacity(410);
    batch.push(base);
    batch.push(changed);
    for idx in 0..408 {
        let p = format!("/lib/chunk_{idx:03}.flac");
        batch.push(track(&p, &format!("file:{p}")));
    }
    let mixed = repository.upsert_tracks(&batch).unwrap();
    assert_eq!(mixed.inserted, 408);
    assert_eq!(mixed.updated, 2);
    assert_eq!(mixed.track_ids_by_key.len(), 409);
    let fts_hits = repository
        .query_tracks(&LibraryQuery {
            text: Some("Updated Symphony".to_owned()),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(fts_hits.total, 1);
    assert_eq!(fts_hits.rows[0].id, id);
}

#[test]
fn add_tracks_to_worklist_batches_contiguously_across_duplicates_and_chunks() {
    let (db, repository) = repo();
    let tracks: Vec<NewTrack> = (0..850)
        .map(|i| {
            let p = format!("/wl/track_{i:04}.flac");
            track(&p, &format!("file:{p}"))
        })
        .collect();
    let report = repository.upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = (0..850)
        .map(|i| report.track_ids_by_key[&format!("file:/wl/track_{i:04}.flac")])
        .collect();
    let wl = repository.create_worklist("Batched", None).unwrap();

    assert_eq!(
        repository
            .add_tracks_to_worklist(wl.id, &[ids[0], ids[1], ids[0], ids[2]])
            .unwrap(),
        3
    );
    let mut second_batch = Vec::with_capacity(860);
    second_batch.push(ids[1]);
    second_batch.extend_from_slice(&ids[3..]);
    second_batch.push(ids[3]);
    assert_eq!(
        repository
            .add_tracks_to_worklist(wl.id, &second_batch)
            .unwrap(),
        847
    );

    let positions: Vec<(i64, i64)> = db
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                r#"SELECT "track_id", "position" FROM "worklist_tracks" WHERE "worklist_id" = ?1 ORDER BY "position" ASC"#,
            )?;
            let rows = stmt.query_map([wl.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .unwrap();
    assert_eq!(positions.len(), 850);
    for (expected_pos, &(track_id, pos)) in positions.iter().enumerate() {
        assert_eq!(pos, expected_pos as i64);
        assert_eq!(track_id, ids[expected_pos]);
    }
}

#[test]
fn migrations_set_user_version_and_fast_path_skips_redundant_writes() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("fast_open.db");
    {
        let db = LibraryDatabase::open(&db_path).unwrap();
        let user_version: i32 = db
            .with_conn(|conn| Ok(conn.query_row("PRAGMA user_version", (), |row| row.get(0))?))
            .unwrap();
        assert_eq!(user_version, CURRENT_SCHEMA_VERSION);
    }
    let reopened = LibraryDatabase::open(&db_path).unwrap();
    let user_version: i32 = reopened
        .with_conn(|conn| Ok(conn.query_row("PRAGMA user_version", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(user_version, CURRENT_SCHEMA_VERSION);
    fresh_schema_inventory(&reopened);

    // Simulating an existing v1 database (pre-`tracks_id_facet_cover`) or v2 database (with
    // legacy `tracks_summary_cover` present) must migrate cleanly to the current v5 schema.
    reopened
        .with_conn_mut(|conn| {
            conn.execute_batch(
                r#"DROP INDEX IF EXISTS "tracks_id_facet_cover";
                   PRAGMA user_version = 1;"#,
            )?;
            Ok(())
        })
        .unwrap();
    drop(reopened);
    let upgraded_v1 = LibraryDatabase::open(&db_path).unwrap();
    let upgraded_version: i32 = upgraded_v1
        .with_conn(|conn| Ok(conn.query_row("PRAGMA user_version", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(upgraded_version, CURRENT_SCHEMA_VERSION);
    fresh_schema_inventory(&upgraded_v1);

    upgraded_v1
        .with_conn_mut(|conn| {
            conn.execute_batch(
                r#"CREATE INDEX "tracks_summary_cover" ON "tracks" ("missing", "scan_error");
                   DROP INDEX IF EXISTS "tracks_id_facet_cover";
                   PRAGMA user_version = 2;"#,
            )?;
            Ok(())
        })
        .unwrap();
    drop(upgraded_v1);
    let upgraded_v2 = LibraryDatabase::open(&db_path).unwrap();
    let upgraded_v2_version: i32 = upgraded_v2
        .with_conn(|conn| Ok(conn.query_row("PRAGMA user_version", (), |row| row.get(0))?))
        .unwrap();
    assert_eq!(upgraded_v2_version, CURRENT_SCHEMA_VERSION);
    fresh_schema_inventory(&upgraded_v2);
}

#[test]
fn load_settings_excludes_ai_meta_checkpoints_with_literal_underscores() {
    let (db, repo) = repo();
    let settings = SettingsService::new(db.clone());
    repo.set_setting("__ai_meta__:conv:1", r#"{"checkpoint":true}"#)
        .unwrap();
    repo.set_setting("__ai_meta__:conv:2", r#"{"checkpoint":true}"#)
        .unwrap();
    repo.set_setting("theme", r#""dark""#).unwrap();
    repo.set_setting("xxai_meta__:control", r#""kept_if_non_prefix""#)
        .unwrap();
    db.reset_telemetry();

    let loaded = settings.get().unwrap();
    assert_eq!(loaded.theme, ThemePreference::Dark);
    let snap = db.telemetry_snapshot();
    // Only `theme` and `xxai_meta__:control` should be scanned; the two `__ai_meta__:*`
    // checkpoint rows must not be read from SQLite.
    assert_eq!(snap.sqlite.rows_read, 2);
}

#[test]
fn settings_playback_raw_workspace_and_track_cover_source_match_full_queries() {
    let (db, repo) = repo();
    let settings = SettingsService::new(db.clone());
    assert_eq!(
        settings.get_playback().unwrap(),
        AppSettings::default().playback
    );

    let mut pb = AppSettings::default().playback;
    pb.volume = 0.42;
    pb.cache_limit_bytes = Some(4096);
    settings
        .set(SettingsPatch {
            playback: Some(Some(pb.clone())),
            ..SettingsPatch::default()
        })
        .unwrap();
    assert_eq!(settings.get_playback().unwrap(), pb);
    repo.set_setting("workspace", r#"{"custom":1}"#).unwrap();
    let (loaded, raw_ws) = settings.get_with_raw_workspace().unwrap();
    assert_eq!(loaded.playback, pb);
    assert_eq!(raw_ws.as_deref(), Some(r#"{"custom":1}"#));

    let mut t = track("/cover/song.flac", "file:/cover/song.flac");
    t.has_cover = true;
    t.cover_hash = Some("abcd1234".to_owned());
    t.size = 9876;
    t.mtime = 5432;
    let rep = repo.upsert_tracks(&[t]).unwrap();
    let id = rep.track_ids_by_key["file:/cover/song.flac"];
    let src = repo.get_track_cover_source(id).unwrap().expect("cover src");
    assert_eq!(src.path, "/cover/song.flac");
    assert_eq!(src.size, 9876);
    assert_eq!(src.mtime, 5432);
    assert!(!src.missing);
    assert!(src.has_cover);
    assert_eq!(src.cover_hash.as_deref(), Some("abcd1234"));
    assert!(repo.get_track_cover_source(999_999).unwrap().is_none());
}

#[test]
fn add_tracks_to_worklist_counts_changes_when_before_insert_trigger_wins() {
    let (db, repository) = repo();
    let t1 = track("/wl/trig_a.flac", "file:/wl/trig_a.flac");
    let t2 = track("/wl/trig_b.flac", "file:/wl/trig_b.flac");
    let report = repository.upsert_tracks(&[t1, t2]).unwrap();
    let id1 = report.track_ids_by_key["file:/wl/trig_a.flac"];
    let id2 = report.track_ids_by_key["file:/wl/trig_b.flac"];
    let wl = repository.create_worklist("Triggered", None).unwrap();
    repository.add_tracks_to_worklist(wl.id, &[id1]).unwrap();

    db.with_conn(|conn| {
        conn.execute_batch(&format!(
            "CREATE TRIGGER insert_before_add BEFORE INSERT ON worklist_tracks
             WHEN new.worklist_id = {} AND new.track_id = {id2}
             BEGIN
                 INSERT INTO worklist_tracks VALUES ({}, {id2}, new.position, 'concurrent writer');
             END;",
            wl.id, wl.id
        ))?;
        Ok(())
    })
    .unwrap();

    // Another writer / trigger already inserted `id2`, so `INSERT OR IGNORE` inserts 0 rows.
    let added = repository.add_tracks_to_worklist(wl.id, &[id2]).unwrap();
    assert_eq!(added, 0);
}

#[test]
fn scoped_empty_worklist_query_still_validates_tracks_table() {
    let (db, repository) = repo();
    let empty_wl = repository.create_worklist("Empty", None).unwrap();
    let ok_page = repository
        .query_tracks(&LibraryQuery {
            worklist_id: Some(empty_wl.id),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(ok_page.total, 0);

    db.with_conn_mut(|conn| {
        conn.execute_batch(r#"ALTER TABLE "tracks" RENAME TO "unavailable_tracks";"#)?;
        Ok(())
    })
    .unwrap();

    let err = repository
        .query_tracks(&LibraryQuery {
            worklist_id: Some(empty_wl.id),
            ..LibraryQuery::default()
        })
        .unwrap_err();
    assert!(
        err.to_string().contains("tracks"),
        "unexpected error: {err}"
    );
}

#[test]
fn remove_tracks_from_worklist_batches_beyond_query_limit_and_deduplicates_counts() {
    let (_db, repo) = repo();
    let wl = repo.create_worklist("Large", None).unwrap();
    let tracks: Vec<_> = (0..900)
        .map(|i| {
            let path = format!("/lib/rm_{i:04}.flac");
            track(&path, &format!("file:{path}"))
        })
        .collect();
    let report = repo.upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = tracks
        .iter()
        .map(|row| report.track_ids_by_key[&row.track_key])
        .collect();
    repo.add_tracks_to_worklist(wl.id, &ids).unwrap();

    let mut to_remove = Vec::with_capacity(1_100);
    to_remove.extend_from_slice(&ids[..550]);
    to_remove.extend_from_slice(&ids[..550]);
    let removed = repo.remove_tracks_from_worklist(wl.id, &to_remove).unwrap();
    assert_eq!(removed, 550);

    let remaining = repo
        .query_tracks(&LibraryQuery {
            worklist_id: Some(wl.id),
            limit: Some(MAX_QUERY_LIMIT),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(remaining.total, 350);
}

#[test]
fn query_tracks_table_and_lightweight_details_skip_tags_without_changing_row_fields() {
    let (_db, repo) = repo();
    let wl = repo.create_worklist("TableTest", None).unwrap();
    let mut batch = Vec::with_capacity(650);
    for i in 0..650_usize {
        let path = format!("/table/artist_{}/song_{i:04}.flac", i % 10);
        let mut t = track(&path, &format!("file:{path}"));
        t.title = Some(format!("Table Song {i:04}"));
        t.artist = Some(format!("Artist {:02}", i % 10));
        t.album = Some(format!("Album {:02}", i % 25));
        t.comment = Some(format!("Long comment {i}"));
        t.tags
            .insert("COMMENT".to_owned(), vec![format!("Tag comment {i}")]);
        if i % 17 == 0 {
            t.scan_error = Some(format!("corrupt frame {i}"));
        }
        batch.push(t);
    }
    let up = repo.upsert_tracks(&batch).unwrap();
    let ids: Vec<i64> = batch
        .iter()
        .map(|row| up.track_ids_by_key[&row.track_key])
        .collect();
    repo.add_tracks_to_worklist(wl.id, &ids).unwrap();

    // `query_tracks_table` loads all 650 rows in one pass and matches paginated `query_tracks`.
    let table_page = repo
        .query_tracks_table(&LibraryQuery {
            worklist_id: Some(wl.id),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert_eq!(table_page.total, 650);
    assert_eq!(table_page.rows.len(), 650);
    assert!(table_page.rows[0].scan_error);
    assert!(!table_page.rows[1].scan_error);

    let p1 = repo
        .query_tracks(&LibraryQuery {
            worklist_id: Some(wl.id),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            limit: Some(500),
            offset: Some(0),
            ..LibraryQuery::default()
        })
        .unwrap();
    let p2 = repo
        .query_tracks(&LibraryQuery {
            worklist_id: Some(wl.id),
            sort: Some(SortSpec {
                field: SortField::WorklistPosition,
                dir: SortDir::Asc,
            }),
            limit: Some(500),
            offset: Some(500),
            ..LibraryQuery::default()
        })
        .unwrap();
    let mut expected_rows = p1.rows;
    expected_rows.extend(p2.rows);
    assert_eq!(table_page.rows, expected_rows);

    let zero = repo
        .query_tracks_table(&LibraryQuery {
            worklist_id: Some(wl.id),
            limit: Some(0),
            ..LibraryQuery::default()
        })
        .unwrap();
    assert!(zero.rows.is_empty());
    assert_eq!(zero.total, 650);

    // `get_tracks_with_options(..., table())` and `query_track_details(..., table())` skip
    // `tags`, `comment`, and `scan_error_message` while preserving all `TrackRow` fields.
    let full = repo
        .get_tracks_with_options(&ids[..3], TrackQueryOptions::full())
        .unwrap();
    let light = repo
        .get_tracks_with_options(&ids[..3], TrackQueryOptions::table())
        .unwrap();
    assert_eq!(full[0].row, light[0].row);
    assert!(full[0].row.scan_error);
    assert!(!full[0].tags.is_empty());
    assert!(full[0].comment.is_some());
    assert!(full[0].scan_error_message.is_some());
    assert!(light[0].tags.is_empty());
    assert!(light[0].comment.is_none());
    assert!(light[0].scan_error_message.is_none());

    let detail_light = repo
        .query_track_details(
            &LibraryQuery {
                worklist_id: Some(wl.id),
                ..LibraryQuery::default()
            },
            TrackQueryOptions::table(),
        )
        .unwrap();
    assert_eq!(detail_light.len(), 650);
    assert!(
        detail_light
            .iter()
            .all(|d| d.tags.is_empty() && d.comment.is_none())
    );
}

#[test]
fn bulk_upsert_preserves_fts5_across_empty_incremental_and_rollback() {
    let (db, repo) = repo();
    // 1. Fresh empty-table bulk insert (>64 tracks) rebuilds FTS5 cleanly.
    let initial: Vec<_> = (0..120)
        .map(|i| {
            let path = format!("/bulk/init_{i:03}.flac");
            let mut t = track(&path, &format!("file:{path}"));
            t.title = Some(format!("Initial Symphony {i:03}"));
            t
        })
        .collect();
    let r1 = repo.upsert_tracks(&initial).unwrap();
    assert_eq!((r1.inserted, r1.updated), (120, 0));
    assert_eq!(query_total(&repo, "Initial Symphony", None), 120);

    // 2. Non-empty mixed update + bulk insert (>64 new tracks) appends new FTS5 rows cleanly.
    let mut mixed = Vec::with_capacity(100);
    let mut updated_first = initial[0].clone();
    updated_first.title = Some("Revised Concerto 000".to_owned());
    mixed.push(updated_first);
    for i in 120..219 {
        let path = format!("/bulk/extra_{i:03}.flac");
        let mut t = track(&path, &format!("file:{path}"));
        t.title = Some(format!("Encore Nocturne {i:03}"));
        mixed.push(t);
    }
    let r2 = repo.upsert_tracks(&mixed).unwrap();
    assert_eq!((r2.inserted, r2.updated), (99, 1));
    assert_eq!(query_total(&repo, "Initial Symphony", None), 119);
    assert_eq!(query_total(&repo, "Revised Concerto", None), 1);
    assert_eq!(query_total(&repo, "Encore Nocturne", None), 99);

    // 3. Failure during bulk insert rolls back trigger drop and keeps FTS5 consistent.
    db.with_conn_mut(|conn| {
        conn.execute_batch(
            r#"CREATE TRIGGER "abort_bad_path" BEFORE INSERT ON "tracks"
               WHEN new."path" LIKE '%ABORT%'
               BEGIN
                   SELECT RAISE(ABORT, 'simulated mid-bulk failure');
               END;"#,
        )?;
        Ok(())
    })
    .unwrap();
    let mut failing: Vec<_> = (220..300)
        .map(|i| {
            let path = format!("/bulk/fail_{i:03}.flac");
            let mut t = track(&path, &format!("file:{path}"));
            t.title = Some(format!("Rollback Song {i:03}"));
            t
        })
        .collect();
    failing[70].path = "/bulk/ABORT.flac".to_owned();
    assert!(repo.upsert_tracks(&failing).is_err());
    assert_eq!(query_total(&repo, "Rollback Song", None), 0);
    let triggers = names(
        &db,
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name = 'tracks_fts_ai'",
    );
    assert_eq!(triggers, vec!["tracks_fts_ai"]);
}

#[test]
fn scoped_worklist_facets_match_across_small_and_large_worklists() {
    let (_db, repo) = repo();
    let small_wl = repo.create_worklist("Small", None).unwrap();
    let large_wl = repo.create_worklist("Large", None).unwrap();

    let mut batch = Vec::with_capacity(100);
    for i in 0..100 {
        let path = format!("/facet/a{}/b{}/t_{i:03}.flac", i % 10, i % 20);
        let mut t = track(&path, &format!("file:{path}"));
        t.artist = Some(format!("Artist {:02}", i % 10));
        t.album = Some(format!("Album {:02}", i % 20));
        t.album_artist = t.artist.clone();
        t.container = if i % 2 == 0 { "flac" } else { "mp3" }.to_owned();
        t.codec = t.container.clone();
        batch.push(t);
    }
    let up = repo.upsert_tracks(&batch).unwrap();
    let ids: Vec<i64> = batch
        .iter()
        .map(|row| up.track_ids_by_key[&row.track_key])
        .collect();
    repo.add_tracks_to_worklist(small_wl.id, &ids[..10])
        .unwrap();
    repo.add_tracks_to_worklist(large_wl.id, &ids[..60])
        .unwrap();

    assert_eq!(repo.list_albums(Some(small_wl.id)).unwrap().len(), 10);
    assert_eq!(repo.list_artists(Some(small_wl.id)).unwrap().len(), 10);
    assert_eq!(repo.overview(Some(small_wl.id)).unwrap().total_tracks, 10);
    assert_eq!(repo.view_counts(Some(small_wl.id)).unwrap().all, 10);
    assert_eq!(
        repo.list_field_values(ListField::Format, Some(small_wl.id))
            .unwrap()
            .iter()
            .map(|v| v.count)
            .sum::<i64>(),
        10
    );

    assert_eq!(repo.list_albums(Some(large_wl.id)).unwrap().len(), 20);
    assert_eq!(repo.list_artists(Some(large_wl.id)).unwrap().len(), 10);
    assert_eq!(repo.overview(Some(large_wl.id)).unwrap().total_tracks, 60);
    assert_eq!(repo.view_counts(Some(large_wl.id)).unwrap().all, 60);
    assert_eq!(
        repo.list_field_values(ListField::Format, Some(large_wl.id))
            .unwrap()
            .iter()
            .map(|v| v.count)
            .sum::<i64>(),
        60
    );
}

#[test]
fn parse_tags_matches_serde_json_across_edge_cases() {
    for raw in [
        "",
        "{}",
        " { } ",
        r#"{"TITLE":["Symphony No. 9"],"GENRE":["Classical","Orchestral"]}"#,
        r#"{ "EMPTY" : [ ] , "UNICODE" : [ "日本語 🎵", "العربية" ] }"#,
        r#"{"ESCAPED":["a\"b\\c\nd\u0041"]}"#,
        r#"{"DUP":["first"],"DUP":["second"]}"#,
        r#"{"TRAIL":["x"]} extra"#,
        "\x0c{\"FF\":[\"a\"]}",
        "{\"FF\":\x0c[\"a\"]}",
        r#"{"CTRL":["bad"#,
        "not json",
    ] {
        let expected: BTreeMap<String, Vec<String>> = serde_json::from_str(raw).unwrap_or_default();
        assert_eq!(crate::library_repo::parse_tags(raw), expected, "raw={raw}");
    }
}

#[test]
fn data_revision_advances_on_dml_and_ddl_not_reads() {
    let db = LibraryDatabase::open_in_memory().unwrap();
    let r0 = db.data_revision();
    // Pure reads via `with_read` and `with_conn` do not bump revision.
    let _: i64 = db
        .with_read(|c| Ok(c.query_row("SELECT 1", (), |r| r.get(0))?))
        .unwrap();
    let _: i64 = db
        .with_conn(|c| Ok(c.query_row("SELECT 1", (), |r| r.get(0))?))
        .unwrap();
    assert_eq!(db.data_revision(), r0);

    // DDL (`ALTER TABLE`) must advance `data_revision()` even though `total_changes()` stays constant.
    db.with_conn(|c| {
        c.execute_batch("ALTER TABLE settings RENAME TO settings_ddl_test")?;
        Ok(())
    })
    .unwrap();
    let r1 = db.data_revision();
    assert!(r1 > r0, "DDL rename must advance data_revision");

    db.with_conn(|c| {
        c.execute_batch("ALTER TABLE settings_ddl_test RENAME TO settings")?;
        Ok(())
    })
    .unwrap();
    let r2 = db.data_revision();
    assert!(r2 > r1, "DDL restore must advance data_revision");

    // DML advances `data_revision()`.
    let repo = LibraryRepository::new(db.clone());
    repo.set_setting("rev_test", "\"ok\"").unwrap();
    assert!(
        db.data_revision() > r2,
        "DML write must advance data_revision"
    );
}

#[test]
fn reorder_worklist_tracks_handles_unknowns_duplicates_and_suffix_cross_references() {
    let (_db, repo) = repo();
    let tracks: Vec<NewTrack> = (1..=4)
        .map(|i| track(&format!("/lib/r{i}.flac"), &format!("file:/lib/r{i}.flac")))
        .collect();
    let report = repo.upsert_tracks(&tracks).unwrap();
    let ids: Vec<i64> = tracks
        .iter()
        .map(|t| report.track_ids_by_key[&t.track_key])
        .collect();
    let wl = repo.create_worklist("Adversarial Reorder", None).unwrap();
    repo.add_tracks_to_worklist(wl.id, &ids).unwrap();

    // Case 1: unknown ID with matching length and matching last element (`ids[3]` must move to pos 2).
    repo.reorder_worklist_tracks(wl.id, &[ids[0], 999_999, ids[1], ids[3]])
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(wl.id).unwrap(),
        vec![ids[0], ids[1], ids[3], ids[2]]
    );

    // Reset to dense [0, 1, 2, 3].
    repo.reorder_worklist_tracks(wl.id, &ids).unwrap();

    // Case 2: duplicate prefix ID with matching length and matching last element.
    repo.reorder_worklist_tracks(wl.id, &[ids[0], ids[0], ids[1], ids[3]])
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(wl.id).unwrap(),
        vec![ids[0], ids[1], ids[3], ids[2]]
    );

    // Reset to dense [0, 1, 2, 3].
    repo.reorder_worklist_tracks(wl.id, &ids).unwrap();

    // Case 3: suffix ID (`ids[3]`) appears early AND again at the end.
    repo.reorder_worklist_tracks(wl.id, &[ids[0], ids[3], ids[1], ids[3]])
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(wl.id).unwrap(),
        vec![ids[0], ids[3], ids[1], ids[2]]
    );

    // Case 4: valid local swap (fast suffix path).
    repo.reorder_worklist_tracks(wl.id, &ids).unwrap();
    repo.reorder_worklist_tracks(wl.id, &[ids[0], ids[2], ids[1], ids[3]])
        .unwrap();
    assert_eq!(
        repo.worklist_track_ids(wl.id).unwrap(),
        vec![ids[0], ids[2], ids[1], ids[3]]
    );
}

#[test]
fn cue_track_presence_and_key_or_embedded_removals_are_scoped_and_chunked() {
    let (db, repo) = repo();
    assert!(!repo.has_cue_tracks().unwrap());

    let standalone = track("/lib/album.flac", "file:/lib/album.flac");
    repo.upsert_tracks(std::slice::from_ref(&standalone))
        .unwrap();
    assert!(!repo.has_cue_tracks().unwrap());

    let mut embedded_1 = track("/lib/album.flac", "cue:/lib/album.flac#1");
    embedded_1.cue_path = Some("/lib/album.flac".to_owned());
    embedded_1.cue_track_no = Some(1);
    let mut embedded_2 = track("/lib/album.flac", "cue:/lib/album.flac#2");
    embedded_2.cue_path = Some("/lib/album.flac".to_owned());
    embedded_2.cue_track_no = Some(2);
    let mut external = track("/lib/album.flac", "cue:/lib/album.cue#1");
    external.cue_path = Some("/lib/album.cue".to_owned());
    external.cue_track_no = Some(1);

    repo.upsert_tracks(&[embedded_1.clone(), embedded_2.clone(), external.clone()])
        .unwrap();
    assert!(repo.has_cue_tracks().unwrap());
    assert_eq!(
        repo.list_embedded_cue_track_keys("/lib/album.flac")
            .unwrap(),
        vec![
            "cue:/lib/album.flac#1".to_owned(),
            "cue:/lib/album.flac#2".to_owned()
        ]
    );

    // Removing embedded CUE tracks for `/lib/album.flac` leaves standalone and external `.cue` rows intact.
    assert_eq!(
        repo.remove_embedded_cue_tracks_for_path("/lib/album.flac")
            .unwrap(),
        2
    );
    assert!(
        repo.list_embedded_cue_track_keys("/lib/album.flac")
            .unwrap()
            .is_empty()
    );
    assert!(repo.has_cue_tracks().unwrap());
    assert_eq!(repo.view_counts(None).unwrap().all, 2);

    // Remove the external CUE row by key and confirm `has_cue_tracks` becomes false.
    assert_eq!(
        repo.remove_tracks_by_keys(&[external.track_key.clone()])
            .unwrap(),
        1
    );
    assert!(!repo.has_cue_tracks().unwrap());
    assert_eq!(repo.remove_tracks_by_keys(&[]).unwrap(), 0);

    // Chunked (>400) key deletion and atomic rollback on failure.
    let batch: Vec<NewTrack> = (0..450)
        .map(|i| {
            let path = format!("/chunk/t_{i:03}.flac");
            track(&path, &format!("file:{path}"))
        })
        .collect();
    repo.upsert_tracks(&batch).unwrap();
    db.with_conn(|conn| {
        conn.execute_batch(
            "CREATE TRIGGER reject_chunk_delete BEFORE DELETE ON tracks
             WHEN OLD.track_key = 'file:/chunk/t_425.flac'
             BEGIN SELECT RAISE(ABORT, 'chunk delete rejected'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    let keys: Vec<String> = batch.iter().map(|t| t.track_key.clone()).collect();
    assert!(repo.remove_tracks_by_keys(&keys).is_err());
    // Because the transaction rolled back, the first chunk (`t_000`) must still exist.
    assert_eq!(repo.view_counts(None).unwrap().all, 451);

    // Deleting keys without triggering the abort removes all non-protected rows across chunks.
    let safe_keys: Vec<String> = keys
        .into_iter()
        .filter(|k| k != "file:/chunk/t_425.flac")
        .collect();
    assert_eq!(repo.remove_tracks_by_keys(&safe_keys).unwrap(), 449);
    assert_eq!(repo.view_counts(None).unwrap().all, 2);
}

#[test]
fn v7_watched_folder_worklists_and_column_preset_cascades() {
    let (db, repo) = repo();
    let presets = crate::ColumnPresetsService::new(db.clone());
    let initial_presets = presets.list_presets().unwrap();
    assert_eq!(initial_presets.len(), 1);
    assert!(initial_presets[0].is_default);
    assert_eq!(
        initial_presets[0].width_mode,
        rv_core::ColumnWidthMode::Adaptive
    );

    // Create a custom preset and make it default.
    let second = presets
        .create_preset(&rv_core::CreateColumnPresetParams {
            name: "Classical".to_owned(),
            columns: vec![ColumnId::Title, ColumnId::Artist, ColumnId::Format],
            width_mode: rv_core::ColumnWidthMode::Fixed,
            set_as_default: true,
        })
        .unwrap();
    assert!(second.is_default);
    let after_create = presets.list_presets().unwrap();
    assert_eq!(after_create[0].id, second.id);
    assert!(after_create[0].is_default);
    assert!(!after_create[1].is_default);

    // Insert tracks inside and outside `/music/jazz`.
    repo.upsert_tracks(&[
        track("/music/jazz/a.flac", "file:/music/jazz/a.flac"),
        track("/music/jazz/sub/b.flac", "file:/music/jazz/sub/b.flac"),
        track("/music/rock/c.flac", "file:/music/rock/c.flac"),
    ])
    .unwrap();
    let all_tracks = repo.query_tracks(&LibraryQuery::default()).unwrap();
    let rock_id = all_tracks
        .rows
        .iter()
        .find(|t| t.path == "/music/rock/c.flac")
        .unwrap()
        .id;

    // Create a watched-folder worklist: auto-populates `/music/jazz/*` and blocks manual add/remove.
    let watched = repo
        .create_watched_worklist("Jazz", "/music/jazz", None)
        .unwrap();
    assert_eq!(watched.kind, rv_core::WorklistMode::WatchedFolder);
    assert_eq!(watched.watched_root_path.as_deref(), Some("/music/jazz"));
    assert_eq!(watched.track_count, 2);
    assert_eq!(
        repo.add_tracks_to_worklist(watched.id, &[rock_id])
            .expect_err("watched-folder rejects manual add")
            .code,
        DatabaseErrorCode::Constraint
    );
    assert_eq!(
        repo.remove_tracks_from_worklist(watched.id, &[rock_id])
            .expect_err("watched-folder rejects manual remove")
            .code,
        DatabaseErrorCode::Constraint
    );

    // Attach a per-worklist column override and confirm deleting the worklist cascades it away.
    let ov = presets
        .set_worklist_override(&rv_core::SetWorklistColumnsParams {
            worklist_id: watched.id,
            preset_id: None,
            columns: vec![ColumnId::Title, ColumnId::Duration],
            width_mode: rv_core::ColumnWidthMode::Fixed,
        })
        .unwrap();
    assert_eq!(ov.columns, vec![ColumnId::Title, ColumnId::Duration]);
    repo.delete_worklist(watched.id).unwrap();
    assert!(presets.get_worklist_override(watched.id).unwrap().is_none());
}
