//! Conversation and message persistence.
//!
//! Rows live in the `conversations` / `messages` tables from `rv-db`.
//! Message JSON follows the TanStack `ModelMessage` shape stored by
//! `electron/backend/ai/chat-persistence.ts`.

use std::borrow::Cow;

use rv_core::{AgentMessageRow, AgentMessagesPage, ConversationSummary, CreateConversationInput};
use rv_db::{Connection, LibraryDatabase, OptionalExtension, shared_rows};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::compaction::{
    CHECKPOINT_NAMESPACE, ContextCheckpoint, TS_CHECKPOINT_NAMESPACE, TsCheckpoint,
};
use crate::error::{ServiceError, ServiceResult};

const META_PREFIX: &str = "__ai_meta__:";

pub(crate) const CANCELLED_TOOL_OUTPUT: &str = "[Tool execution cancelled before completion]";
pub(crate) const CANCELLED_TOOL_ERROR: &str = "Tool execution cancelled";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub role: String,
    #[serde(default)]
    pub content: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<StoredToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Vec<StoredThinking>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_order: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_conversation_change: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

impl StoredMessage {
    pub(crate) fn new(role: impl Into<String>, content: Value) -> Self {
        Self {
            role: role.into(),
            content,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: StoredFunction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredThinking {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
}

struct StoredRow {
    id: i64,
    role: String,
    message: String,
    created_at: String,
}

struct PreparedMessage<'a> {
    role: &'a str,
    id: Option<&'a str>,
    created_at: Option<&'a str>,
    serialized: String,
}

/// What one conversation stores, row by row, so a save can tell which messages changed
/// without reading the conversation back: each row's id, a SHA-256 of its role and JSON, and
/// the message id and `created_at` the update rule needs. About 100 bytes per message.
///
/// Built by [`ChatPersistence::load_stored_messages_logged`] and kept current by
/// [`ChatPersistence::save_stored_messages_logged`].
#[derive(Debug, Clone)]
pub struct MessageLog {
    conversation_id: i64,
    rows: Vec<LoggedRow>,
}

impl MessageLog {
    pub fn conversation_id(&self) -> i64 {
        self.conversation_id
    }

    /// Stored messages.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

#[derive(Debug, Clone)]
struct LoggedRow {
    id: i64,
    digest: [u8; 32],
    message_id: Option<String>,
    created_at: String,
}

enum SaveOutcome {
    Saved,
    /// Another writer changed the conversation's tail since the log was taken.
    Stale,
}

fn message_digest(role: &str, serialized: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(role.as_bytes());
    hasher.update([0]);
    hasher.update(serialized.as_bytes());
    hasher.finalize().into()
}

fn prepare_stored_message(message: &StoredMessage) -> ServiceResult<PreparedMessage<'_>> {
    // Serialize each StoredMessage once directly to JSON string (zero intermediate Value tree).
    let serialized = serde_json::to_string(message)
        .map_err(|error| ServiceError::invalid_arg(error.to_string()))?;
    Ok(PreparedMessage {
        role: message.role.as_str(),
        id: message.id.as_deref(),
        created_at: message.created_at.as_deref(),
        serialized,
    })
}

fn conversation_not_found(conversation_id: i64) -> ServiceError {
    ServiceError::not_found(format!("Conversation {conversation_id} not found"))
}

fn concurrent_write(conversation_id: i64) -> ServiceError {
    ServiceError::conflict(format!(
        "Conversation {conversation_id} changed while it was being saved"
    ))
}

#[derive(Debug, Clone)]
pub struct ChatPersistence {
    db: LibraryDatabase,
}

macro_rules! map_conversation_row {
    ($row:expr) => {{
        let row = $row;
        Ok(ConversationSummary {
            id: row.get(0)?,
            provider_id: row.get(1)?,
            model: row.get(2)?,
            title: row.get(3)?,
            worklist_id: row.get(4)?,
            created_at: row.get(5)?,
            message_count: row.get(6)?,
        })
    }};
}

macro_rules! map_message_row {
    ($row:expr) => {{
        let row = $row;
        let raw: String = row.get(3)?;
        Ok(AgentMessageRow {
            id: row.get(0)?,
            conversation_id: row.get(1)?,
            role: row.get(2)?,
            message: serde_json::from_str(&raw).unwrap_or(Value::Null),
            created_at: row.get(4)?,
        })
    }};
}

const CONV_SELECT: &str = r#"SELECT c."id", c."provider_id", c."model", c."title", c."worklist_id", c."created_at",
    (SELECT COUNT("id") FROM "messages" m WHERE m."conversation_id" = c."id")
    FROM "conversations" c"#;

impl ChatPersistence {
    pub fn new(db: LibraryDatabase) -> Self {
        Self { db }
    }

    pub fn database(&self) -> &LibraryDatabase {
        &self.db
    }

    pub fn list_conversations(
        &self,
        worklist_id: Option<i64>,
    ) -> ServiceResult<Vec<ConversationSummary>> {
        self.db
            .with_conn(|conn| {
                let rows = if let Some(worklist_id) = worklist_id {
                    let mut stmt = conn.prepare_cached(&format!(
                        r#"{CONV_SELECT} WHERE c."worklist_id" = ?1 ORDER BY c."id" DESC"#
                    ))?;
                    stmt.query_map([worklist_id], |r| map_conversation_row!(r))?
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    let mut stmt =
                        conn.prepare_cached(&format!(r#"{CONV_SELECT} ORDER BY c."id" DESC"#))?;
                    stmt.query_map([], |r| map_conversation_row!(r))?
                        .collect::<Result<Vec<_>, _>>()?
                };
                Ok(rows)
            })
            .map_err(Into::into)
    }

    pub fn get_conversation(&self, id: i64) -> ServiceResult<ConversationSummary> {
        let row = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(&format!(r#"{CONV_SELECT} WHERE c."id" = ?1"#))?;
            stmt.query_row([id], |r| map_conversation_row!(r))
                .optional()
                .map_err(rv_db::DatabaseError::from)
        })?;
        row.ok_or_else(|| conversation_not_found(id))
    }

    pub fn create_conversation(
        &self,
        input: CreateConversationInput,
    ) -> ServiceResult<ConversationSummary> {
        let worklist_id = match input.worklist_id {
            None | Some(None) => None,
            Some(Some(id)) => Some(id),
        };
        let title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let now = rv_core::now_iso();
        let (provider_found, worklist_found, model, created_id) = self.db.with_conn(|conn| {
            let mut provider_stmt =
                conn.prepare_cached(r#"SELECT "id" FROM "providers" WHERE "id" = ?1"#)?;
            let provider = provider_stmt
                .query_row([input.provider_id], |row| row.get::<_, i64>(0))
                .optional()
                .map_err(rv_db::DatabaseError::from)?;
            if provider.is_none() {
                return Ok((false, true, String::new(), 0));
            };
            if let Some(worklist_id) = worklist_id
                && !shared_rows::worklist_exists(conn, worklist_id)?
            {
                return Ok((true, false, String::new(), 0));
            }
            let model = match input.model.as_deref() {
                Some(raw) => raw.trim().to_owned(),
                None => conn
                    .prepare_cached(
                        r#"SELECT "model_id" FROM "provider_models"
                           WHERE "provider_id" = ?1 AND "enabled" = 1
                           ORDER BY "position" ASC, "model_id" ASC LIMIT 1"#,
                    )?
                    .query_row([input.provider_id], |row| row.get::<_, String>(0))
                    .optional()
                    .map_err(rv_db::DatabaseError::from)?
                    .unwrap_or_default(),
            };
            if model.is_empty() {
                return Ok((true, true, String::new(), 0));
            }
            let mut insert_stmt = conn.prepare_cached(
                r#"INSERT INTO "conversations" ("provider_id", "model", "title", "worklist_id", "created_at")
                   VALUES (?1, ?2, ?3, ?4, ?5)"#,
            )?;
            insert_stmt
                .execute((input.provider_id, &model, title.as_deref(), worklist_id, &now))
                .map_err(rv_db::DatabaseError::from)?;
            Ok((true, true, model, conn.last_insert_rowid()))
        })?;
        if !provider_found {
            return Err(ServiceError::not_found(format!(
                "Provider {} not found",
                input.provider_id
            )));
        }
        if !worklist_found {
            return Err(ServiceError::not_found(format!(
                "Worklist {} not found",
                worklist_id.unwrap_or_default()
            )));
        }
        if model.is_empty() {
            return Err(ServiceError::invalid_arg(
                "Conversation model must be non-empty",
            ));
        }
        Ok(ConversationSummary {
            id: created_id,
            provider_id: input.provider_id,
            model,
            title,
            worklist_id,
            created_at: now,
            message_count: 0,
        })
    }

    pub fn rename_conversation(&self, id: i64, title: &str) -> ServiceResult<ConversationSummary> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_arg(
                "Conversation title must be non-empty",
            ));
        }
        let updated = self.db.with_conn(|conn| {
            let mut stmt =
                conn.prepare_cached(r#"UPDATE "conversations" SET "title" = ?1 WHERE "id" = ?2"#)?;
            let changed = stmt
                .execute((trimmed, id))
                .map_err(rv_db::DatabaseError::from)?;
            Ok(changed > 0)
        })?;
        if !updated {
            return Err(conversation_not_found(id));
        }
        self.get_conversation(id)
    }

    pub fn delete_conversation(&self, id: i64) -> ServiceResult<()> {
        let suffix = format!(":{}", encode_uri_component(&id.to_string()));
        let deleted = self.db.with_transaction(|tx| {
            if !conversation_exists(tx, id)? {
                return Ok(false);
            }
            tx.prepare_cached(r#"DELETE FROM "messages" WHERE "conversation_id" = ?1"#)?
                .execute([id])?;
            tx.prepare_cached(r#"DELETE FROM "conversations" WHERE "id" = ?1"#)?
                .execute([id])?;
            // The conversation's metadata and checkpoints are `settings` rows `rv-db` owns.
            shared_rows::delete_settings_matching(tx, META_PREFIX, &suffix)?;
            Ok(true)
        })?;
        if !deleted {
            return Err(conversation_not_found(id));
        }
        Ok(())
    }

    pub fn list_messages(
        &self,
        conversation_id: i64,
        before_id: Option<i64>,
        limit: Option<i64>,
    ) -> ServiceResult<AgentMessagesPage> {
        let limit = limit.unwrap_or(100).max(0);
        let page = self.db.with_conn(|conn| {
            if !conversation_exists(conn, conversation_id)? {
                return Ok(None);
            }
            let total: i64 = conn
                .prepare_cached(r#"SELECT COUNT(*) FROM "messages" WHERE "conversation_id" = ?1"#)?
                .query_row([conversation_id], |row| row.get(0))?;
            let mut rows = if let Some(before_id) = before_id {
                let mut stmt = conn.prepare_cached(
                    r#"SELECT "id", "conversation_id", "role", "message", "created_at"
                       FROM "messages"
                       WHERE "conversation_id" = ?1 AND "id" < ?2
                       ORDER BY "id" DESC LIMIT ?3"#,
                )?;
                stmt.query_map((conversation_id, before_id, limit), |r| map_message_row!(r))?
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let mut stmt = conn.prepare_cached(
                    r#"SELECT "id", "conversation_id", "role", "message", "created_at"
                       FROM "messages" WHERE "conversation_id" = ?1
                       ORDER BY "id" DESC LIMIT ?2"#,
                )?;
                stmt.query_map((conversation_id, limit), |r| map_message_row!(r))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            rows.reverse();
            Ok(Some(AgentMessagesPage { rows, total }))
        })?;
        page.ok_or_else(|| conversation_not_found(conversation_id))
    }

    pub fn load_stored_messages(&self, conversation_id: i64) -> ServiceResult<Vec<StoredMessage>> {
        self.load_stored_messages_logged(conversation_id)
            .map(|(messages, _)| messages)
    }

    /// The conversation's messages and the [`MessageLog`] of their rows, for saves that only
    /// write what changed ([`Self::save_stored_messages_logged`]).
    pub fn load_stored_messages_logged(
        &self,
        conversation_id: i64,
    ) -> ServiceResult<(Vec<StoredMessage>, MessageLog)> {
        let rows = self
            .read_rows(conversation_id)?
            .ok_or_else(|| conversation_not_found(conversation_id))?;
        let mut messages = Vec::with_capacity(rows.len());
        let mut log = MessageLog {
            conversation_id,
            rows: Vec::with_capacity(rows.len()),
        };
        for row in rows {
            let parsed: StoredMessage = serde_json::from_str(&row.message).map_err(|error| {
                rv_db::DatabaseError::invalid_input(format!("Stored message is invalid: {error}"))
            })?;
            log.rows.push(LoggedRow {
                id: row.id,
                digest: message_digest(&row.role, &row.message),
                message_id: parsed.id.clone(),
                created_at: row.created_at,
            });
            messages.push(parsed);
        }
        Ok((messages, log))
    }

    pub fn load_raw_messages(&self, conversation_id: i64) -> ServiceResult<Vec<Value>> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn.prepare_cached(
                    r#"SELECT "message" FROM "messages" WHERE "conversation_id" = ?1 ORDER BY "id" ASC"#,
                )?;
                let rows = stmt
                    .query_map([conversation_id], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                let mut out = Vec::with_capacity(rows.len());
                for raw in rows {
                    let value = serde_json::from_str(&raw).map_err(|error| {
                        rv_db::DatabaseError::invalid_input(format!("Invalid message JSON: {error}"))
                    })?;
                    out.push(value);
                }
                Ok(out)
            })
            .map_err(Into::into)
    }

    /// Every stored row of the conversation in order, or `None` when it does not exist.
    fn read_rows(&self, conversation_id: i64) -> ServiceResult<Option<Vec<StoredRow>>> {
        Ok(self.db.with_conn(|conn| {
            if !conversation_exists(conn, conversation_id)? {
                return Ok(None);
            }
            let mut stmt = conn.prepare_cached(
                r#"SELECT "id", "role", "message", "created_at" FROM "messages"
                   WHERE "conversation_id" = ?1 ORDER BY "id" ASC"#,
            )?;
            let rows = stmt
                .query_map([conversation_id], |row| {
                    Ok(StoredRow {
                        id: row.get(0)?,
                        role: row.get(1)?,
                        message: row.get(2)?,
                        created_at: row.get(3)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Some(rows))
        })?)
    }

    /// The [`MessageLog`] of what is stored now. Reads the whole conversation: callers that
    /// already hold a log keep it instead.
    fn read_log(&self, conversation_id: i64) -> ServiceResult<MessageLog> {
        let rows = self
            .read_rows(conversation_id)?
            .ok_or_else(|| conversation_not_found(conversation_id))?;
        Ok(MessageLog {
            conversation_id,
            rows: rows
                .into_iter()
                .map(|row| LoggedRow {
                    id: row.id,
                    digest: message_digest(&row.role, &row.message),
                    message_id: message_id_in_raw(&row.message),
                    created_at: row.created_at,
                })
                .collect(),
        })
    }

    /// Saves `messages` as the whole history of the conversation. Reads the stored rows first;
    /// a caller that keeps a [`MessageLog`] uses [`Self::save_stored_messages_logged`].
    pub fn save_stored_messages(
        &self,
        conversation_id: i64,
        messages: &[StoredMessage],
    ) -> ServiceResult<()> {
        self.save_stored_messages_with_checkpoints(conversation_id, messages, None, None)
    }

    pub(crate) fn save_stored_messages_with_checkpoints(
        &self,
        conversation_id: i64,
        messages: &[StoredMessage],
        native: Option<&ContextCheckpoint>,
        portable: Option<&TsCheckpoint>,
    ) -> ServiceResult<()> {
        let mut log = self.read_log(conversation_id)?;
        self.save_logged_with_checkpoints(&mut log, messages, 0, native, portable)
    }

    /// Saves `messages` as the whole history of `log`'s conversation, writing only what
    /// changed, and keeps `log` current:
    ///
    /// * a message past the stored rows is inserted (the append-only common case);
    /// * a stored row whose message changed is updated in place (the streamed tail, a
    ///   repaired tool turn), keeping its `created_at` when the message id is unchanged;
    /// * stored rows past `messages.len()` are deleted, which happens only when history was
    ///   really rewritten (compaction, edit/regenerate, a cut-off retry or a repair).
    ///
    /// `unchanged_prefix` promises that `messages[..unchanged_prefix]` are the messages `log`
    /// last loaded or saved; they are neither serialized nor compared. Appending to an
    /// `n`-message conversation therefore costs O(1) statements and rows, independent of `n`.
    /// Pass 0 when unsure: every message is then hashed, but the conversation is still not
    /// read back. If another writer changed the conversation's last row since `log` was
    /// taken, the log is re-read and the save repeated from scratch.
    pub fn save_stored_messages_logged(
        &self,
        log: &mut MessageLog,
        messages: &[StoredMessage],
        unchanged_prefix: usize,
    ) -> ServiceResult<()> {
        self.save_logged_with_checkpoints(log, messages, unchanged_prefix, None, None)
    }

    /// [`Self::save_stored_messages_logged`] plus context checkpoints, written in the same
    /// transaction.
    pub(crate) fn save_logged_with_checkpoints(
        &self,
        log: &mut MessageLog,
        messages: &[StoredMessage],
        unchanged_prefix: usize,
        native: Option<&ContextCheckpoint>,
        portable: Option<&TsCheckpoint>,
    ) -> ServiceResult<()> {
        let checkpoints = [
            (
                CHECKPOINT_NAMESPACE,
                native.map(serialize_checkpoint).transpose()?,
            ),
            (
                TS_CHECKPOINT_NAMESPACE,
                portable.map(serialize_checkpoint).transpose()?,
            ),
        ];
        let mut unchanged_prefix = unchanged_prefix;
        for attempt in 0..2 {
            let start = unchanged_prefix.min(log.rows.len()).min(messages.len());
            let tail = messages[start..]
                .iter()
                .map(prepare_stored_message)
                .collect::<ServiceResult<Vec<_>>>()?;
            match self.save_prepared(log, start, &tail, messages.len(), &checkpoints)? {
                SaveOutcome::Saved => return Ok(()),
                SaveOutcome::Stale if attempt == 0 => {
                    *log = self.read_log(log.conversation_id)?;
                    unchanged_prefix = 0;
                }
                SaveOutcome::Stale => break,
            }
        }
        Err(concurrent_write(log.conversation_id))
    }

    pub fn save_raw_messages(&self, conversation_id: i64, messages: &[Value]) -> ServiceResult<()> {
        let prepared = messages
            .iter()
            .map(|message| {
                let serialized = serde_json::to_string(message)
                    .map_err(|error| ServiceError::invalid_arg(error.to_string()))?;
                Ok(PreparedMessage {
                    role: message
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("user"),
                    id: message.get("id").and_then(Value::as_str),
                    created_at: message.get("createdAt").and_then(Value::as_str),
                    serialized,
                })
            })
            .collect::<ServiceResult<Vec<_>>>()?;
        for _ in 0..2 {
            let mut log = self.read_log(conversation_id)?;
            if let SaveOutcome::Saved =
                self.save_prepared(&mut log, 0, &prepared, messages.len(), &[])?
            {
                return Ok(());
            }
        }
        Err(concurrent_write(conversation_id))
    }

    /// Writes `tail` (the messages from index `start` on, of `total` in all) against `log`.
    fn save_prepared(
        &self,
        log: &mut MessageLog,
        start: usize,
        tail: &[PreparedMessage<'_>],
        total: usize,
        checkpoints: &[(&str, Option<String>)],
    ) -> ServiceResult<SaveOutcome> {
        let conversation_id = log.conversation_id;
        let digests = tail
            .iter()
            .map(|message| message_digest(message.role, &message.serialized))
            .collect::<Vec<_>>();
        let writes = digests
            .iter()
            .enumerate()
            .filter(|(offset, digest)| {
                log.rows
                    .get(start + offset)
                    .is_none_or(|row| row.digest != **digest)
            })
            .map(|(offset, _)| offset)
            .collect::<Vec<_>>();
        let first_surplus = log.rows.get(total).map(|row| row.id);
        let has_checkpoints = checkpoints.iter().any(|(_, value)| value.is_some());
        if writes.is_empty() && first_surplus.is_none() && !has_checkpoints {
            // Nothing to write; a missing conversation is still an error.
            return if self
                .db
                .with_conn(|conn| conversation_exists(conn, conversation_id))?
            {
                Ok(SaveOutcome::Saved)
            } else {
                Err(conversation_not_found(conversation_id))
            };
        }

        let now = rv_core::now_iso();
        let expected_last = log.rows.last().map(|row| row.id);
        let written = self.db.with_transaction(|tx| {
            if !conversation_exists(tx, conversation_id)? {
                return Ok(None);
            }
            // The log is trusted only while the conversation's last row is the one it saw.
            let last = tx
                .prepare_cached(
                    r#"SELECT "id" FROM "messages" WHERE "conversation_id" = ?1
                       ORDER BY "id" DESC LIMIT 1"#,
                )?
                .query_row([conversation_id], |row| row.get::<_, i64>(0))
                .optional()
                .map_err(rv_db::DatabaseError::from)?;
            if last != expected_last {
                return Ok(Some(None));
            }
            let mut applied = Vec::with_capacity(writes.len());
            {
                let mut update_stmt = tx.prepare_cached(
                    r#"UPDATE "messages"
                       SET "role" = ?1, "message" = ?2, "created_at" = ?3
                       WHERE "id" = ?4"#,
                )?;
                let mut insert_stmt = tx.prepare_cached(
                    r#"INSERT INTO "messages" ("conversation_id", "role", "message", "created_at")
                       VALUES (?1, ?2, ?3, ?4)"#,
                )?;
                for &offset in &writes {
                    let message = &tail[offset];
                    if let Some(existing) = log.rows.get(start + offset) {
                        let same_id = message
                            .id
                            .zip(existing.message_id.as_deref())
                            .is_some_and(|(left, right)| left == right);
                        let created_at = message.created_at.unwrap_or(if same_id {
                            existing.created_at.as_str()
                        } else {
                            now.as_str()
                        });
                        update_stmt.execute((
                            message.role,
                            &message.serialized,
                            created_at,
                            existing.id,
                        ))?;
                        applied.push((offset, existing.id, created_at.to_owned()));
                    } else {
                        let created_at = message.created_at.unwrap_or(now.as_str());
                        insert_stmt.execute((
                            conversation_id,
                            message.role,
                            &message.serialized,
                            created_at,
                        ))?;
                        applied.push((offset, tx.last_insert_rowid(), created_at.to_owned()));
                    }
                }
            }
            if let Some(first_surplus) = first_surplus {
                tx.prepare_cached(
                    r#"DELETE FROM "messages" WHERE "conversation_id" = ?1 AND "id" >= ?2"#,
                )?
                .execute((conversation_id, first_surplus))?;
            }
            if has_checkpoints {
                // The conversation exists (checked above, in this transaction).
                let conv_key = conversation_id.to_string();
                for (namespace, value) in checkpoints {
                    if let Some(value) = value {
                        shared_rows::put_setting(tx, &meta_key(namespace, &conv_key), value)?;
                    }
                }
            }
            Ok(Some(Some(applied)))
        })?;
        let applied = match written {
            None => return Err(conversation_not_found(conversation_id)),
            Some(None) => return Ok(SaveOutcome::Stale),
            Some(Some(applied)) => applied,
        };
        // Committed: bring the log up to date.
        for (offset, id, created_at) in applied {
            let row = LoggedRow {
                id,
                digest: digests[offset],
                message_id: tail[offset].id.map(str::to_owned),
                created_at,
            };
            match log.rows.get_mut(start + offset) {
                Some(slot) => *slot = row,
                None => log.rows.push(row),
            }
        }
        log.rows.truncate(total);
        Ok(SaveOutcome::Saved)
    }

    pub(crate) fn repair_dangling_tool_calls_in_db(
        &self,
        conversation_id: i64,
    ) -> ServiceResult<usize> {
        let (mut stored, mut log) = match self.load_stored_messages_logged(conversation_id) {
            Ok(loaded) => loaded,
            Err(_) => return Ok(0),
        };
        let repaired = repair_tool_call_history(&mut stored);
        if repaired > 0 {
            self.save_stored_messages_logged(&mut log, &stored, 0)?;
        }
        Ok(repaired)
    }

    pub fn meta_get(&self, namespace: &str, key: &str) -> ServiceResult<Option<Value>> {
        let setting_key = meta_key(namespace, key);
        self.db
            .with_conn(|conn| {
                let raw = shared_rows::get_setting(conn, &setting_key)?;
                raw.map(|raw| {
                    serde_json::from_str(&raw)
                        .map_err(|error| rv_db::DatabaseError::invalid_input(error.to_string()))
                })
                .transpose()
            })
            .map_err(Into::into)
    }

    pub fn meta_set(&self, namespace: &str, key: &str, value: &Value) -> ServiceResult<()> {
        let setting_key = meta_key(namespace, key);
        let serialized = serde_json::to_string(value)
            .map_err(|error| ServiceError::invalid_arg(error.to_string()))?;
        self.db
            .with_conn(|conn| shared_rows::put_setting(conn, &setting_key, &serialized))?;
        Ok(())
    }

    pub fn meta_delete(&self, namespace: &str, key: &str) -> ServiceResult<()> {
        let setting_key = meta_key(namespace, key);
        self.db
            .with_conn(|conn| shared_rows::delete_setting(conn, &setting_key))?;
        Ok(())
    }

    pub(crate) fn save_context_checkpoint(
        &self,
        conversation_id: i64,
        namespace: &str,
        checkpoint: &impl Serialize,
    ) -> ServiceResult<()> {
        let setting_key = meta_key(namespace, &conversation_id.to_string());
        let serialized = serialize_checkpoint(checkpoint)?;
        // Only while the conversation exists: a checkpoint saved after a delete would leak.
        self.db.with_transaction(|tx| {
            if conversation_exists(tx, conversation_id)? {
                shared_rows::put_setting(tx, &setting_key, &serialized)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn clear_compaction_metadata(&self, conversation_id: i64) -> ServiceResult<()> {
        let thread = conversation_id.to_string();
        self.db.with_transaction(|tx| {
            for namespace in [
                crate::compaction::CHECKPOINT_NAMESPACE,
                crate::compaction::TS_CHECKPOINT_NAMESPACE,
                "@tanstack/ai-compaction:usage",
                "@tanstack/ai-compaction:background",
            ] {
                shared_rows::delete_setting(tx, &meta_key(namespace, &thread))?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

fn conversation_exists(conn: &Connection, id: i64) -> rv_db::DbResult<bool> {
    Ok(conn
        .prepare_cached(r#"SELECT 1 FROM "conversations" WHERE "id" = ?1 LIMIT 1"#)?
        .query_row([id], |row| row.get::<_, i64>(0))
        .optional()?
        .is_some())
}

fn serialize_checkpoint(checkpoint: &impl Serialize) -> ServiceResult<String> {
    serde_json::to_string(checkpoint).map_err(|error| ServiceError::invalid_arg(error.to_string()))
}

fn message_id_in_raw(raw: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct RawMessageId {
        id: Option<String>,
    }
    serde_json::from_str::<RawMessageId>(raw)
        .ok()
        .and_then(|parsed| parsed.id)
}

/// Repairs dangling assistant `tool_calls` (missing a matching `tool` response)
/// and removes orphaned `tool` rows with no matching preceding assistant call,
/// ensuring OpenAI Responses, Chat Completions, and Anthropic Messages never
/// reject follow-up turns with HTTP 400 protocol errors after cancellation.
pub fn repair_tool_call_history(messages: &mut Vec<StoredMessage>) -> usize {
    let mut repaired = 0_usize;
    let mut out: Option<Vec<StoredMessage>> = None;
    let mut index = 0;

    while index < messages.len() {
        let group_start = index;
        let current = &messages[index];
        if current.role == "assistant" {
            let expected_calls = collect_assistant_tool_calls(current);
            index += 1;
            if expected_calls.is_empty() {
                if let Some(buf) = &mut out {
                    buf.push(current.clone());
                }
                continue;
            }
            let tool_start = index;
            while index < messages.len() && messages[index].role == "tool" {
                index += 1;
            }
            let existing_tools = &messages[tool_start..index];
            // Ultra-common clean single-call or exact-match path: verify without cloning messages.
            if out.is_none()
                && expected_calls.len() == 1
                && existing_tools.len() == 1
                && existing_tools[0].tool_call_id.as_deref() == Some(expected_calls[0].0.as_str())
            {
                continue;
            }
            if out.is_none() && existing_tools.len() == expected_calls.len() {
                let all_match = expected_calls.iter().enumerate().all(|(pos, (id, _))| {
                    existing_tools[pos].tool_call_id.as_deref() == Some(id.as_str())
                });
                if all_match {
                    continue;
                }
            }

            let buf = out.get_or_insert_with(|| {
                let mut v = Vec::with_capacity(messages.len());
                v.extend_from_slice(&messages[..group_start]);
                v
            });
            buf.push(current.clone());
            let mut answered = std::collections::HashSet::with_capacity(existing_tools.len());
            for tool_msg in existing_tools {
                if let Some(call_id) = tool_msg.tool_call_id.as_deref()
                    && expected_calls.iter().any(|(id, _)| id == call_id)
                    && answered.insert(call_id)
                {
                    buf.push(tool_msg.clone());
                } else {
                    repaired += 1;
                }
            }
            if answered.len() < expected_calls.len() {
                let now = rv_core::now_iso();
                for (call_id, fn_name) in &expected_calls {
                    if !answered.contains(call_id.as_str()) {
                        repaired += 1;
                        buf.push(synthetic_cancelled_tool_message(call_id, fn_name, &now));
                    }
                }
            }
        } else if current.role == "tool" {
            // Orphaned tool result without a preceding assistant tool_call turn.
            let _ = out.get_or_insert_with(|| {
                let mut v = Vec::with_capacity(messages.len());
                v.extend_from_slice(&messages[..group_start]);
                v
            });
            repaired += 1;
            index += 1;
        } else {
            if let Some(buf) = &mut out {
                buf.push(current.clone());
            }
            index += 1;
        }
    }

    if let Some(buf) = out
        && repaired > 0
    {
        *messages = buf;
    }
    repaired
}

fn push_unique_call(calls: &mut Vec<(String, String)>, id: String, name: String) {
    if !id.is_empty() && !calls.iter().any(|(existing, _)| existing == &id) {
        calls.push((id, name));
    }
}

fn collect_assistant_tool_calls(message: &StoredMessage) -> Vec<(String, String)> {
    let has_replay = message
        .metadata
        .as_ref()
        .and_then(|meta| meta.get("assistantReplay"))
        .and_then(|replay| replay.get("message"));
    let Some(stored_calls) = &message.tool_calls else {
        if has_replay.is_none() {
            return Vec::new();
        }
        return collect_replay_only_calls(has_replay.expect("checked above"));
    };
    let mut calls = Vec::with_capacity(stored_calls.len());
    for call in stored_calls {
        push_unique_call(&mut calls, call.id.clone(), call.function.name.clone());
    }
    if let Some(replay_msg_val) = has_replay {
        append_replay_tool_calls(replay_msg_val, &mut calls);
    }
    calls
}

fn collect_replay_only_calls(replay_msg_val: &Value) -> Vec<(String, String)> {
    let mut calls = Vec::new();
    append_replay_tool_calls(replay_msg_val, &mut calls);
    calls
}

fn append_replay_tool_calls(replay_msg_val: &Value, calls: &mut Vec<(String, String)>) {
    if let Ok(assistant_msg) =
        rig::completion::message::AssistantMessage::deserialize(replay_msg_val)
    {
        for block in assistant_msg.content {
            if let rig::completion::message::AssistantContent::ToolCall(call) = block {
                let id = call.id.wire().into_owned();
                push_unique_call(calls, id, call.function.name.as_str().to_owned());
            }
        }
    } else if let Some(replay_content) = replay_msg_val.get("content").and_then(Value::as_array) {
        for block in replay_content {
            let call_id = block
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| block.pointer("/id/provider").and_then(Value::as_str))
                .or_else(|| block.pointer("/id/local").and_then(Value::as_str));
            let fn_name = block
                .pointer("/function/name")
                .and_then(Value::as_str)
                .or_else(|| block.get("name").and_then(Value::as_str))
                .unwrap_or("tool");
            if let Some(id) = call_id
                && block.get("function").is_some()
            {
                push_unique_call(calls, id.to_owned(), fn_name.to_owned());
            }
        }
    }
}

pub(crate) fn synthetic_cancelled_tool_message(
    call_id: &str,
    tool_name: &str,
    created_at: &str,
) -> StoredMessage {
    let safe_name = if tool_name.trim().is_empty() {
        "tool"
    } else {
        tool_name
    };
    StoredMessage {
        role: "tool".to_owned(),
        content: Value::String(CANCELLED_TOOL_OUTPUT.to_owned()),
        id: Some(format!("tool-{call_id}")),
        name: Some(safe_name.to_owned()),
        tool_call_id: Some(call_id.to_owned()),
        error: Some(CANCELLED_TOOL_ERROR.to_owned()),
        created_at: Some(created_at.to_owned()),
        ..StoredMessage::default()
    }
}

pub fn meta_key(namespace: &str, key: &str) -> String {
    format!(
        "{META_PREFIX}{}:{}",
        encode_uri_component(namespace),
        encode_uri_component(key)
    )
}

pub(crate) fn encode_uri_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

pub(crate) fn message_text_cow(message: &StoredMessage) -> Cow<'_, str> {
    match &message.content {
        Value::String(text) => Cow::Borrowed(text.as_str()),
        Value::Array(parts) => {
            let mut single: Option<&str> = None;
            let mut joined: Option<String> = None;
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = part.get("content").and_then(Value::as_str)
                {
                    match (&mut joined, single) {
                        (Some(buf), _) => buf.push_str(text),
                        (None, Some(first)) => {
                            let mut buf = String::with_capacity(first.len() + text.len());
                            buf.push_str(first);
                            buf.push_str(text);
                            joined = Some(buf);
                        }
                        (None, None) => single = Some(text),
                    }
                }
            }
            if let Some(buf) = joined {
                Cow::Owned(buf)
            } else if let Some(first) = single {
                Cow::Borrowed(first)
            } else {
                Cow::Borrowed("")
            }
        }
        _ => Cow::Borrowed(""),
    }
}

pub fn message_text(message: &StoredMessage) -> String {
    message_text_cow(message).into_owned()
}

#[inline]
fn is_cjk_bmp_cp(cp: u32) -> bool {
    matches!(
        cp,
        0x2E80..=0x9FFF // CJK Radicals, Symbols, Kana, Bopomofo, Kanbun, Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul Syllables & Jamo Extended
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0xFE30..=0xFE4F // CJK Compatibility Forms
        | 0xFF00..=0xFFEF // Halfwidth and Fullwidth Forms
    )
}

#[inline]
fn is_cjk_supplementary_cp(cp: u32) -> bool {
    matches!(cp, 0x20000..=0x323AF)
}

#[cfg(test)]
#[inline]
fn is_json_structural(byte: u8) -> bool {
    matches!(byte, b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"')
}

const ASCII_TOKEN_CLASS: [u8; 128] = {
    let mut lut = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        let b = i as u8;
        lut[i] = if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            2
        } else if b.is_ascii_digit() {
            1
        } else if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',' | b'"') {
            3
        } else {
            0
        };
        i += 1;
    }
    lut
};

#[inline]
fn estimate_text_tokens_inner<const JSON_LIKE: bool>(bytes: &[u8]) -> i64 {
    // Exact integer weights scaled by 300:
    // 0.25=75, 1/12=25, 0.14=42, 0.22=66, 0.34=102, 1.0=300, 1.5=450, 2.0=600, 3.0=900.
    let mut units_x300 = 0_u64;
    if bytes.is_ascii() {
        if JSON_LIKE {
            // state: 0 = other, 1 = prev_ws, 2 = prev_struct
            const WEIGHT: [u64; 12] = [
                75, 102, 75, 66, // state 0
                75, 102, 25, 66, // state 1 (prev_ws)
                75, 102, 75, 42, // state 2 (prev_struct)
            ];
            const NEXT: [usize; 4] = [0, 0, 1, 2];
            let mut state = 0_usize;
            for &b in bytes {
                let cls = ASCII_TOKEN_CLASS[b as usize] as usize;
                units_x300 += WEIGHT[state * 4 + cls];
                state = NEXT[cls];
            }
        } else {
            let mut prev_ws = 0_u64;
            for &b in bytes {
                let cls = ASCII_TOKEN_CLASS[b as usize];
                let is_ws = u64::from(cls == 2);
                let base = if cls == 1 { 102_u64 } else { 75_u64 };
                units_x300 += base - (is_ws & prev_ws) * 50;
                prev_ws = is_ws;
            }
        }
        return units_x300.div_ceil(300).max(1) as i64;
    }

    let mut prev_ws = false;
    let mut prev_structural = false;
    let mut i = 0_usize;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 < 0x80 {
            let cls = ASCII_TOKEN_CLASS[b0 as usize];
            if cls == 2 {
                units_x300 += if prev_ws { 25 } else { 75 };
                prev_ws = true;
                prev_structural = false;
            } else {
                prev_ws = false;
                if JSON_LIKE && cls == 3 {
                    units_x300 += if prev_structural { 42 } else { 66 };
                    prev_structural = true;
                } else {
                    units_x300 += if cls == 1 { 102 } else { 75 };
                    prev_structural = false;
                }
            }
            i += 1;
        } else {
            prev_ws = false;
            prev_structural = false;
            if b0 < 0xE0 {
                units_x300 += 300;
                i += 2;
            } else if b0 < 0xF0 {
                let cp = ((b0 as u32 & 0x0F) << 12)
                    | ((bytes[i + 1] as u32 & 0x3F) << 6)
                    | (bytes[i + 2] as u32 & 0x3F);
                units_x300 += if is_cjk_bmp_cp(cp) { 450 } else { 300 };
                i += 3;
            } else {
                let cp = ((b0 as u32 & 0x07) << 18)
                    | ((bytes[i + 1] as u32 & 0x3F) << 12)
                    | ((bytes[i + 2] as u32 & 0x3F) << 6)
                    | (bytes[i + 3] as u32 & 0x3F);
                units_x300 += if is_cjk_supplementary_cp(cp) {
                    600
                } else {
                    900
                };
                i += 4;
            }
        }
    }
    units_x300.div_ceil(300).max(1) as i64
}

/// Fast, zero-allocation hybrid token estimator calibrated for mixed CJK,
/// Latin/Cyrillic/Arabic, Emoji, and structured JSON payloads.
///
/// Avoids both `/4` UTF-8 byte undercounting on CJK (~0.75 vs ~1.5–2.0 real BPE
/// tokens/char) and naive `/4` whitespace overcounting on pretty-printed JSON.
pub fn estimate_text_tokens_cjk(text: &str) -> i64 {
    if text.is_empty() {
        return 0;
    }
    let bytes = text.as_bytes();
    let mut first = 0_usize;
    while first < bytes.len() && matches!(bytes[first], b' ' | b'\t' | b'\n' | b'\r') {
        first += 1;
    }
    if first < bytes.len() && matches!(bytes[first], b'{' | b'[') {
        estimate_text_tokens_inner::<true>(bytes)
    } else {
        estimate_text_tokens_inner::<false>(bytes)
    }
}

/// Estimates BPE tokens for a `serde_json::Value` directly without allocating
/// an intermediate serialized `String`.
pub fn estimate_json_tokens(value: &Value) -> i64 {
    walk_json_tokens(value).ceil() as i64
}

pub(crate) fn estimate_json_object_tokens(map: &Map<String, Value>) -> i64 {
    walk_json_map_tokens(map).ceil() as i64
}

fn walk_json_map_tokens(map: &Map<String, Value>) -> f64 {
    if map.is_empty() {
        1.0
    } else {
        1.0 + map
            .iter()
            .map(|(key, val)| 0.6 + (estimate_text_tokens_cjk(key) as f64) + walk_json_tokens(val))
            .sum::<f64>()
    }
}

fn walk_json_tokens(value: &Value) -> f64 {
    match value {
        Value::Null | Value::Bool(_) => 1.0,
        Value::Number(num) => {
            if let Some(int) = num.as_i64() {
                let abs = int.unsigned_abs();
                if abs < 1_000 {
                    1.0
                } else if abs < 1_000_000 {
                    2.0
                } else {
                    3.0
                }
            } else {
                2.5
            }
        }
        Value::String(text) => 0.5 + estimate_text_tokens_cjk(text) as f64,
        Value::Array(items) => {
            if items.is_empty() {
                1.0
            } else {
                1.0 + items
                    .iter()
                    .map(|item| 0.35 + walk_json_tokens(item))
                    .sum::<f64>()
            }
        }
        Value::Object(map) => walk_json_map_tokens(map),
    }
}

pub fn estimate_message_tokens_cjk(message: &StoredMessage) -> i64 {
    let mut tokens = 4_i64;
    match &message.content {
        Value::String(text) => tokens += estimate_text_tokens_cjk(text),
        Value::Array(parts) => {
            for part in parts {
                if part.get("type").and_then(Value::as_str) == Some("text") {
                    tokens += estimate_text_tokens_cjk(
                        part.get("content").and_then(Value::as_str).unwrap_or(""),
                    );
                } else {
                    tokens += 256;
                }
            }
        }
        Value::Object(_) => tokens += estimate_json_tokens(&message.content),
        _ => {}
    }
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            tokens += 8
                + estimate_text_tokens_cjk(&call.function.name)
                + estimate_text_tokens_cjk(&call.function.arguments);
        }
    }
    if let Some(thinking) = &message.thinking {
        for block in thinking {
            if block.redacted != Some(true) {
                tokens += estimate_text_tokens_cjk(&block.content);
            }
        }
    }
    tokens
}

/// Keeps rich stored tool history when a thin client resends overlapping ids.
pub fn reconcile_incoming_messages(
    stored: &[StoredMessage],
    incoming: &[StoredMessage],
) -> Vec<StoredMessage> {
    if stored.is_empty() || incoming.is_empty() {
        return incoming.to_vec();
    }
    let mut stored_by_id = std::collections::HashMap::<&str, &StoredMessage>::new();
    for message in stored {
        if let Some(id) = message.id.as_deref() {
            stored_by_id.insert(id, message);
        }
    }
    let has_overlap = incoming.iter().any(|message| {
        message
            .id
            .as_deref()
            .is_some_and(|id| stored_by_id.contains_key(id))
    });
    if !has_overlap {
        return incoming.to_vec();
    }
    let mut trailing = Vec::new();
    for candidate in incoming.iter().rev() {
        let fresh_user = candidate.role == "user"
            && candidate
                .id
                .as_deref()
                .is_none_or(|id| !stored_by_id.contains_key(id));
        if fresh_user {
            trailing.push(candidate.clone());
            continue;
        }
        break;
    }
    trailing.reverse();
    if !trailing.is_empty() {
        return trailing;
    }
    for candidate in incoming.iter().rev() {
        if let Some(id) = candidate.id.as_deref()
            && let Some(matched) = stored_by_id.get(id)
        {
            return vec![(*matched).clone()];
        }
    }
    incoming.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_estimate_text_tokens_cjk(text: &str) -> i64 {
        if text.is_empty() {
            return 0;
        }
        let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r']);
        let json_like = matches!(trimmed.as_bytes().first(), Some(b'{' | b'['));
        let mut units = 0.0_f64;
        let mut ws_run = 0_u32;
        let mut prev_structural = false;
        for ch in text.chars() {
            if ch.is_ascii() {
                let byte = ch as u8;
                if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                    ws_run += 1;
                    units += if ws_run == 1 { 0.25 } else { 1.0 / 12.0 };
                    prev_structural = false;
                } else {
                    ws_run = 0;
                    if json_like && is_json_structural(byte) {
                        units += if prev_structural { 0.14 } else { 0.22 };
                        prev_structural = true;
                    } else if byte.is_ascii_digit() {
                        units += 0.34;
                        prev_structural = false;
                    } else {
                        units += 0.25;
                        prev_structural = false;
                    }
                }
            } else {
                ws_run = 0;
                prev_structural = false;
                if is_cjk_bmp_cp(ch as u32) {
                    units += 1.5;
                } else if is_cjk_supplementary_cp(ch as u32) {
                    units += 2.0;
                } else if (ch as u32) > 0xFFFF {
                    units += 3.0;
                } else {
                    units += 1.0;
                }
            }
        }
        units.ceil().max(1.0) as i64
    }

    #[test]
    fn fast_cjk_estimator_matches_char_reference_across_scripts_and_json() {
        let samples = [
            "",
            "    ",
            "Hello world 12345!",
            "  \n  {\"id\": 42, \"tags\": [\"Rock\", \"Electronic\", \"坂本龍一\", \"𠀀\", \"🎵\", \"café\", \"Привет\", \"مرحبا\"]}",
            "日本語テストと中文字符以及한국어혼합123",
            "   \t[1, 2, 3, \"nested\": {\"k\": \"v\"}]",
        ];
        for sample in samples {
            assert_eq!(
                estimate_text_tokens_cjk(sample),
                reference_estimate_text_tokens_cjk(sample),
                "mismatch on {sample:?}"
            );
        }
    }

    #[test]
    fn repair_tool_call_history_handles_clean_and_broken_turns() {
        let clean_assistant = StoredMessage {
            role: "assistant".into(),
            content: Value::String(String::new()),
            id: Some("a1".into()),
            name: None,
            tool_call_id: None,
            tool_calls: Some(vec![StoredToolCall {
                id: "c1".into(),
                call_type: "function".into(),
                function: StoredFunction {
                    name: "get_tracks".into(),
                    arguments: "{}".into(),
                },
                metadata: None,
            }]),
            thinking: None,
            block_order: None,
            error: None,
            mid_conversation_change: None,
            metadata: None,
            structured_output: None,
            created_at: None,
        };
        let clean_tool = StoredMessage {
            role: "tool".into(),
            content: Value::String("{\"ok\":true}".into()),
            id: Some("t1".into()),
            name: Some("get_tracks".into()),
            tool_call_id: Some("c1".into()),
            tool_calls: None,
            thinking: None,
            block_order: None,
            error: None,
            mid_conversation_change: None,
            metadata: None,
            structured_output: None,
            created_at: None,
        };
        let mut msgs = vec![clean_assistant.clone(), clean_tool];
        assert_eq!(repair_tool_call_history(&mut msgs), 0);

        let mut dangling = vec![clean_assistant];
        assert_eq!(repair_tool_call_history(&mut dangling), 1);
        assert_eq!(dangling.len(), 2);
        assert_eq!(dangling[1].role, "tool");
        assert_eq!(dangling[1].tool_call_id.as_deref(), Some("c1"));
    }
}
