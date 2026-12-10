//! Not linked unless the `rig` `sqlite` feature is enabled.
//! The real `rig-sqlite` 0.47.2 crate pulls `rusqlite` 0.32, whose
//! `libsqlite3-sys` cannot share a process with `rusqlite` 0.43.
//!
//! Provides a zero-unsafe, `prepare_cached`, indexed SQLite session message
//! store compatible with `rusqlite` 0.43.

#![forbid(unsafe_code)]

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Result as SqlResult};

/// Compatibility marker. The Phase 0 workspace does not enable `rig`'s sqlite feature.
pub fn compat_marker() -> &'static str {
    "rig-sqlite-compat"
}

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS "rig_sessions" (
    "id" TEXT PRIMARY KEY NOT NULL,
    "updated_at" INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS "rig_session_messages" (
    "id" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    "session_id" TEXT NOT NULL REFERENCES "rig_sessions"("id") ON DELETE CASCADE,
    "seq" INTEGER NOT NULL,
    "role" TEXT NOT NULL,
    "payload_json" TEXT NOT NULL,
    UNIQUE ("session_id", "seq")
);
CREATE INDEX IF NOT EXISTS "rig_session_messages_lookup_idx"
    ON "rig_session_messages" ("session_id", "seq");
CREATE INDEX IF NOT EXISTS "rig_sessions_updated_at_idx"
    ON "rig_sessions" ("updated_at" DESC);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMessageRecord {
    pub role: String,
    pub payload_json: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionSyncStats {
    pub inserted: usize,
    pub updated: usize,
    pub deleted: usize,
    pub skipped_unchanged: usize,
}

/// High-throughput SQLite session store using `prepare_cached`, indexed session
/// lookups, batched transactions, and zero writes on read-only turns.
pub struct SqliteSessionStore {
    conn: Connection,
}

impl SqliteSessionStore {
    pub fn open(path: impl AsRef<Path>) -> SqlResult<Self> {
        let conn = Connection::open(path)?;
        Self::configure(conn, false)
    }

    pub fn open_in_memory() -> SqlResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::configure(conn, true)
    }

    fn configure(conn: Connection, is_memory: bool) -> SqlResult<Self> {
        if !is_memory {
            conn.pragma_update(None, "journal_mode", "WAL")?;
        }
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(Duration::from_millis(5_000))?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self { conn })
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn load_session(&self, session_id: &str) -> SqlResult<Vec<SessionMessageRecord>> {
        let mut stmt = self.conn.prepare_cached(
            r#"SELECT "role", "payload_json"
               FROM "rig_session_messages"
               WHERE "session_id" = ?1
               ORDER BY "seq" ASC"#,
        )?;
        let rows = stmt.query_map([session_id], |row| {
            Ok(SessionMessageRecord {
                role: row.get(0)?,
                payload_json: row.get(1)?,
            })
        })?;
        rows.collect()
    }

    pub fn message_count(&self, session_id: &str) -> SqlResult<i64> {
        let mut stmt = self.conn.prepare_cached(
            r#"SELECT COUNT("id") FROM "rig_session_messages" WHERE "session_id" = ?1"#,
        )?;
        stmt.query_row([session_id], |row| row.get(0))
    }

    pub fn session_exists(&self, session_id: &str) -> SqlResult<bool> {
        let mut stmt = self
            .conn
            .prepare_cached(r#"SELECT 1 FROM "rig_sessions" WHERE "id" = ?1 LIMIT 1"#)?;
        Ok(stmt
            .query_row([session_id], |row| row.get::<_, i64>(0))
            .optional()?
            .is_some())
    }

    /// Synchronizes `messages` in a single atomic `IMMEDIATE` transaction while
    /// skipping unchanged rows so read-only turns perform zero writes and
    /// concurrent WAL writers never hit `UNIQUE(session_id, seq)` races.
    pub fn sync_session(
        &mut self,
        session_id: &str,
        messages: &[SessionMessageRecord],
        now_epoch_ms: i64,
    ) -> SqlResult<SessionSyncStats> {
        let precheck = Self::read_indexed_rows(&self.conn, session_id)?;
        if Self::matches_target(&precheck, messages) && self.session_exists(session_id)? {
            return Ok(SessionSyncStats {
                skipped_unchanged: messages.len(),
                ..SessionSyncStats::default()
            });
        }

        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing = Self::read_indexed_rows(&tx, session_id)?;
        let session_present = {
            let mut stmt =
                tx.prepare_cached(r#"SELECT 1 FROM "rig_sessions" WHERE "id" = ?1 LIMIT 1"#)?;
            stmt.query_row([session_id], |row| row.get::<_, i64>(0))
                .optional()?
                .is_some()
        };
        if session_present && Self::matches_target(&existing, messages) {
            return Ok(SessionSyncStats {
                skipped_unchanged: messages.len(),
                ..SessionSyncStats::default()
            });
        }

        {
            let mut upsert_session = tx.prepare_cached(
                r#"INSERT INTO "rig_sessions" ("id", "updated_at") VALUES (?1, ?2)
                   ON CONFLICT("id") DO UPDATE SET "updated_at" = excluded."updated_at""#,
            )?;
            upsert_session.execute((session_id, now_epoch_ms))?;
        }

        let existing_by_seq: std::collections::BTreeMap<i64, (String, String)> = existing
            .into_iter()
            .map(|(seq, role, payload)| (seq, (role, payload)))
            .collect();

        let mut stats = SessionSyncStats::default();
        {
            let mut upsert_msg = tx.prepare_cached(
                r#"INSERT INTO "rig_session_messages" ("session_id", "seq", "role", "payload_json")
                   VALUES (?1, ?2, ?3, ?4)
                   ON CONFLICT("session_id", "seq") DO UPDATE SET
                       "role" = excluded."role",
                       "payload_json" = excluded."payload_json""#,
            )?;

            for (seq, message) in messages.iter().enumerate() {
                let seq_i64 = seq as i64;
                if let Some((prev_role, prev_payload)) = existing_by_seq.get(&seq_i64) {
                    if prev_role == &message.role && prev_payload == &message.payload_json {
                        stats.skipped_unchanged += 1;
                    } else {
                        upsert_msg.execute((
                            session_id,
                            seq_i64,
                            &message.role,
                            &message.payload_json,
                        ))?;
                        stats.updated += 1;
                    }
                } else {
                    upsert_msg.execute((
                        session_id,
                        seq_i64,
                        &message.role,
                        &message.payload_json,
                    ))?;
                    stats.inserted += 1;
                }
            }
        }

        let target_len = messages.len() as i64;
        let has_stale_rows = existing_by_seq
            .keys()
            .any(|&seq| seq < 0 || seq >= target_len);
        if has_stale_rows {
            let mut delete_stmt = tx.prepare_cached(
                r#"DELETE FROM "rig_session_messages"
                   WHERE "session_id" = ?1 AND ("seq" < 0 OR "seq" >= ?2)"#,
            )?;
            stats.deleted = delete_stmt.execute((session_id, target_len))?;
        }

        tx.commit()?;
        Ok(stats)
    }

    fn read_indexed_rows(
        conn: &Connection,
        session_id: &str,
    ) -> SqlResult<Vec<(i64, String, String)>> {
        let mut stmt = conn.prepare_cached(
            r#"SELECT "seq", "role", "payload_json"
               FROM "rig_session_messages"
               WHERE "session_id" = ?1
               ORDER BY "seq" ASC"#,
        )?;
        let rows = stmt.query_map([session_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect()
    }

    fn matches_target(
        existing: &[(i64, String, String)],
        messages: &[SessionMessageRecord],
    ) -> bool {
        existing.len() == messages.len()
            && existing
                .iter()
                .enumerate()
                .zip(messages)
                .all(|((idx, (seq, r, p)), m)| {
                    *seq == idx as i64 && r == &m.role && p == &m.payload_json
                })
    }

    pub fn delete_session(&mut self, session_id: &str) -> SqlResult<bool> {
        let mut stmt = self
            .conn
            .prepare_cached(r#"DELETE FROM "rig_sessions" WHERE "id" = ?1"#)?;
        Ok(stmt.execute([session_id])? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batched_sync_skips_readonly_turns_and_uses_index() {
        assert_eq!(compat_marker(), "rig-sqlite-compat");
        let mut store = SqliteSessionStore::open_in_memory().unwrap();
        let initial = vec![
            SessionMessageRecord {
                role: "user".into(),
                payload_json: r#"{"text":"你好"}"#.into(),
            },
            SessionMessageRecord {
                role: "assistant".into(),
                payload_json: r#"{"text":"您好"}"#.into(),
            },
        ];
        let first = store.sync_session("s1", &initial, 100).unwrap();
        assert_eq!(first.inserted, 2);
        assert_eq!(first.updated, 0);

        let readonly = store.sync_session("s1", &initial, 200).unwrap();
        assert_eq!(readonly.inserted, 0);
        assert_eq!(readonly.updated, 0);
        assert_eq!(readonly.deleted, 0);
        assert_eq!(readonly.skipped_unchanged, 2);

        let mut appended = initial.clone();
        appended.push(SessionMessageRecord {
            role: "user".into(),
            payload_json: r#"{"text":"follow-up"}"#.into(),
        });
        let delta = store.sync_session("s1", &appended, 300).unwrap();
        assert_eq!(delta.inserted, 1);
        assert_eq!(delta.skipped_unchanged, 2);
        assert_eq!(store.message_count("s1").unwrap(), 3);

        let truncated = store.sync_session("s1", &initial[..1], 400).unwrap();
        assert_eq!(truncated.deleted, 2);
        assert_eq!(store.load_session("s1").unwrap(), &initial[..1]);

        let plan: String = store
            .connection()
            .query_row(
                r#"EXPLAIN QUERY PLAN SELECT "role", "payload_json"
                   FROM "rig_session_messages"
                   WHERE "session_id" = 's1' ORDER BY "seq" ASC"#,
                [],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("rig_session_messages_lookup_idx") || plan.contains("INDEX"),
            "unexpected query plan: {plan}"
        );

        assert!(store.delete_session("s1").unwrap());
        assert_eq!(store.message_count("s1").unwrap(), 0);
    }

    #[test]
    fn concurrent_wal_writers_and_gapped_seq_sync_atomically() {
        let tmp_path = std::env::temp_dir().join(format!(
            "rig_sqlite_compat_wal_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        {
            let mut init = SqliteSessionStore::open(&tmp_path).unwrap();
            // Seed a gapped seq=5 row directly to verify atomic gap healing + stale cleanup:
            init.connection()
                .execute(
                    r#"INSERT INTO "rig_sessions" ("id", "updated_at") VALUES ('wal-s', 1)"#,
                    [],
                )
                .unwrap();
            init.connection()
                .execute(
                    r#"INSERT INTO "rig_session_messages" ("session_id", "seq", "role", "payload_json")
                       VALUES ('wal-s', 5, 'user', '{"text":"stale-gap"}')"#,
                    [],
                )
                .unwrap();
            let healed = init
                .sync_session(
                    "wal-s",
                    &[SessionMessageRecord {
                        role: "user".into(),
                        payload_json: r#"{"text":"seq0"}"#.into(),
                    }],
                    2,
                )
                .unwrap();
            assert_eq!(healed.inserted, 1);
            assert_eq!(healed.deleted, 1);
            assert_eq!(init.load_session("wal-s").unwrap().len(), 1);
        }

        std::thread::scope(|scope| {
            for worker in 0..4 {
                let path = tmp_path.clone();
                scope.spawn(move || {
                    let mut store = SqliteSessionStore::open(&path).unwrap();
                    for step in 1..=20 {
                        let len = (step % 5) + 1;
                        let msgs: Vec<SessionMessageRecord> = (0..len)
                            .map(|idx| SessionMessageRecord {
                                role: if idx % 2 == 0 {
                                    "user".into()
                                } else {
                                    "assistant".into()
                                },
                                payload_json: format!(r#"{{"w":{worker},"s":{step},"i":{idx}}}"#),
                            })
                            .collect();
                        store
                            .sync_session("wal-s", &msgs, (worker * 100 + step) as i64)
                            .unwrap();
                    }
                });
            }
        });

        let final_store = SqliteSessionStore::open(&tmp_path).unwrap();
        let rows = final_store.load_session("wal-s").unwrap();
        assert!(!rows.is_empty() && rows.len() <= 5);
        for suffix in ["", "-wal", "-shm"] {
            let mut p = tmp_path.as_os_str().to_owned();
            p.push(suffix);
            let _ = std::fs::remove_file(p);
        }
    }
}
