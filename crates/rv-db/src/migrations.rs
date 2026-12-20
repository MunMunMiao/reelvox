//! Schema migrations. Statement order matches `electron/backend/db/migrations.ts`.
//! `foreign_keys` is toggled outside the rebuild transaction; SQLite ignores that
//! pragma while a transaction is open.

use crate::schema::{DatabaseError, DbResult, now_iso};
use rusqlite::{Connection, OptionalExtension};

pub const DEFAULT_WORKLIST_NAME: &str = "Default List";

macro_rules! tracks_columns_sql {
    () => {
        r#"
  "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
  "path" TEXT NOT NULL,
  "track_key" TEXT NOT NULL UNIQUE,
  "cue_path" TEXT,
  "cue_track_no" INTEGER,
  "cue_start_ms" INTEGER,
  "cue_end_ms" INTEGER,
  "size" INTEGER NOT NULL,
  "mtime" INTEGER NOT NULL,
  "container" TEXT NOT NULL,
  "codec" TEXT NOT NULL,
  "duration_ms" INTEGER NOT NULL,
  "bitrate" INTEGER,
  "sample_rate" INTEGER,
  "channels" INTEGER,
  "bit_depth" INTEGER,
  "title" TEXT,
  "artist" TEXT,
  "album" TEXT,
  "album_artist" TEXT,
  "artist_key" TEXT,
  "artist_spelling" TEXT,
  "artist_spelling_fold" TEXT,
  "album_fold" TEXT,
  "group_artist_fold" TEXT,
  "album_key" TEXT,
  "album_id" TEXT,
  "artist_id" TEXT,
  "genre" TEXT,
  "year" INTEGER,
  "track_no" INTEGER,
  "track_total" INTEGER,
  "disc_no" INTEGER,
  "disc_total" INTEGER,
  "comment" TEXT,
  "has_cover" INTEGER NOT NULL DEFAULT 0,
  "cover_hash" TEXT,
  "tags" TEXT NOT NULL DEFAULT '{}',
  "writable" INTEGER NOT NULL DEFAULT 1,
  "missing" INTEGER NOT NULL DEFAULT 0,
  "scan_error" TEXT,
  "added_at" TEXT NOT NULL,
  "updated_at" TEXT NOT NULL
"#
    };
}

const CREATE_TRACKS_COLUMNS_SQL: &str = tracks_columns_sql!();

const CREATE_TRACKS_DDL: &str = concat!(
    r#"CREATE TABLE IF NOT EXISTS "tracks" ("#,
    tracks_columns_sql!(),
    ")"
);

const NEW_TRACK_COLUMNS: &str =
    "track_key cue_path cue_track_no cue_start_ms cue_end_ms cover_hash";
const KNOWN_TRACK_COLUMNS: &str = concat!(
    "id path track_key cue_path cue_track_no cue_start_ms cue_end_ms size mtime container codec ",
    "duration_ms bitrate sample_rate channels bit_depth title artist album album_artist artist_key ",
    "artist_spelling artist_spelling_fold album_fold group_artist_fold album_key album_id ",
    "artist_id genre year track_no track_total disc_no disc_total comment has_cover cover_hash ",
    "tags writable missing scan_error added_at updated_at"
);

pub const CORE_TABLES_DDL: &[&str] = &[
    CREATE_TRACKS_DDL,
    r#"CREATE TABLE IF NOT EXISTS "worklists" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "name" TEXT NOT NULL,
    "position" INTEGER NOT NULL,
    "is_default" INTEGER NOT NULL DEFAULT 0,
    "kind" TEXT NOT NULL DEFAULT 'custom',
    "watched_root_path" TEXT,
    "created_at" TEXT NOT NULL,
    "updated_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "column_presets" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "name" TEXT NOT NULL UNIQUE,
    "is_default" INTEGER NOT NULL DEFAULT 0,
    "columns_json" TEXT NOT NULL,
    "width_mode" TEXT NOT NULL DEFAULT 'adaptive',
    "created_at" TEXT NOT NULL,
    "updated_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "worklist_column_overrides" (
    "worklist_id" INTEGER PRIMARY KEY NOT NULL REFERENCES "worklists"("id") ON DELETE CASCADE,
    "preset_id" INTEGER REFERENCES "column_presets"("id") ON DELETE SET NULL,
    "columns_json" TEXT NOT NULL,
    "width_mode" TEXT NOT NULL DEFAULT 'adaptive',
    "updated_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "worklist_tracks" (
    "worklist_id" INTEGER NOT NULL REFERENCES "worklists"("id") ON DELETE CASCADE,
    "track_id" INTEGER NOT NULL REFERENCES "tracks"("id") ON DELETE CASCADE,
    "position" INTEGER NOT NULL,
    "added_at" TEXT NOT NULL,
    PRIMARY KEY ("worklist_id", "track_id")
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "library_roots" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "path" TEXT NOT NULL UNIQUE,
    "added_at" TEXT NOT NULL,
    "last_scan_at" TEXT
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "settings" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "key" TEXT NOT NULL UNIQUE,
    "value" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "providers" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "kind" TEXT NOT NULL,
    "name" TEXT NOT NULL UNIQUE,
    "api_url" TEXT,
    "models_url" TEXT,
    "openai_api_mode" TEXT NOT NULL DEFAULT 'responses',
    "options" TEXT NOT NULL DEFAULT '{}',
    "created_at" TEXT,
    "enabled" INTEGER NOT NULL DEFAULT 1
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "provider_models" (
    "provider_id" INTEGER NOT NULL REFERENCES "providers"("id") ON DELETE CASCADE,
    "model_id" TEXT NOT NULL,
    "display_name" TEXT,
    "source" TEXT NOT NULL DEFAULT 'auto-fetched',
    "reasoning_efforts_json" TEXT NOT NULL DEFAULT '[]',
    "enabled" INTEGER NOT NULL DEFAULT 1,
    "position" INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY ("provider_id", "model_id")
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "skills" (
    "name" TEXT PRIMARY KEY NOT NULL,
    "source" TEXT NOT NULL CHECK ("source" IN ('user', 'remote')),
    "display_name" TEXT,
    "description" TEXT NOT NULL,
    "allowed_tools_json" TEXT NOT NULL DEFAULT '[]',
    "extra_frontmatter_json" TEXT,
    "markdown_body" TEXT NOT NULL,
    "enabled" INTEGER NOT NULL DEFAULT 1,
    "remote_url" TEXT,
    "refresh_schedule" TEXT,
    "etag" TEXT,
    "last_synced_at" TEXT,
    "last_error" TEXT,
    "updated_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "skill_resources" (
    "skill_name" TEXT NOT NULL REFERENCES "skills"("name") ON DELETE CASCADE,
    "rel_path" TEXT NOT NULL,
    "content" BLOB NOT NULL,
    PRIMARY KEY ("skill_name", "rel_path")
  )"#,
    // `provider_id` is an intentional soft historical reference (no FK): deleting a provider keeps
    // past conversations readable and falls back to the current default provider in `rv-ai`.
    r#"CREATE TABLE IF NOT EXISTS "conversations" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "provider_id" INTEGER NOT NULL,
    "model" TEXT NOT NULL,
    "title" TEXT,
    "worklist_id" INTEGER REFERENCES "worklists"("id") ON DELETE SET NULL,
    "created_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "messages" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "conversation_id" INTEGER NOT NULL REFERENCES "conversations"("id") ON DELETE CASCADE,
    "role" TEXT NOT NULL,
    "message" TEXT NOT NULL,
    "created_at" TEXT NOT NULL
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "edit_batches" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "source" TEXT NOT NULL,
    "summary" TEXT NOT NULL,
    "created_at" TEXT NOT NULL,
    "undone_at" TEXT
  )"#,
    // `batch_id` and `track_id` are intentional soft references (no FK): `edit_batches` is
    // append-only, and `edit_items` retains undo/diff history even after `remove_tracks` without
    // cascading deletes that would orphan `undo-covers/*.bin` backups.
    r#"CREATE TABLE IF NOT EXISTS "edit_items" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "batch_id" INTEGER NOT NULL,
    "track_id" INTEGER NOT NULL,
    "before" TEXT NOT NULL,
    "after" TEXT NOT NULL,
    "before_cover_file" TEXT
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "mcp_servers" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "name" TEXT NOT NULL UNIQUE,
    "transport" TEXT NOT NULL,
    "command" TEXT,
    "args" TEXT NOT NULL DEFAULT '[]',
    "url" TEXT,
    "enabled" INTEGER NOT NULL DEFAULT 1,
    "tool_policy" TEXT NOT NULL DEFAULT '{}',
    "auth_kind" TEXT NOT NULL DEFAULT 'auto',
    "proxy_setting_json" TEXT NOT NULL DEFAULT '{"mode":"follow-global"}',
    "registration" TEXT NOT NULL DEFAULT 'dynamic',
    "client_id" TEXT,
    "cimd_url" TEXT,
    "allow_insecure_http" INTEGER NOT NULL DEFAULT 0,
    "secret_configured" INTEGER NOT NULL DEFAULT 0,
    "header_names" TEXT NOT NULL DEFAULT '[]'
  )"#,
    // Authoritative production DDL for `encrypted_secrets` (decision #28); mirrored by
    // `rv_secrets::ENCRYPTED_SECRETS_DDL` for standalone `rv-secrets` tests (parity-tested in `rv-app`).
    r#"CREATE TABLE IF NOT EXISTS "encrypted_secrets" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "namespace" TEXT NOT NULL,
    "secret_key" TEXT NOT NULL,
    "ciphertext" TEXT NOT NULL,
    "created_at" TEXT NOT NULL,
    "updated_at" TEXT NOT NULL,
    UNIQUE ("namespace", "secret_key")
  )"#,
    r#"CREATE TABLE IF NOT EXISTS "track_forensics" (
    "track_id" INTEGER PRIMARY KEY NOT NULL REFERENCES "tracks"("id") ON DELETE CASCADE,
    "file_size" INTEGER NOT NULL,
    "file_mtime" INTEGER NOT NULL,
    "verdict" TEXT NOT NULL,
    "confidence_percent" INTEGER NOT NULL,
    "container_bit_depth" INTEGER,
    "effective_bit_depth" INTEGER,
    "effective_bandwidth_hz" INTEGER NOT NULL,
    "official_dr" INTEGER,
    "integrated_lufs" REAL,
    "true_peak_dbtp" REAL NOT NULL,
    "clipped_samples" INTEGER NOT NULL DEFAULT 0,
    "md5_valid" INTEGER,
    "report_json" TEXT NOT NULL,
    "analyzed_at" TEXT NOT NULL
  )"#,
];

pub const FTS_SCHEMA: &[&str] = &[
    r#"CREATE VIRTUAL TABLE IF NOT EXISTS "tracks_fts" USING fts5(
    "title", "artist", "album", "album_artist", "genre", "path",
    content='tracks', content_rowid='id', tokenize='trigram'
  )"#,
    r#"CREATE TRIGGER IF NOT EXISTS "tracks_fts_ai" AFTER INSERT ON "tracks" BEGIN
    INSERT INTO "tracks_fts" ("rowid", "title", "artist", "album", "album_artist", "genre", "path")
    VALUES (new."id", new."title", new."artist", new."album", new."album_artist", new."genre", new."path");
  END"#,
    r#"CREATE TRIGGER IF NOT EXISTS "tracks_fts_ad" AFTER DELETE ON "tracks" BEGIN
    INSERT INTO "tracks_fts" ("tracks_fts", "rowid", "title", "artist", "album", "album_artist", "genre", "path")
    VALUES ('delete', old."id", old."title", old."artist", old."album", old."album_artist", old."genre", old."path");
  END"#,
    r#"CREATE TRIGGER IF NOT EXISTS "tracks_fts_au" AFTER UPDATE OF "id", "title", "artist", "album", "album_artist", "genre", "path" ON "tracks"
    WHEN old."id" IS NOT new."id"
      OR old."title" IS NOT new."title"
      OR old."artist" IS NOT new."artist"
      OR old."album" IS NOT new."album"
      OR old."album_artist" IS NOT new."album_artist"
      OR old."genre" IS NOT new."genre"
      OR old."path" IS NOT new."path"
    BEGIN
    INSERT INTO "tracks_fts" ("tracks_fts", "rowid", "title", "artist", "album", "album_artist", "genre", "path")
    VALUES ('delete', old."id", old."title", old."artist", old."album", old."album_artist", old."genre", old."path");
    INSERT INTO "tracks_fts" ("rowid", "title", "artist", "album", "album_artist", "genre", "path")
    VALUES (new."id", new."title", new."artist", new."album", new."album_artist", new."genre", new."path");
  END"#,
];

pub const LIBRARY_INDEXES_DDL: &[&str] = &[
    r#"CREATE INDEX IF NOT EXISTS "tracks_artist_idx" ON "tracks" ("artist")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_missing_idx" ON "tracks" ("missing")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_added_at_idx" ON "tracks" ("added_at")"#,
    // Covers membership lookups by track (`worklist_membership_counts`, the context menu,
    // `ON DELETE CASCADE` from `tracks`) without visiting the table.
    r#"CREATE INDEX IF NOT EXISTS "worklist_tracks_track_worklist" ON "worklist_tracks" ("track_id", "worklist_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "conversations_worklist_id_idx" ON "conversations" ("worklist_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "messages_conversation_id_idx" ON "messages" ("conversation_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_contract_order" ON "tracks" ("artist", "album", "disc_no", "track_no", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "worklist_tracks_worklist_position" ON "worklist_tracks" ("worklist_id", "position", "track_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_title_id" ON "tracks" ("title", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_title_desc_id" ON "tracks" ("title" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_artist_desc_id" ON "tracks" ("artist" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_album_artist_id" ON "tracks" ("album_artist", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_album_artist_desc_id" ON "tracks" ("album_artist" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_year_desc_id" ON "tracks" ("year" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_year_id" ON "tracks" ("year", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_duration_id" ON "tracks" ("duration_ms", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_duration_desc_id" ON "tracks" ("duration_ms" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_added_desc_id" ON "tracks" ("added_at" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_path_id" ON "tracks" ("path", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_path_desc_id" ON "tracks" ("path" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_container_path_id" ON "tracks" ("container", "path", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_container_desc_id" ON "tracks" ("container" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_album_id" ON "tracks" ("album", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_album_desc_id" ON "tracks" ("album" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_genre_idx" ON "tracks" ("genre")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_album_group_cover" ON "tracks" (
    COALESCE("album_artist", "artist", ''), "album", "year", "has_cover", "duration_ms", "added_at", "album_artist", "artist"
  ) WHERE "album" IS NOT NULL AND "album" != ''"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_artist_group_cover" ON "tracks" (
    "artist", "artist_key", "album_key"
  ) WHERE "artist" IS NOT NULL AND "artist" != ''"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_id_facet_cover" ON "tracks" (
    "id", "album", "album_artist", "artist", "artist_key", "album_key",
    "year", "has_cover", "duration_ms", "added_at", "missing", "scan_error",
    "size", "title", "genre", "track_no", "container"
  )"#,
    r#"CREATE INDEX IF NOT EXISTS "edit_items_batch_id_idx" ON "edit_items" ("batch_id", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "edit_items_track_id_idx" ON "edit_items" ("track_id")"#,
    // v4: single-column table sorts the UI offers, each with the `id` tie-breaker the query
    // appends, so a full table fetch or deep page never sorts in a temporary B-tree.
    r#"CREATE INDEX IF NOT EXISTS "tracks_container_id" ON "tracks" ("container", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_disc_no_id" ON "tracks" ("disc_no", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_disc_no_desc_id" ON "tracks" ("disc_no" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_track_no_id" ON "tracks" ("track_no", "id")"#,
    r#"CREATE INDEX IF NOT EXISTS "tracks_track_no_desc_id" ON "tracks" ("track_no" DESC, "id" ASC)"#,
    r#"CREATE INDEX IF NOT EXISTS "idx_track_forensics_verdict" ON "track_forensics"("verdict")"#,
];

/// Prebuilt batched `(drop_sql, create_sql)` for every non-unique secondary index on `"tracks"`.
pub(crate) fn tracks_secondary_index_batches() -> (&'static str, &'static str) {
    static BATCHES: std::sync::LazyLock<(String, String)> = std::sync::LazyLock::new(|| {
        let mut drop_sql = String::new();
        let mut create_sql = String::new();
        for ddl in LIBRARY_INDEXES_DDL {
            if !ddl.contains(r#"ON "tracks""#) {
                continue;
            }
            if let Some(after_prefix) = ddl.strip_prefix(r#"CREATE INDEX IF NOT EXISTS ""#)
                && let Some(end) = after_prefix.find('"')
            {
                let name = &after_prefix[..end];
                drop_sql.push_str(r#"DROP INDEX IF EXISTS ""#);
                drop_sql.push_str(name);
                drop_sql.push_str("\";\n");
                create_sql.push_str(ddl);
                create_sql.push_str(";\n");
            }
        }
        (drop_sql, create_sql)
    });
    (&BATCHES.0, &BATCHES.1)
}

/// Indexes earlier schema versions created that later versions drop:
/// - v4: `tracks_album_idx` (prefix of `tracks_album_id`) and `worklist_tracks_track_id_idx`
///   (prefix of `worklist_tracks_track_worklist`).
/// - v5: `tracks_artist_key_idx`, `tracks_artist_id`, `tracks_artist_fields`,
///   `tracks_album_key_page` (zero query callers), and `tracks_summary_cover` (superseded by
///   `tracks_id_facet_cover` + `tracks_container_id`).
pub const DROPPED_INDEXES: &[&str] = &[
    "tracks_album_idx",
    "worklist_tracks_track_id_idx",
    "tracks_artist_key_idx",
    "tracks_artist_id",
    "tracks_artist_fields",
    "tracks_album_key_page",
    "tracks_summary_cover",
];

pub fn table_exists(conn: &Connection, name: &str) -> DbResult<bool> {
    let found: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

fn exec(conn: &Connection, sql: &str) -> DbResult<()> {
    conn.execute_batch(sql)?;
    Ok(())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn get_table_columns(conn: &Connection, table: &str) -> DbResult<Vec<String>> {
    let sql = format!("PRAGMA table_info({})", quote_ident(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map((), |row| row.get::<_, String>(1))?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row?);
    }
    Ok(columns)
}

fn set_foreign_keys(conn: &Connection, enabled: bool) -> DbResult<()> {
    conn.pragma_update(None, "foreign_keys", if enabled { "ON" } else { "OFF" })?;
    Ok(())
}

fn run_with_foreign_keys_off(
    conn: &mut Connection,
    action: impl FnOnce(&rusqlite::Transaction<'_>) -> DbResult<()>,
) -> DbResult<()> {
    set_foreign_keys(conn, false)?;
    let result = (|| {
        let tx = conn.transaction()?;
        action(&tx)?;
        tx.commit()?;
        Ok(())
    })();
    let restored = set_foreign_keys(conn, true);
    match (result, restored) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
    }
}

fn rebuild_legacy_tracks(conn: &mut Connection, old_cols: &[String]) -> DbResult<()> {
    let had_fts = table_exists(conn, "tracks_fts")?;
    let copied: Vec<&str> = old_cols
        .iter()
        .map(String::as_str)
        .filter(|name| {
            !NEW_TRACK_COLUMNS
                .split_ascii_whitespace()
                .any(|c| c == *name)
                && KNOWN_TRACK_COLUMNS
                    .split_ascii_whitespace()
                    .any(|c| c == *name)
        })
        .collect();
    if !copied.contains(&"id") || !copied.contains(&"path") {
        return Err(DatabaseError::invalid_input(
            "legacy tracks table is missing required id or path column",
        ));
    }
    let quoted = copied
        .iter()
        .map(|col| quote_ident(col))
        .collect::<Vec<_>>()
        .join(", ");
    let insert_sql = format!(
        r#"INSERT INTO "tracks_new" ({quoted}, "track_key") SELECT {quoted}, 'file:' || "path" FROM "tracks""#
    );
    let create_sql = format!(r#"CREATE TABLE "tracks_new" ({CREATE_TRACKS_COLUMNS_SQL})"#);
    run_with_foreign_keys_off(conn, |tx| {
        exec(tx, r#"DROP TRIGGER IF EXISTS "tracks_fts_ai""#)?;
        exec(tx, r#"DROP TRIGGER IF EXISTS "tracks_fts_ad""#)?;
        exec(tx, r#"DROP TRIGGER IF EXISTS "tracks_fts_au""#)?;
        exec(tx, r#"DROP TABLE IF EXISTS "tracks_new""#)?;
        exec(tx, &create_sql)?;
        exec(tx, &insert_sql)?;
        exec(tx, r#"DROP TABLE "tracks""#)?;
        exec(tx, r#"ALTER TABLE "tracks_new" RENAME TO "tracks""#)?;
        if had_fts {
            for stmt in FTS_SCHEMA.iter().skip(1) {
                exec(tx, stmt)?;
            }
        }
        Ok(())
    })
}

/// v7 added dual-mode `worklists` (`kind`, `watched_root_path`), `column_presets`,
/// `worklist_column_overrides`, 3-protocol `providers` + `provider_models`, SQLite `skills` +
/// `skill_resources`, and `mcp_servers.proxy_setting_json`.
pub const CURRENT_SCHEMA_VERSION: i32 = 7;

fn ensure_missing_columns(
    conn: &Connection,
    table: &str,
    existing_cols: &[String],
    columns: &[&str],
    definition_sql: &str,
) -> DbResult<()> {
    let quoted_table = quote_ident(table);
    for &column in columns {
        if !existing_cols.iter().any(|name| name == column) {
            let sql = format!(
                "ALTER TABLE {quoted_table} ADD COLUMN {} {definition_sql}",
                quote_ident(column)
            );
            exec(conn, &sql)?;
        }
    }
    Ok(())
}

fn foreign_key_matches(
    conn: &Connection,
    table: &str,
    ref_table: &str,
    on_delete: &str,
) -> DbResult<bool> {
    let sql = format!("PRAGMA foreign_key_list({})", quote_ident(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map((), |row| {
        Ok((
            row.get::<_, String>("table")?,
            row.get::<_, String>("on_delete")?,
        ))
    })?;
    for row in rows {
        let (fk_table, fk_on_delete) = row?;
        if fk_table == ref_table && fk_on_delete.eq_ignore_ascii_case(on_delete) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn swap_rebuilt_table(
    conn: &mut Connection,
    table: &str,
    create_new_sql: &str,
    copy_rows: impl FnOnce(&rusqlite::Transaction<'_>) -> DbResult<()>,
) -> DbResult<()> {
    let new_table = format!("{table}_new");
    run_with_foreign_keys_off(conn, |tx| {
        exec(
            tx,
            &format!("DROP TABLE IF EXISTS {}", quote_ident(&new_table)),
        )?;
        exec(tx, create_new_sql)?;
        copy_rows(tx)?;
        exec(tx, &format!("DROP TABLE {}", quote_ident(table)))?;
        exec(
            tx,
            &format!(
                "ALTER TABLE {} RENAME TO {}",
                quote_ident(&new_table),
                quote_ident(table)
            ),
        )
    })
}

fn rebuild_legacy_conversations_if_needed(conn: &mut Connection) -> DbResult<()> {
    if foreign_key_matches(conn, "conversations", "worklists", "SET NULL")? {
        return Ok(());
    }
    swap_rebuilt_table(
        conn,
        "conversations",
        r#"CREATE TABLE "conversations_new" (
          "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, "provider_id" INTEGER NOT NULL,
          "model" TEXT NOT NULL, "title" TEXT,
          "worklist_id" INTEGER REFERENCES "worklists"("id") ON DELETE SET NULL,
          "created_at" TEXT NOT NULL
        )"#,
        |tx| {
            let wl = if get_table_columns(tx, "conversations")?
                .iter()
                .any(|n| n == "worklist_id")
            {
                r#""worklist_id""#
            } else {
                "NULL"
            };
            exec(
                tx,
                &format!(
                    r#"INSERT INTO "conversations_new" ("id", "provider_id", "model", "title", "worklist_id", "created_at")
                       SELECT "id", "provider_id", "model", "title", {wl}, "created_at" FROM "conversations""#
                ),
            )
        },
    )
}

fn rebuild_legacy_messages_if_needed(conn: &mut Connection) -> DbResult<()> {
    if foreign_key_matches(conn, "messages", "conversations", "CASCADE")? {
        return Ok(());
    }
    swap_rebuilt_table(
        conn,
        "messages",
        r#"CREATE TABLE "messages_new" (
          "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
          "conversation_id" INTEGER NOT NULL REFERENCES "conversations"("id") ON DELETE CASCADE,
          "role" TEXT NOT NULL, "message" TEXT NOT NULL, "created_at" TEXT NOT NULL
        )"#,
        |tx| {
            exec(
                tx,
                r#"INSERT INTO "messages_new" ("id", "conversation_id", "role", "message", "created_at")
                   SELECT "m"."id", "m"."conversation_id", "m"."role", "m"."message", "m"."created_at"
                   FROM "messages" "m"
                   WHERE EXISTS (SELECT 1 FROM "conversations" "c" WHERE "c"."id" = "m"."conversation_id")"#,
            )
        },
    )
}

fn upgrade_v7_tables_if_needed(conn: &mut Connection) -> DbResult<()> {
    // 1. Ensure `worklists` has `kind` and `watched_root_path`.
    let wl_cols = get_table_columns(conn, "worklists")?;
    ensure_missing_columns(
        conn,
        "worklists",
        &wl_cols,
        &["kind"],
        "TEXT NOT NULL DEFAULT 'custom'",
    )?;
    ensure_missing_columns(conn, "worklists", &wl_cols, &["watched_root_path"], "TEXT")?;

    // 2. Migrate any legacy `library_roots` rows into `WatchedFolder` worklists so upgrades lose zero music roots.
    if table_exists(conn, "library_roots")? {
        let legacy_roots: Vec<String> = {
            let mut stmt = conn.prepare(
                r#"SELECT "path" FROM "library_roots" ORDER BY "added_at" ASC, "id" ASC"#,
            )?;
            let rows = stmt.query_map((), |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        if !legacy_roots.is_empty() {
            let now = now_iso();
            for root_path in legacy_roots {
                let already: Option<i64> = conn
                    .query_row(
                        r#"SELECT "id" FROM "worklists" WHERE "watched_root_path" = ?1 LIMIT 1"#,
                        [&root_path],
                        |r| r.get(0),
                    )
                    .optional()?;
                if already.is_none() {
                    let basename = std::path::Path::new(&root_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&root_path);
                    let max_pos: Option<i64> =
                        conn.query_row(r#"SELECT MAX("position") FROM "worklists""#, (), |r| {
                            r.get(0)
                        })?;
                    let next_pos = max_pos.unwrap_or(-1) + 1;
                    conn.execute(
                        r#"INSERT INTO "worklists" ("name", "position", "is_default", "kind", "watched_root_path", "created_at", "updated_at")
                           VALUES (?1, ?2, 0, 'watched-folder', ?3, ?4, ?5)"#,
                        rusqlite::params![basename, next_pos, root_path, now, now],
                    )?;
                    let wl_id = conn.last_insert_rowid();
                    let patterns = crate::identity::below_root_patterns(
                        &root_path,
                        cfg!(windows) || root_path.contains('\\'),
                    );
                    let slash_pat = patterns.first().map_or("", String::as_str);
                    let bslash_pat = patterns.get(1).map_or(slash_pat, String::as_str);
                    conn.execute(
                        r#"INSERT OR IGNORE INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
                           SELECT ?1, "id", ROW_NUMBER() OVER (ORDER BY "path" ASC, "id" ASC) - 1, ?2
                           FROM "tracks"
                           WHERE "path" = ?3 OR "path" LIKE ?4 ESCAPE '\' OR "path" LIKE ?5 ESCAPE '\'"#,
                        rusqlite::params![wl_id, now, root_path, slash_pat, bslash_pat],
                    )?;
                }
            }
            exec(conn, r#"DELETE FROM "library_roots""#)?;
        }
    }

    // 3. Upgrade legacy `providers` (`base_url` / `default_model` / `visible_models`) to v7 schema + `provider_models`.
    let prov_cols = get_table_columns(conn, "providers")?;
    if prov_cols.iter().any(|c| c == "base_url") {
        let mut legacy_models: Vec<(i64, rv_core::ProviderKind, Vec<String>)> = Vec::new();
        {
            let mut stmt = conn.prepare(
                r#"SELECT "id", "kind", "default_model", "visible_models" FROM "providers""#,
            )?;
            let rows = stmt.query_map((), |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2).unwrap_or_default(),
                    row.get::<_, String>(3).unwrap_or_default(),
                ))
            })?;
            for row in rows {
                let (id, kind_raw, def_model, vis_json) = row?;
                let kind = match kind_raw.as_str() {
                    "anthropic" => rv_core::ProviderKind::Anthropic,
                    "google" | "gemini" => rv_core::ProviderKind::Google,
                    _ => rv_core::ProviderKind::Openai,
                };
                let mut models: Vec<String> =
                    serde_json::from_str::<Vec<String>>(&vis_json).unwrap_or_default();
                if !def_model.trim().is_empty() && !models.contains(&def_model) {
                    models.insert(0, def_model);
                }
                legacy_models.push((id, kind, models));
            }
        }
        swap_rebuilt_table(
            conn,
            "providers",
            r#"CREATE TABLE "providers_new" (
              "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
              "kind" TEXT NOT NULL,
              "name" TEXT NOT NULL UNIQUE,
              "api_url" TEXT,
              "models_url" TEXT,
              "openai_api_mode" TEXT NOT NULL DEFAULT 'responses',
              "options" TEXT NOT NULL DEFAULT '{}',
              "created_at" TEXT,
              "enabled" INTEGER NOT NULL DEFAULT 1
            )"#,
            |tx| {
                exec(
                    tx,
                    r#"INSERT INTO "providers_new" ("id", "kind", "name", "api_url", "models_url", "openai_api_mode", "options", "created_at", "enabled")
                       SELECT "id",
                              CASE
                                WHEN "kind" IN ('gemini', 'google') THEN 'google'
                                WHEN "kind" = 'anthropic' THEN 'anthropic'
                                ELSE 'openai'
                              END,
                              "name",
                              CASE
                                WHEN TRIM("base_url") IN ('', 'https://api.anthropic.com', 'https://api.openai.com/v1', 'https://generativelanguage.googleapis.com')
                                  THEN NULL
                                ELSE TRIM("base_url")
                              END,
                              NULL,
                              CASE WHEN "kind" IN ('openai-compatible', 'ollama') THEN 'chat-completions' ELSE 'responses' END,
                              "options",
                              "created_at",
                              "enabled"
                       FROM "providers""#,
                )
            },
        )?;
        for (pid, kind, models) in legacy_models {
            for (pos, mid) in models.into_iter().enumerate() {
                let trimmed = mid.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let efforts = rv_core::resolve_supported_reasoning_efforts(kind, trimmed);
                let efforts_json = serde_json::to_string(efforts).unwrap_or_else(|_| "[]".into());
                conn.execute(
                    r#"INSERT OR IGNORE INTO "provider_models"
                       ("provider_id", "model_id", "display_name", "source", "reasoning_efforts_json", "enabled", "position")
                       VALUES (?1, ?2, NULL, 'manual', ?3, 1, ?4)"#,
                    rusqlite::params![pid, trimmed, efforts_json, i64::try_from(pos).unwrap_or(0)],
                )?;
            }
        }
    }

    // 4. Ensure `mcp_servers` has `proxy_setting_json`.
    let mcp_cols = get_table_columns(conn, "mcp_servers")?;
    ensure_missing_columns(
        conn,
        "mcp_servers",
        &mcp_cols,
        &["proxy_setting_json"],
        r#"TEXT NOT NULL DEFAULT '{"mode":"follow-global"}'"#,
    )?;

    Ok(())
}

pub fn run_schema_migrations(conn: &mut Connection) -> DbResult<()> {
    let user_version: i32 = conn.query_row("PRAGMA user_version", (), |row| row.get(0))?;
    if user_version >= CURRENT_SCHEMA_VERSION {
        tracing::debug!(user_version, "schema already up to date");
        return Ok(());
    }
    tracing::debug!(user_version, "running schema migrations");
    if table_exists(conn, "tracks")? {
        let cols = get_table_columns(conn, "tracks")?;
        if !cols.iter().any(|name| name == "track_key") {
            rebuild_legacy_tracks(conn, &cols)?;
        } else {
            ensure_missing_columns(
                conn,
                "tracks",
                &cols,
                &[
                    "artist_key",
                    "artist_spelling",
                    "artist_spelling_fold",
                    "album_fold",
                    "group_artist_fold",
                    "album_key",
                    "album_id",
                    "artist_id",
                    "cover_hash",
                ],
                "TEXT",
            )?;
        }
    }

    if table_exists(conn, "edit_batches")? && table_exists(conn, "edit_items")? {
        exec(
            conn,
            r#"
      UPDATE "edit_batches"
      SET "source" = CASE
        WHEN (SELECT COUNT(*) FROM "edit_items" WHERE "edit_items"."batch_id" = "edit_batches"."id") > 1
          THEN 'ui_batch'
        ELSE 'ui_single'
      END
      WHERE "source" = 'ui'
    "#,
        )?;
    }

    for ddl in CORE_TABLES_DDL {
        exec(conn, ddl)?;
    }

    upgrade_v7_tables_if_needed(conn)?;
    rebuild_legacy_conversations_if_needed(conn)?;
    rebuild_legacy_messages_if_needed(conn)?;

    let had_fts = table_exists(conn, "tracks_fts")?;
    if had_fts {
        let au_sql: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND name = 'tracks_fts_au' LIMIT 1",
                (),
                |row| row.get(0),
            )
            .optional()?;
        if au_sql
            .as_deref()
            .is_some_and(|sql| !sql.contains("AFTER UPDATE OF"))
        {
            exec(conn, r#"DROP TRIGGER IF EXISTS "tracks_fts_au""#)?;
        }
    }
    for stmt in FTS_SCHEMA {
        exec(conn, stmt)?;
    }
    if !had_fts {
        exec(
            conn,
            r#"INSERT INTO "tracks_fts"("tracks_fts") VALUES('rebuild')"#,
        )?;
    }

    for index_sql in LIBRARY_INDEXES_DDL {
        exec(conn, index_sql)?;
    }
    for name in DROPPED_INDEXES {
        exec(conn, &format!("DROP INDEX IF EXISTS {}", quote_ident(name)))?;
    }
    conn.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
    Ok(())
}

pub fn ensure_default_worklist(conn: &mut Connection) -> DbResult<i64> {
    if let Some(id) = conn
        .query_row(
            r#"SELECT "id" FROM "worklists" WHERE "is_default" = 1 ORDER BY "position" ASC, "id" ASC LIMIT 1"#,
            (),
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    {
        return Ok(id);
    }

    let tx = conn.transaction()?;
    let existing: Option<i64> = tx
        .query_row(
            r#"SELECT "id" FROM "worklists" WHERE "is_default" = 1 ORDER BY "position" ASC, "id" ASC LIMIT 1"#,
            (),
            |row| row.get(0),
        )
        .optional()?;
    let default_id = if let Some(id) = existing {
        id
    } else {
        let first: Option<i64> = tx
            .query_row(
                r#"SELECT "id" FROM "worklists" ORDER BY "position" ASC, "id" ASC LIMIT 1"#,
                (),
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = first {
            id
        } else {
            let now = now_iso();
            tx.execute(
                r#"INSERT INTO "worklists" ("name", "position", "is_default", "created_at", "updated_at") VALUES (?1, 0, 1, ?2, ?3)"#,
                (DEFAULT_WORKLIST_NAME, &now, &now),
            )?;
            let id = tx.last_insert_rowid();
            let unlinked: i64 = tx.query_row(
                r#"SELECT COUNT(*) AS "cnt" FROM "tracks" WHERE NOT EXISTS (SELECT 1 FROM "worklist_tracks" "wt" WHERE "wt"."track_id" = "tracks"."id")"#,
                (),
                |row| row.get(0),
            )?;
            if unlinked > 0 {
                tx.execute(
                    r#"INSERT INTO "worklist_tracks" ("worklist_id", "track_id", "position", "added_at")
                       SELECT ?1, "tracks"."id", ROW_NUMBER() OVER (ORDER BY "tracks"."id" ASC) - 1, ?2
                       FROM "tracks"
                       WHERE NOT EXISTS (SELECT 1 FROM "worklist_tracks" "wt" WHERE "wt"."track_id" = "tracks"."id")
                       ORDER BY "tracks"."id" ASC"#,
                    (id, &now),
                )?;
            }
            id
        }
    };
    tx.commit()?;
    Ok(default_id)
}
