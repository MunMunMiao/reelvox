//! Built-in, SQLite user, and SQLite remote skills, plus unified `/` slash-command metadata.
//!
//! Storage & permission invariants:
//! - `Builtin` skills (compiled from `assets/skills/`): 100% read-only & untouchable — cannot be
//!   renamed, edited, deleted, overwritten, or disabled (`enabled` is always `true`).
//! - `User` skills (`skills.source = 'user'` in SQLite): full structured CRUD in SQLite
//!   (`name`, `display_name`, `description`, `allowed_tools`, `markdown_body`, `enabled`) with
//!   clean `SKILL.md` generation and one-time idempotent legacy disk-folder import.
//! - `Remote` skills (`skills.source = 'remote'` in SQLite): read-only body/metadata, fetched and
//!   refreshed over HTTP(S) through the active global proxy (`ETag` conditional GET, `last_synced_at`,
//!   `last_error`, `SkillRefreshSchedule`), toggleable `enabled`, and deletable.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use regex::Regex;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use rig::completion::message::ToolName;
use rig::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use rv_core::{
    FetchRemoteSkillInput, ProviderKind, SaveUserSkillInput, SkillDetail, SkillRefreshSchedule,
    SkillSourceKind, SkillSummary, UpdateRemoteSkillSyncInput,
};
use rv_db::{Connection, LibraryDatabase, OptionalExtension, shared_rows};
use rv_secrets::SecretStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::error::{ServiceError, ServiceResult};
use crate::proxy::{build_global_http_client, load_global_proxy_settings};
use crate::url_policy::{UrlProblem, remote_skill_url_problem};

const LEGACY_DISABLED_KEY: &str = "skills.disabled";
const LEGACY_IMPORT_MARKER_KEY: &str = "__ai_meta__:skills:legacy_disk_imported_v7";
const NAME_PATTERN: &str = r"^[a-z0-9][a-z0-9-]{0,63}$";
const REMOTE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REMOTE_SKILL_BYTES: usize = 2 * 1024 * 1024;
const MAX_RESOURCE_BYTES: usize = crate::output_cap::MAX_TOOL_OUTPUT_CHARS * 4 + 4;

static SKILL_MUTATION: Mutex<()> = Mutex::new(());
static BUILTIN_PARSE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Built-in AI chat session slash commands (`/compact`, `/new`, `/undo`, `/clear`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinSlashCommandId {
    Compact,
    New,
    Undo,
    Clear,
}

impl BuiltinSlashCommandId {
    pub const ALL: [Self; 4] = [Self::Compact, Self::New, Self::Undo, Self::Clear];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::New => "new",
            Self::Undo => "undo",
            Self::Clear => "clear",
        }
    }

    pub const fn trigger(self) -> &'static str {
        match self {
            Self::Compact => "/compact",
            Self::New => "/new",
            Self::Undo => "/undo",
            Self::Clear => "/clear",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Compact => "Compact earlier conversation turns to reclaim context tokens.",
            Self::New => "Start a new conversation session.",
            Self::Undo => "Undo the most recent agent tag or artwork edit batch.",
            Self::Clear => "Clear messages in the current conversation view.",
        }
    }
}

/// Discriminates built-in session commands from active library skills in the `/` popup menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatSlashCommandKind {
    BuiltinCommand,
    Skill,
}

/// One entry in the unified `/` command & skill menu in AI Chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSlashCommandEntry {
    pub trigger: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub description: String,
    pub kind: ChatSlashCommandKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_source: Option<SkillSourceKind>,
}

/// Returns the static metadata for the 4 built-in chat slash commands (`/compact`, `/new`, `/undo`, `/clear`).
pub fn builtin_slash_commands() -> Vec<ChatSlashCommandEntry> {
    BuiltinSlashCommandId::ALL
        .into_iter()
        .map(|cmd| ChatSlashCommandEntry {
            trigger: cmd.trigger().to_owned(),
            name: cmd.name().to_owned(),
            display_name: None,
            description: cmd.description().to_owned(),
            kind: ChatSlashCommandKind::BuiltinCommand,
            skill_source: None,
        })
        .collect()
}

/// Parses a leading `/command` token and optional remainder from composer input.
pub fn parse_slash_command(input: &str) -> Option<(&str, &str)> {
    let trimmed = input.trim_start();
    let after_slash = trimmed.strip_prefix('/')?;
    if after_slash.is_empty() {
        return None;
    }
    let end = after_slash
        .find(char::is_whitespace)
        .unwrap_or(after_slash.len());
    let name = &after_slash[..end];
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let rest = after_slash[end..].trim();
    Some((name, rest))
}

/// Number of times built-in `SKILL.md` frontmatter has been parsed in this process.
/// Cached via `OnceLock`, so this equals `builtins().len()` regardless of how many
/// agent turns or `SkillsService::list` calls execute.
pub fn builtin_skill_parse_count() -> usize {
    let _ = builtins();
    BUILTIN_PARSE_COUNT.load(Ordering::Acquire)
}

struct BuiltinResource {
    path: &'static str,
    bytes: &'static [u8],
}

struct BuiltinSkill {
    raw: &'static str,
    parsed: ParsedSkill,
    resources: &'static [BuiltinResource],
}

const TAG_CONVENTIONS_RESOURCES: &[BuiltinResource] = &[
    BuiltinResource {
        path: "references/field-formats.md",
        bytes: include_bytes!("../../../assets/skills/tag-conventions/references/field-formats.md"),
    },
    BuiltinResource {
        path: "references/text-fidelity.md",
        bytes: include_bytes!("../../../assets/skills/tag-conventions/references/text-fidelity.md"),
    },
];

fn builtins() -> &'static [BuiltinSkill] {
    static BUILTINS: OnceLock<Vec<BuiltinSkill>> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        [
            (
                include_str!("../../../assets/skills/album-cleanup/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/artist-normalization/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/import-new-music/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/library-health-check/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/metadata-lookup/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/tag-conventions/SKILL.md"),
                TAG_CONVENTIONS_RESOURCES,
            ),
            (
                include_str!("../../../assets/skills/transcode-for-device/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/audio-forensics/SKILL.md"),
                &[][..],
            ),
            (
                include_str!("../../../assets/skills/headphone-eq-tuning/SKILL.md"),
                &[][..],
            ),
        ]
        .into_iter()
        .map(|(raw, resources)| {
            BUILTIN_PARSE_COUNT.fetch_add(1, Ordering::AcqRel);
            BuiltinSkill {
                raw,
                parsed: parse_skill(raw).expect("valid bundled SKILL.md"),
                resources,
            }
        })
        .collect()
    })
}

impl BuiltinSkill {
    fn summary(&self) -> SkillSummary {
        SkillSummary {
            name: self.parsed.name.clone(),
            display_name: extract_display_name_from_metadata(&self.parsed.metadata),
            description: self.parsed.description.clone(),
            source: SkillSourceKind::Builtin,
            enabled: true,
            overridden: false,
            license: self.parsed.license.clone(),
            compatibility: self.parsed.compatibility.clone(),
            allowed_tools: self.parsed.allowed_tools.clone(),
            remote_url: None,
            refresh_schedule: None,
            last_synced_at: None,
            last_error: None,
            resources: self
                .resources
                .iter()
                .map(|resource| resource.path.to_owned())
                .collect(),
            warnings: Vec::new(),
        }
    }
}

fn default_builtin_names() -> &'static HashSet<&'static str> {
    static NAMES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        builtins()
            .iter()
            .map(|skill| skill.parsed.name.as_str())
            .collect()
    })
}

fn is_builtin_name(name: &str) -> bool {
    default_builtin_names().contains(name)
}

fn default_builtin_summaries() -> &'static [SkillSummary] {
    static SUMMARIES: OnceLock<Vec<SkillSummary>> = OnceLock::new();
    SUMMARIES.get_or_init(|| {
        let mut out: Vec<SkillSummary> = builtins().iter().map(BuiltinSkill::summary).collect();
        out.sort_by(|left, right| left.name.cmp(&right.name));
        out
    })
}

fn load_skill_tool_name() -> &'static ToolName {
    static NAME: OnceLock<ToolName> = OnceLock::new();
    NAME.get_or_init(|| ToolName::new("load_skill").expect("valid load_skill name"))
}

fn read_skill_resource_tool_name() -> &'static ToolName {
    static NAME: OnceLock<ToolName> = OnceLock::new();
    NAME.get_or_init(|| {
        ToolName::new("read_skill_resource").expect("valid read_skill_resource name")
    })
}

fn unstructured_load_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        json!({
            "type": "object",
            "properties": { "name": { "type": "string", "minLength": 1 } },
            "required": ["name"]
        })
    })
}

fn default_structured_load_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| structured_load_schema_for(default_builtin_summaries()))
}

fn structured_load_schema_for(catalog: &[SkillSummary]) -> Value {
    json!({
        "type": "object",
        "properties": {
            "name": {
                "type": "string",
                "enum": catalog.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>()
            }
        },
        "required": ["name"]
    })
}

fn read_skill_resource_schema() -> &'static Value {
    static SCHEMA: OnceLock<Value> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        json!({
            "type": "object",
            "properties": {
                "skill": { "type": "string" },
                "path": { "type": "string" }
            },
            "required": ["skill", "path"]
        })
    })
}

fn is_default_builtin_catalog(catalog: &[SkillSummary]) -> bool {
    let defaults = default_builtin_summaries();
    catalog.len() == defaults.len()
        && catalog.iter().zip(defaults).all(|(actual, default)| {
            actual.source == SkillSourceKind::Builtin
                && !actual.overridden
                && actual.enabled
                && actual.name == default.name
        })
}

#[derive(Debug, Clone)]
pub struct ParsedSkill {
    pub name: String,
    pub description: String,
    pub license: Option<String>,
    pub compatibility: Option<String>,
    pub metadata: BTreeMapJson,
    pub allowed_tools: Vec<String>,
    pub body: String,
    pub warnings: Vec<String>,
}

pub type BTreeMapJson = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillIssue {
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SkillsService {
    db: LibraryDatabase,
    secrets: Option<SecretStore>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtraFrontmatter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compatibility: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    metadata: BTreeMapJson,
}

#[derive(Clone)]
struct StoredSkillRow {
    name: String,
    source: SkillSourceKind,
    display_name: Option<String>,
    description: String,
    allowed_tools: Vec<String>,
    extra: ExtraFrontmatter,
    markdown_body: String,
    enabled: bool,
    remote_url: Option<String>,
    refresh_schedule: Option<SkillRefreshSchedule>,
    etag: Option<String>,
    last_synced_at: Option<String>,
    last_error: Option<String>,
}

impl StoredSkillRow {
    fn into_summary(self, resources: Vec<String>) -> SkillSummary {
        SkillSummary {
            name: self.name,
            display_name: self.display_name,
            description: self.description,
            source: self.source,
            enabled: self.enabled,
            overridden: false,
            license: self.extra.license,
            compatibility: self.extra.compatibility,
            allowed_tools: self.allowed_tools,
            remote_url: self.remote_url,
            refresh_schedule: self.refresh_schedule,
            last_synced_at: self.last_synced_at,
            last_error: self.last_error,
            resources,
            warnings: Vec::new(),
        }
    }

    fn into_detail(self, resources: Vec<String>) -> SkillDetail {
        let raw_markdown = render_skill_markdown_with_extra(
            &self.name,
            self.display_name.as_deref(),
            &self.description,
            &self.allowed_tools,
            Some(&self.extra),
            &self.markdown_body,
        );
        let body = self.markdown_body.clone();
        let summary = self.into_summary(resources);
        SkillDetail {
            summary,
            body,
            raw_markdown,
        }
    }
}

fn builtin_detail(name: &str, builtin: Option<&BuiltinSkill>) -> ServiceResult<SkillDetail> {
    let Some(builtin) = builtin else {
        return Err(ServiceError::not_found(format!(
            "Skill \"{name}\" was not found"
        )));
    };
    Ok(SkillDetail {
        summary: builtin.summary(),
        body: builtin.parsed.body.clone(),
        raw_markdown: builtin.raw.to_owned(),
    })
}

pub(crate) struct SkillsIntegration {
    pub tools: Vec<DynamicTool>,
    pub instructions: String,
    pub state: Value,
}

impl SkillsService {
    /// Creates a SQLite-backed [`SkillsService`], performing a one-time idempotent import of any
    /// legacy `<data_dir>/skills/*/SKILL.md` user skills directory if present.
    pub fn new(db: LibraryDatabase, legacy_data_dir: impl AsRef<Path>) -> Self {
        let svc = Self { db, secrets: None };
        let legacy_skills_dir = legacy_data_dir.as_ref().join("skills");
        if let Err(error) = svc.ensure_legacy_disk_skills_imported(&legacy_skills_dir) {
            tracing::warn!(%error, "failed one-time legacy skills import");
        }
        svc
    }

    /// Creates a pure SQLite-backed [`SkillsService`] without scanning a legacy filesystem folder.
    pub fn new_sqlite(db: LibraryDatabase) -> Self {
        Self { db, secrets: None }
    }

    /// Creates a SQLite-backed [`SkillsService`] wired to `secrets` (so remote skill sync can
    /// authenticate against a custom global proxy) and optionally imports a legacy `data_dir`.
    pub fn with_secrets(
        db: LibraryDatabase,
        secrets: SecretStore,
        legacy_data_dir: Option<&Path>,
    ) -> Self {
        let svc = Self {
            db,
            secrets: Some(secrets),
        };
        if let Some(data_dir) = legacy_data_dir {
            let legacy_skills_dir = data_dir.join("skills");
            if let Err(error) = svc.ensure_legacy_disk_skills_imported(&legacy_skills_dir) {
                tracing::warn!(%error, "failed one-time legacy skills import");
            }
        }
        svc
    }

    pub fn database(&self) -> &LibraryDatabase {
        &self.db
    }

    /// Performs a one-time idempotent import of legacy `<skills_dir>/*/SKILL.md` directories into
    /// SQLite `skills` & `skill_resources`. Subsequent calls on the same database are no-ops.
    pub fn ensure_legacy_disk_skills_imported(
        &self,
        legacy_skills_dir: &Path,
    ) -> ServiceResult<usize> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let already_imported = self.db.with_conn(|conn| {
            Ok(shared_rows::get_setting(conn, LEGACY_IMPORT_MARKER_KEY)?.is_some())
        })?;
        if already_imported {
            return Ok(0);
        }

        let candidates = scan_legacy_disk_skills(legacy_skills_dir);
        let now = rv_core::now_iso();
        let imported = self.db.with_transaction(|tx| {
            if shared_rows::get_setting(tx, LEGACY_IMPORT_MARKER_KEY)?.is_some() {
                return Ok(0);
            }
            let legacy_disabled: HashSet<String> =
                shared_rows::get_setting(tx, LEGACY_DISABLED_KEY)?
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                    .unwrap_or_default()
                    .into_iter()
                    .collect();

            let mut count = 0usize;
            for item in candidates {
                if is_builtin_name(&item.parsed.name) {
                    continue;
                }
                let enabled = !legacy_disabled.contains(&item.parsed.name);
                let display_name = extract_display_name_from_metadata(&item.parsed.metadata);
                let extra = ExtraFrontmatter {
                    license: item.parsed.license,
                    compatibility: item.parsed.compatibility,
                    metadata: item.parsed.metadata,
                };
                let extra_json = serde_json::to_string(&extra).ok();
                let tools_json = serde_json::to_string(&item.parsed.allowed_tools)
                    .unwrap_or_else(|_| "[]".to_owned());
                let inserted = tx
                    .prepare_cached(
                        r#"INSERT OR IGNORE INTO "skills"
                           ("name", "source", "display_name", "description", "allowed_tools_json",
                            "extra_frontmatter_json", "markdown_body", "enabled", "updated_at")
                           VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
                    )?
                    .execute((
                        &item.parsed.name,
                        display_name.as_deref(),
                        item.parsed.description.trim(),
                        &tools_json,
                        extra_json.as_deref(),
                        &item.parsed.body,
                        i64::from(enabled),
                        &now,
                    ))?;
                if inserted > 0 {
                    for (rel_path, content) in item.resources {
                        tx.prepare_cached(
                            r#"INSERT OR REPLACE INTO "skill_resources"
                               ("skill_name", "rel_path", "content")
                               VALUES (?1, ?2, ?3)"#,
                        )?
                        .execute((
                            &item.parsed.name,
                            &rel_path,
                            &content,
                        ))?;
                    }
                    count += 1;
                }
            }
            shared_rows::put_setting(tx, LEGACY_IMPORT_MARKER_KEY, "1")?;
            Ok(count)
        })?;
        Ok(imported)
    }

    pub fn list(&self) -> ServiceResult<Vec<SkillSummary>> {
        let (rows, mut resources_by_skill) = self.db.with_conn(|conn| {
            let rows = load_all_stored_skills_on(conn)?;
            if rows.is_empty() {
                return Ok((Vec::new(), HashMap::new()));
            }
            let resources = load_all_skill_resource_paths_on(conn)?;
            Ok((rows, resources))
        })?;
        if rows.is_empty() {
            return Ok(default_builtin_summaries().to_vec());
        }
        let mut summaries = Vec::with_capacity(builtins().len() + rows.len());
        for builtin in builtins() {
            summaries.push(builtin.summary());
        }
        for row in rows {
            let res = resources_by_skill.remove(&row.name).unwrap_or_default();
            summaries.push(row.into_summary(res));
        }
        summaries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(summaries)
    }

    pub fn get(&self, name: &str) -> ServiceResult<SkillDetail> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        if let Some(builtin) = builtins().iter().find(|skill| skill.parsed.name == clean) {
            return builtin_detail(clean, Some(builtin));
        }
        let found = self.db.with_conn(|conn| {
            let Some(row) = load_stored_skill_on(conn, clean)? else {
                return Ok(None);
            };
            let resources = load_skill_resource_paths_on(conn, clean)?;
            Ok(Some(row.into_detail(resources)))
        })?;
        found.ok_or_else(|| ServiceError::not_found(format!("Skill \"{clean}\" was not found")))
    }

    /// Returns a built-in skill by `name`.
    pub fn get_builtin(&self, name: &str) -> ServiceResult<SkillDetail> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        let builtin = builtins().iter().find(|skill| skill.parsed.name == clean);
        builtin_detail(clean, builtin)
    }

    /// Creates a new `SkillSourceKind::User` skill in SQLite.
    pub fn create_user_skill(&self, input: SaveUserSkillInput) -> ServiceResult<SkillDetail> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let validated = validate_user_skill_input(&input)?;
        if is_builtin_name(&validated.name) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{}\" is read-only and cannot be overwritten",
                validated.name
            )));
        }
        let now = rv_core::now_iso();
        let tools_json =
            serde_json::to_string(&validated.allowed_tools).unwrap_or_else(|_| "[]".to_owned());

        let exists = self.db.with_transaction(|tx| {
            if skill_row_exists_on(tx, &validated.name)? {
                return Ok(true);
            }
            tx.prepare_cached(
                r#"INSERT INTO "skills"
                   ("name", "source", "display_name", "description", "allowed_tools_json",
                    "extra_frontmatter_json", "markdown_body", "enabled", "updated_at")
                   VALUES (?1, 'user', ?2, ?3, ?4, NULL, ?5, ?6, ?7)"#,
            )?
            .execute((
                &validated.name,
                validated.display_name.as_deref(),
                &validated.description,
                &tools_json,
                &validated.markdown_body,
                i64::from(validated.enabled),
                &now,
            ))?;
            Ok(false)
        })?;
        if exists {
            return Err(ServiceError::already_exists(format!(
                "Skill \"{}\" already exists",
                validated.name
            )));
        }
        self.get(&validated.name)
    }

    /// Updates an existing `SkillSourceKind::User` skill in SQLite (supporting rename via
    /// `original_name -> name`). Rejects edits on `Builtin` and `Remote` skills.
    pub fn update_user_skill(&self, input: SaveUserSkillInput) -> ServiceResult<SkillDetail> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let validated = validate_user_skill_input(&input)?;
        let target_name = input
            .original_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&validated.name)
            .to_owned();

        if is_builtin_name(&target_name) || is_builtin_name(&validated.name) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{}\" is read-only and cannot be modified",
                if is_builtin_name(&target_name) {
                    &target_name
                } else {
                    &validated.name
                }
            )));
        }

        let now = rv_core::now_iso();
        let tools_json =
            serde_json::to_string(&validated.allowed_tools).unwrap_or_else(|_| "[]".to_owned());

        enum Outcome {
            NotFound,
            RemoteReadOnly,
            NameConflict,
            Updated,
        }

        let outcome = self.db.with_transaction(|tx| {
            let Some(existing) = load_stored_skill_on(tx, &target_name)? else {
                return Ok(Outcome::NotFound);
            };
            if existing.source != SkillSourceKind::User {
                return Ok(Outcome::RemoteReadOnly);
            }
            if validated.name != target_name && skill_row_exists_on(tx, &validated.name)? {
                return Ok(Outcome::NameConflict);
            }
            if validated.name == target_name {
                tx.prepare_cached(
                    r#"UPDATE "skills"
                       SET "display_name" = ?1, "description" = ?2, "allowed_tools_json" = ?3,
                           "markdown_body" = ?4, "enabled" = ?5, "updated_at" = ?6
                       WHERE "name" = ?7 AND "source" = 'user'"#,
                )?
                .execute((
                    validated.display_name.as_deref(),
                    &validated.description,
                    &tools_json,
                    &validated.markdown_body,
                    i64::from(validated.enabled),
                    &now,
                    &target_name,
                ))?;
            } else {
                let extra_json = serde_json::to_string(&existing.extra).ok();
                let resources = load_skill_resources_full_on(tx, &target_name)?;
                tx.prepare_cached(
                    r#"INSERT INTO "skills"
                       ("name", "source", "display_name", "description", "allowed_tools_json",
                        "extra_frontmatter_json", "markdown_body", "enabled", "updated_at")
                       VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
                )?
                .execute((
                    &validated.name,
                    validated.display_name.as_deref(),
                    &validated.description,
                    &tools_json,
                    extra_json.as_deref(),
                    &validated.markdown_body,
                    i64::from(validated.enabled),
                    &now,
                ))?;
                for (rel_path, content) in resources {
                    tx.prepare_cached(
                        r#"INSERT INTO "skill_resources" ("skill_name", "rel_path", "content")
                           VALUES (?1, ?2, ?3)"#,
                    )?
                    .execute((&validated.name, &rel_path, &content))?;
                }
                tx.prepare_cached(r#"DELETE FROM "skills" WHERE "name" = ?1"#)?
                    .execute([&target_name])?;
            }
            Ok(Outcome::Updated)
        })?;

        match outcome {
            Outcome::NotFound => Err(ServiceError::not_found(format!(
                "User skill \"{target_name}\" was not found"
            ))),
            Outcome::RemoteReadOnly => Err(ServiceError::conflict(format!(
                "Remote skill \"{target_name}\" is read-only and cannot be edited"
            ))),
            Outcome::NameConflict => Err(ServiceError::already_exists(format!(
                "Skill \"{}\" already exists",
                validated.name
            ))),
            Outcome::Updated => self.get(&validated.name),
        }
    }

    /// Unified RPC save helper (`skills.saveUser`): creates when `original_name` is `None`,
    /// updates when `original_name` is `Some`.
    pub fn save_user_skill(&self, input: SaveUserSkillInput) -> ServiceResult<SkillDetail> {
        if input
            .original_name
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            self.update_user_skill(input)
        } else {
            self.create_user_skill(input)
        }
    }

    /// Stores or replaces a bundled resource (`references/*` or `assets/*`) on a `User` skill in SQLite.
    pub fn set_user_skill_resource(
        &self,
        skill_name: &str,
        rel_path: &str,
        content: &[u8],
    ) -> ServiceResult<()> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean_name = skill_name.trim();
        validate_resource_rel_path(clean_name, rel_path)?;
        if !rel_path.starts_with("references/") && !rel_path.starts_with("assets/") {
            return Err(ServiceError::invalid_arg(
                "Skill resource path must be under references/ or assets/",
            ));
        }
        if is_builtin_name(clean_name) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{clean_name}\" is read-only"
            )));
        }
        enum Outcome {
            NotFound,
            NotUser,
            Saved,
        }
        let outcome = self.db.with_transaction(|tx| {
            let Some(existing) = load_stored_skill_on(tx, clean_name)? else {
                return Ok(Outcome::NotFound);
            };
            if existing.source != SkillSourceKind::User {
                return Ok(Outcome::NotUser);
            }
            tx.prepare_cached(
                r#"INSERT OR REPLACE INTO "skill_resources" ("skill_name", "rel_path", "content")
                   VALUES (?1, ?2, ?3)"#,
            )?
            .execute((clean_name, rel_path, content))?;
            Ok(Outcome::Saved)
        })?;
        match outcome {
            Outcome::NotFound => Err(ServiceError::not_found(format!(
                "User skill \"{clean_name}\" was not found"
            ))),
            Outcome::NotUser => Err(ServiceError::conflict(format!(
                "Remote skill \"{clean_name}\" is read-only"
            ))),
            Outcome::Saved => Ok(()),
        }
    }

    /// Deletes a `User` or `Remote` skill from SQLite (`ON DELETE CASCADE` removes `skill_resources`).
    /// Rejects deleting `Builtin` skills.
    pub fn delete_skill(&self, name: &str) -> ServiceResult<()> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        if is_builtin_name(clean) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{clean}\" is read-only and cannot be deleted"
            )));
        }
        if !name_ok(clean) {
            return Err(ServiceError::invalid_arg(format!(
                "Invalid skill name: {name}"
            )));
        }
        let deleted = self.db.with_conn(|conn| {
            Ok(conn
                .prepare_cached(r#"DELETE FROM "skills" WHERE "name" = ?1"#)?
                .execute([clean])?)
        })?;
        if deleted == 0 {
            return Err(ServiceError::not_found(format!(
                "Skill \"{clean}\" was not found"
            )));
        }
        Ok(())
    }

    /// Alias for [`Self::delete_skill`] matching `skills.remove`.
    pub fn remove(&self, name: &str) -> ServiceResult<()> {
        self.delete_skill(name)
    }

    /// Toggles `enabled` on a `User` or `Remote` skill in SQLite.
    /// Rejects disabling/toggling `Builtin` skills (`Builtin` is always enabled).
    pub fn set_skill_enabled(&self, name: &str, enabled: bool) -> ServiceResult<SkillSummary> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        if is_builtin_name(clean) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{clean}\" is read-only and always enabled"
            )));
        }
        let now = rv_core::now_iso();
        let updated = self.db.with_conn(|conn| {
            Ok(conn
                .prepare_cached(
                    r#"UPDATE "skills" SET "enabled" = ?1, "updated_at" = ?2 WHERE "name" = ?3"#,
                )?
                .execute((i64::from(enabled), &now, clean))?)
        })?;
        if updated == 0 {
            return Err(ServiceError::not_found(format!(
                "Skill \"{clean}\" was not found"
            )));
        }
        Ok(self.get(clean)?.summary)
    }

    /// Alias for [`Self::set_skill_enabled`] matching `skills.setEnabled`.
    pub fn set_enabled(&self, name: &str, enabled: bool) -> ServiceResult<SkillSummary> {
        self.set_skill_enabled(name, enabled)
    }

    /// Fetches a remote `SKILL.md` (or `.zip` skill archive) via the active global proxy and
    /// persists it as a read-only `SkillSourceKind::Remote` row in SQLite.
    pub async fn add_remote_skill(
        &self,
        remote_url: &str,
        refresh_schedule: SkillRefreshSchedule,
    ) -> ServiceResult<SkillDetail> {
        let normalized_url = normalize_and_validate_remote_skill_url(remote_url)?;
        let bundle = match self.download_remote_bundle(&normalized_url, None).await? {
            RemoteFetchOutcome::Updated(bundle) => bundle,
            RemoteFetchOutcome::NotModified => {
                return Err(ServiceError::network_error(
                    "Remote skill server unexpectedly returned 304 without If-None-Match",
                ));
            }
        };

        if is_builtin_name(&bundle.parsed.name) {
            return Err(ServiceError::conflict(format!(
                "Remote skill \"{}\" collides with a read-only built-in skill",
                bundle.parsed.name
            )));
        }

        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let now = rv_core::now_iso();
        let display_name = extract_display_name_from_metadata(&bundle.parsed.metadata);
        let extra = ExtraFrontmatter {
            license: bundle.parsed.license.clone(),
            compatibility: bundle.parsed.compatibility.clone(),
            metadata: bundle.parsed.metadata.clone(),
        };
        let extra_json = serde_json::to_string(&extra).ok();
        let tools_json =
            serde_json::to_string(&bundle.parsed.allowed_tools).unwrap_or_else(|_| "[]".to_owned());

        let exists = self.db.with_transaction(|tx| {
            if skill_row_exists_on(tx, &bundle.parsed.name)? {
                return Ok(true);
            }
            tx.prepare_cached(
                r#"INSERT INTO "skills"
                   ("name", "source", "display_name", "description", "allowed_tools_json",
                    "extra_frontmatter_json", "markdown_body", "enabled", "remote_url",
                    "refresh_schedule", "etag", "last_synced_at", "last_error", "updated_at")
                   VALUES (?1, 'remote', ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8, ?9, ?10, NULL, ?10)"#,
            )?
            .execute((
                &bundle.parsed.name,
                display_name.as_deref(),
                bundle.parsed.description.trim(),
                &tools_json,
                extra_json.as_deref(),
                &bundle.parsed.body,
                &normalized_url,
                refresh_schedule.as_str(),
                bundle.etag.as_deref(),
                &now,
            ))?;
            for (rel_path, content) in &bundle.resources {
                tx.prepare_cached(
                    r#"INSERT INTO "skill_resources" ("skill_name", "rel_path", "content")
                       VALUES (?1, ?2, ?3)"#,
                )?
                .execute((&bundle.parsed.name, rel_path, content))?;
            }
            Ok(false)
        })?;

        if exists {
            return Err(ServiceError::already_exists(format!(
                "Skill \"{}\" already exists",
                bundle.parsed.name
            )));
        }
        self.get(&bundle.parsed.name)
    }

    /// RPC wrapper (`skills.fetchRemote`) around [`Self::add_remote_skill`].
    pub async fn fetch_remote_skill(
        &self,
        input: FetchRemoteSkillInput,
    ) -> ServiceResult<SkillDetail> {
        self.add_remote_skill(&input.url, input.refresh_schedule)
            .await
    }

    /// Refreshes an existing `SkillSourceKind::Remote` skill using conditional `ETag` GET over the
    /// active global proxy, recording `last_synced_at` or `last_error` in SQLite.
    pub async fn sync_remote_skill(&self, name: &str) -> ServiceResult<SkillDetail> {
        let clean = name.trim().to_owned();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        if is_builtin_name(&clean) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{clean}\" cannot be synced remotely"
            )));
        }
        let existing = self
            .db
            .with_conn(|conn| load_stored_skill_on(conn, &clean))?
            .ok_or_else(|| ServiceError::not_found(format!("Skill \"{clean}\" was not found")))?;
        if existing.source != SkillSourceKind::Remote {
            return Err(ServiceError::conflict(format!(
                "User skill \"{clean}\" is not a remote skill"
            )));
        }
        let remote_url = existing.remote_url.clone().ok_or_else(|| {
            ServiceError::skill_invalid(format!("Remote skill \"{clean}\" has no remote_url"))
        })?;

        match self
            .download_remote_bundle(&remote_url, existing.etag.as_deref())
            .await
        {
            Ok(RemoteFetchOutcome::NotModified) => {
                let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
                let now = rv_core::now_iso();
                self.db.with_conn(|conn| {
                    conn.prepare_cached(
                        r#"UPDATE "skills"
                           SET "last_synced_at" = ?1, "last_error" = NULL, "updated_at" = ?1
                           WHERE "name" = ?2 AND "source" = 'remote'"#,
                    )?
                    .execute((&now, &clean))?;
                    Ok(())
                })?;
                self.get(&clean)
            }
            Ok(RemoteFetchOutcome::Updated(bundle)) => {
                if bundle.parsed.name != clean {
                    let err = ServiceError::skill_invalid(format!(
                        "Remote skill name mismatch: expected \"{clean}\", got \"{}\"",
                        bundle.parsed.name
                    ));
                    self.record_remote_sync_error(&clean, err.message());
                    return Err(err);
                }
                let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
                let now = rv_core::now_iso();
                let display_name = extract_display_name_from_metadata(&bundle.parsed.metadata);
                let extra = ExtraFrontmatter {
                    license: bundle.parsed.license,
                    compatibility: bundle.parsed.compatibility,
                    metadata: bundle.parsed.metadata,
                };
                let extra_json = serde_json::to_string(&extra).ok();
                let tools_json = serde_json::to_string(&bundle.parsed.allowed_tools)
                    .unwrap_or_else(|_| "[]".to_owned());
                let next_etag = bundle.etag.or(existing.etag);
                self.db.with_transaction(|tx| {
                    tx.prepare_cached(
                        r#"UPDATE "skills"
                           SET "display_name" = ?1, "description" = ?2, "allowed_tools_json" = ?3,
                               "extra_frontmatter_json" = ?4, "markdown_body" = ?5, "etag" = ?6,
                               "last_synced_at" = ?7, "last_error" = NULL, "updated_at" = ?7
                           WHERE "name" = ?8 AND "source" = 'remote'"#,
                    )?
                    .execute((
                        display_name.as_deref(),
                        bundle.parsed.description.trim(),
                        &tools_json,
                        extra_json.as_deref(),
                        &bundle.parsed.body,
                        next_etag.as_deref(),
                        &now,
                        &clean,
                    ))?;
                    tx.prepare_cached(r#"DELETE FROM "skill_resources" WHERE "skill_name" = ?1"#)?
                        .execute([&clean])?;
                    for (rel_path, content) in &bundle.resources {
                        tx.prepare_cached(
                            r#"INSERT INTO "skill_resources" ("skill_name", "rel_path", "content")
                               VALUES (?1, ?2, ?3)"#,
                        )?
                        .execute((&clean, rel_path, content))?;
                    }
                    Ok(())
                })?;
                self.get(&clean)
            }
            Err(err) => {
                self.record_remote_sync_error(&clean, err.message());
                Err(err)
            }
        }
    }

    /// Updates `refresh_schedule` for a `SkillSourceKind::Remote` skill.
    pub fn update_remote_skill_schedule(
        &self,
        name: &str,
        refresh_schedule: SkillRefreshSchedule,
    ) -> ServiceResult<SkillSummary> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::invalid_arg("Skill name must not be empty"));
        }
        if is_builtin_name(clean) {
            return Err(ServiceError::conflict(format!(
                "Built-in skill \"{clean}\" does not support remote sync schedules"
            )));
        }
        let now = rv_core::now_iso();
        enum Outcome {
            NotFound,
            NotRemote,
            Updated,
        }
        let outcome = self.db.with_transaction(|tx| {
            let Some(existing) = load_stored_skill_on(tx, clean)? else {
                return Ok(Outcome::NotFound);
            };
            if existing.source != SkillSourceKind::Remote {
                return Ok(Outcome::NotRemote);
            }
            tx.prepare_cached(
                r#"UPDATE "skills" SET "refresh_schedule" = ?1, "updated_at" = ?2 WHERE "name" = ?3"#,
            )?
            .execute((refresh_schedule.as_str(), &now, clean))?;
            Ok(Outcome::Updated)
        })?;
        match outcome {
            Outcome::NotFound => Err(ServiceError::not_found(format!(
                "Skill \"{clean}\" was not found"
            ))),
            Outcome::NotRemote => Err(ServiceError::conflict(format!(
                "User skill \"{clean}\" is not a remote skill"
            ))),
            Outcome::Updated => Ok(self.get(clean)?.summary),
        }
    }

    /// RPC wrapper (`skills.updateRemoteSync`) around [`Self::update_remote_skill_schedule`].
    pub fn update_remote_sync(
        &self,
        input: UpdateRemoteSkillSyncInput,
    ) -> ServiceResult<SkillSummary> {
        self.update_remote_skill_schedule(&input.name, input.refresh_schedule)
    }

    /// Syncs all `Remote` skills whose `refresh_schedule` is currently due (`is_startup` triggers
    /// `OnStartup` skills in addition to overdue `Every6Hours` / `Daily` / `Weekly` skills).
    pub async fn sync_due_remote_skills(
        &self,
        is_startup: bool,
    ) -> ServiceResult<Vec<SkillSummary>> {
        let now = Utc::now();
        let due_names: Vec<String> = self.db.with_conn(|conn| {
            let rows = load_all_stored_skills_on(conn)?;
            Ok(rows
                .into_iter()
                .filter(|row| {
                    row.source == SkillSourceKind::Remote
                        && row.enabled
                        && is_remote_skill_due(
                            row.refresh_schedule.unwrap_or_default(),
                            row.last_synced_at.as_deref(),
                            is_startup,
                            now,
                        )
                })
                .map(|row| row.name)
                .collect())
        })?;

        let mut updated = Vec::with_capacity(due_names.len());
        for skill_name in due_names {
            match self.sync_remote_skill(&skill_name).await {
                Ok(detail) => updated.push(detail.summary),
                Err(error) => {
                    tracing::warn!(skill = %skill_name, %error, "scheduled remote skill sync failed");
                    if let Ok(detail) = self.get(&skill_name) {
                        updated.push(detail.summary);
                    }
                }
            }
        }
        Ok(updated)
    }

    /// Lists the 4 built-in chat slash commands (`/compact`, `/new`, `/undo`, `/clear`) followed
    /// by all currently enabled skills (`/<skill-name>`).
    pub fn list_slash_commands(&self) -> ServiceResult<Vec<ChatSlashCommandEntry>> {
        let mut entries = builtin_slash_commands();
        for skill in self.enabled_skills(None)? {
            entries.push(ChatSlashCommandEntry {
                trigger: format!("/{}", skill.name),
                name: skill.name,
                display_name: skill.display_name,
                description: skill.description,
                kind: ChatSlashCommandKind::Skill,
                skill_source: Some(skill.source),
            });
        }
        Ok(entries)
    }

    pub fn prompt_block(&self, only: Option<&[String]>) -> ServiceResult<String> {
        let skills = self.enabled_skills(only)?;
        if skills.is_empty() {
            return Ok(String::new());
        }
        if is_default_builtin_catalog(&skills) {
            static DEFAULT_PROMPT_BLOCK: OnceLock<String> = OnceLock::new();
            return Ok(DEFAULT_PROMPT_BLOCK
                .get_or_init(|| render_prompt_block(default_builtin_summaries()))
                .clone());
        }
        Ok(render_prompt_block(&skills))
    }

    pub fn tools(&self, only: Option<&[String]>) -> ServiceResult<Vec<DynamicTool>> {
        self.build_tools(only, &self.enabled_skills(only)?, None)
    }

    pub(crate) fn agent_integration(
        &self,
        only: Option<&[String]>,
        provider: ProviderKind,
    ) -> ServiceResult<SkillsIntegration> {
        let catalog = self.enabled_skills(only)?;
        if catalog.is_empty() {
            static EMPTY_STATE: OnceLock<Value> = OnceLock::new();
            return Ok(SkillsIntegration {
                tools: Vec::new(),
                instructions: String::new(),
                state: EMPTY_STATE
                    .get_or_init(|| json!({"catalog": [], "activated": []}))
                    .clone(),
            });
        }
        if is_default_builtin_catalog(&catalog) {
            static DEFAULT_INSTR_ANTHROPIC: OnceLock<String> = OnceLock::new();
            static DEFAULT_INSTR_OTHER: OnceLock<String> = OnceLock::new();
            static DEFAULT_STATE: OnceLock<Value> = OnceLock::new();
            let instructions = if provider == ProviderKind::Anthropic {
                DEFAULT_INSTR_ANTHROPIC
                    .get_or_init(|| {
                        render_agent_instructions(
                            default_builtin_summaries(),
                            ProviderKind::Anthropic,
                        )
                        .expect("default built-in skills fit token budget")
                    })
                    .clone()
            } else {
                DEFAULT_INSTR_OTHER
                    .get_or_init(|| {
                        render_agent_instructions(default_builtin_summaries(), ProviderKind::Openai)
                            .expect("default built-in skills fit token budget")
                    })
                    .clone()
            };
            let state = DEFAULT_STATE
                .get_or_init(|| render_skill_state(default_builtin_summaries()))
                .clone();
            let tools = self.build_tools(only, &catalog, Some(Arc::default()))?;
            return Ok(SkillsIntegration {
                tools,
                instructions,
                state,
            });
        }
        let instructions = render_agent_instructions(&catalog, provider)?;
        let state = render_skill_state(&catalog);
        let tools = self.build_tools(only, &catalog, Some(Arc::default()))?;
        Ok(SkillsIntegration {
            tools,
            instructions,
            state,
        })
    }

    fn build_tools(
        &self,
        only: Option<&[String]>,
        catalog: &[SkillSummary],
        activated: Option<Arc<Mutex<HashSet<String>>>>,
    ) -> ServiceResult<Vec<DynamicTool>> {
        if catalog.is_empty() {
            return Ok(Vec::new());
        }
        let structured = activated.is_some();
        let load_schema = if !structured {
            unstructured_load_schema().clone()
        } else if is_default_builtin_catalog(catalog) {
            default_structured_load_schema().clone()
        } else {
            structured_load_schema_for(catalog)
        };
        let only_owned = only.map(|names| names.to_vec());
        let db = self.db.clone();
        let load = {
            let db = db.clone();
            let only_owned = only_owned.clone();
            DynamicTool::new(
                load_skill_tool_name().clone(),
                "Activate an available skill by name. Returns its full instructions plus a list of any bundled resources and scripts.",
                load_schema,
                move |args| {
                    let db = db.clone();
                    let only_owned = only_owned.clone();
                    let activated = activated.clone();
                    Box::pin(async move {
                        let name = args
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        if name.is_empty() {
                            return Err(ToolExecutionError::invalid_args("name is required"));
                        }
                        let service = SkillsService::new_sqlite(db);
                        let detail =
                            get_allowed_skill_detail(&service, only_owned.as_deref(), &name)?;
                        let activated = activated
                            .as_ref()
                            .map(|active| crate::lock_unpoisoned(active, "activated skills"));
                        if activated
                            .as_ref()
                            .is_some_and(|active| active.contains(&name))
                        {
                            return Ok(ToolOutput::json(json!({
                                "skill": name,
                                "content": "(already loaded earlier in this conversation — reuse the prior content)",
                                "resources": [],
                                "scripts": []
                            })));
                        }
                        if let Some(mut activated) = activated {
                            let mut result = json!({
                                "skill": name,
                                "content": detail.body.trim(),
                                "resources": detail.summary.resources.iter().filter(|path| {
                                    path.starts_with("references/") || path.starts_with("assets/")
                                }).collect::<Vec<_>>(),
                                "scripts": Vec::<Value>::new(),
                            });
                            if let Some(compatibility) = detail.summary.compatibility {
                                result["compatibility"] = json!(compatibility);
                            }
                            activated.insert(name);
                            Ok(ToolOutput::json(result))
                        } else {
                            Ok(ToolOutput::text(detail.body))
                        }
                    })
                },
            )
        };
        let read = DynamicTool::new(
            read_skill_resource_tool_name().clone(),
            "Read a bundled resource file (from references/ or assets/) of an activated skill, by its path relative to the skill root.",
            read_skill_resource_schema().clone(),
            move |args| {
                let db = db.clone();
                let only_owned = only_owned.clone();
                Box::pin(async move {
                    let name = args
                        .get("skill")
                        .or_else(|| args.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    let rel = args
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    if name.is_empty() || rel.is_empty() {
                        return Err(ToolExecutionError::invalid_args(
                            "skill and path are required",
                        ));
                    }
                    let service = SkillsService::new_sqlite(db);
                    let detail = get_allowed_skill_detail(&service, only_owned.as_deref(), &name)?;
                    let under_assets = rel.starts_with("assets/");
                    if structured && !under_assets && !rel.starts_with("references/") {
                        return Err(ToolExecutionError::invalid_args(
                            "Expected a path under references/ or assets/",
                        ));
                    }
                    let content = match detail.summary.source {
                        SkillSourceKind::Builtin => read_builtin_resource(&name, &rel),
                        SkillSourceKind::User | SkillSourceKind::Remote => {
                            service.read_sqlite_resource(&name, &rel)
                        }
                    }
                    .map_err(|error| ToolExecutionError::other(error.message().to_owned()))?;
                    if structured {
                        let (content, encoding) = if under_assets {
                            (STANDARD.encode(content), "base64")
                        } else {
                            (String::from_utf8_lossy(&content).into_owned(), "utf8")
                        };
                        Ok(ToolOutput::json(
                            json!({"skill":name,"path":rel,"content":content,"encoding":encoding}),
                        ))
                    } else {
                        String::from_utf8(content)
                            .map(ToolOutput::text)
                            .map_err(|error| ToolExecutionError::other(error.to_string()))
                    }
                })
            },
        );
        Ok(vec![
            crate::output_cap::bounded_tool(load),
            crate::output_cap::bounded_tool(read),
        ])
    }

    fn read_sqlite_resource(&self, name: &str, rel: &str) -> ServiceResult<Vec<u8>> {
        validate_resource_rel_path(name, rel)?;
        let raw = self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"SELECT "content" FROM "skill_resources"
                   WHERE "skill_name" = ?1 AND "rel_path" = ?2"#,
            )?
            .query_row((name, rel), |r| r.get::<_, Vec<u8>>(0))
            .optional()
            .map_err(rv_db::DatabaseError::from)
        })?;
        let Some(mut bytes) = raw else {
            return Err(ServiceError::not_found("Skill resource was not found"));
        };
        truncate_resource_utf8_safe(&mut bytes);
        Ok(bytes)
    }

    fn enabled_skills(&self, only: Option<&[String]>) -> ServiceResult<Vec<SkillSummary>> {
        let items = self.list()?;
        if only.is_none_or(|names| names.is_empty()) && items.iter().all(|s| s.enabled) {
            return Ok(items);
        }
        let mut chosen = BTreeMap::<String, SkillSummary>::new();
        for skill in items {
            if skill.enabled
                && only.is_none_or(|names| names.is_empty() || names.contains(&skill.name))
            {
                chosen.insert(skill.name.clone(), skill);
            }
        }
        Ok(chosen.into_values().collect())
    }

    fn record_remote_sync_error(&self, name: &str, message: &str) {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let now = rv_core::now_iso();
        let redacted = rv_secrets::redact_sensitive_text(message);
        let _ = self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"UPDATE "skills" SET "last_error" = ?1, "updated_at" = ?2
                   WHERE "name" = ?3 AND "source" = 'remote'"#,
            )?
            .execute((&redacted, &now, name))?;
            Ok(())
        });
    }

    async fn download_remote_bundle(
        &self,
        url: &str,
        etag: Option<&str>,
    ) -> ServiceResult<RemoteFetchOutcome> {
        let global_proxy = load_global_proxy_settings(&self.db)?;
        let client = build_global_http_client(
            &global_proxy,
            self.secrets.as_ref(),
            Some(url),
            reqwest::redirect::Policy::limited(5),
            Some(REMOTE_FETCH_TIMEOUT),
        )?;
        let mut req = client.get(url);
        if let Some(etag) = etag.filter(|e| !e.trim().is_empty()) {
            req = req.header(IF_NONE_MATCH, etag);
        }
        let response = req.send().await.map_err(|err| {
            if err.is_timeout() {
                ServiceError::timeout(format!("Timed out fetching remote skill from {url}"))
            } else {
                ServiceError::network_error(format!(
                    "Failed to fetch remote skill from {url}: {err}"
                ))
            }
        })?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(RemoteFetchOutcome::NotModified);
        }
        if !status.is_success() {
            return Err(ServiceError::network_error(format!(
                "Remote skill URL {url} returned HTTP {status}"
            )));
        }
        let next_etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = response.bytes().await.map_err(|err| {
            ServiceError::network_error(format!("Failed reading remote skill body: {err}"))
        })?;
        if bytes.len() > MAX_REMOTE_SKILL_BYTES {
            return Err(ServiceError::skill_invalid(
                "Remote skill payload exceeds 2 MiB size limit",
            ));
        }

        let is_zip = content_type.contains("application/zip")
            || url.to_ascii_lowercase().ends_with(".zip")
            || bytes.starts_with(b"PK\x03\x04");
        let (parsed, resources) = if is_zip {
            extract_zip_skill_bundle(&bytes)?
        } else {
            let raw = std::str::from_utf8(&bytes).map_err(|_| {
                ServiceError::skill_invalid("Remote SKILL.md response is not valid UTF-8")
            })?;
            let parsed = parse_and_validate_skill_markdown(raw)?;
            (parsed, Vec::new())
        };

        Ok(RemoteFetchOutcome::Updated(Box::new(RemoteSkillBundle {
            parsed,
            resources,
            etag: next_etag,
        })))
    }
}

enum RemoteFetchOutcome {
    NotModified,
    Updated(Box<RemoteSkillBundle>),
}

struct RemoteSkillBundle {
    parsed: ParsedSkill,
    resources: Vec<(String, Vec<u8>)>,
    etag: Option<String>,
}

struct ValidatedUserSkill {
    name: String,
    display_name: Option<String>,
    description: String,
    allowed_tools: Vec<String>,
    markdown_body: String,
    enabled: bool,
}

fn validate_user_skill_input(input: &SaveUserSkillInput) -> ServiceResult<ValidatedUserSkill> {
    let name = input.name.trim().to_owned();
    let description = input.description.trim().to_owned();
    if !name_ok(&name) {
        return Err(ServiceError::skill_invalid(format!(
            "Invalid skill identifier \"{name}\": use lowercase ASCII letters, digits, and hyphens (1–64 chars)"
        )));
    }
    if description.is_empty() {
        return Err(ServiceError::skill_invalid("Skill description is required"));
    }
    if description.chars().count() > 1024 {
        return Err(ServiceError::skill_invalid(
            "Skill description exceeds 1024 characters",
        ));
    }
    let display_name = input
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut allowed_tools = Vec::new();
    for tool in &input.allowed_tools {
        let trimmed = tool.trim();
        if !trimmed.is_empty() && !allowed_tools.iter().any(|existing| existing == trimmed) {
            allowed_tools.push(trimmed.to_owned());
        }
    }
    Ok(ValidatedUserSkill {
        name,
        display_name,
        description,
        allowed_tools,
        markdown_body: input.markdown_body.clone(),
        enabled: input.enabled,
    })
}

fn parse_and_validate_skill_markdown(raw: &str) -> ServiceResult<ParsedSkill> {
    let parsed = parse_skill(raw).map_err(|err| {
        ServiceError::skill_invalid(format!("Invalid SKILL.md frontmatter: {err}"))
    })?;
    let issues = validate_skill(&parsed);
    if !issues.is_empty() {
        return Err(ServiceError::skill_invalid(format!(
            "Skill validation failed: {}",
            issues
                .iter()
                .map(|issue| issue.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    Ok(parsed)
}

fn extract_zip_skill_bundle(bytes: &[u8]) -> ServiceResult<(ParsedSkill, Vec<(String, Vec<u8>)>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|err| {
        ServiceError::skill_invalid(format!("Invalid remote skill ZIP archive: {err}"))
    })?;
    let mut total_uncompressed = 0usize;
    let mut skill_md_raw: Option<(usize, String)> = None;
    let mut raw_entries: Vec<(String, Vec<u8>)> = Vec::new();

    for idx in 0..archive.len() {
        let file = archive.by_index(idx).map_err(|err| {
            ServiceError::skill_invalid(format!("Corrupt entry in skill ZIP archive: {err}"))
        })?;
        if file.is_dir() || file.is_symlink() {
            continue;
        }
        let Some(enclosed) = file.enclosed_name() else {
            return Err(ServiceError::skill_invalid(
                "Remote skill ZIP contains unsafe path traversal entry",
            ));
        };
        let rel = enclosed
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let mut buf = Vec::new();
        file.take(MAX_REMOTE_SKILL_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .map_err(|err| ServiceError::io(err.to_string()))?;
        total_uncompressed = total_uncompressed.saturating_add(buf.len());
        if total_uncompressed > MAX_REMOTE_SKILL_BYTES {
            return Err(ServiceError::skill_invalid(
                "Remote skill ZIP uncompressed contents exceed 2 MiB limit",
            ));
        }
        let depth = rel.matches('/').count();
        if rel == "SKILL.md" || rel.ends_with("/SKILL.md") {
            let text = String::from_utf8(buf).map_err(|_| {
                ServiceError::skill_invalid("SKILL.md inside ZIP is not valid UTF-8")
            })?;
            if skill_md_raw.as_ref().is_none_or(|(best, _)| depth < *best) {
                skill_md_raw = Some((depth, rel.clone()));
                raw_entries.push((rel, text.into_bytes()));
            }
        } else {
            raw_entries.push((rel, buf));
        }
    }

    let Some((_, md_path)) = skill_md_raw else {
        return Err(ServiceError::skill_invalid(
            "Remote skill ZIP archive does not contain SKILL.md",
        ));
    };
    let prefix = md_path.strip_suffix("SKILL.md").unwrap_or("");
    let md_bytes = raw_entries
        .iter()
        .find(|(p, _)| p == &md_path)
        .map(|(_, b)| b.as_slice())
        .unwrap_or_default();
    let md_str = std::str::from_utf8(md_bytes)
        .map_err(|_| ServiceError::skill_invalid("SKILL.md is not valid UTF-8"))?;
    let parsed = parse_and_validate_skill_markdown(md_str)?;

    let mut resources = Vec::new();
    for (full_path, mut content) in raw_entries {
        if full_path == md_path {
            continue;
        }
        let Some(rel) = full_path.strip_prefix(prefix) else {
            continue;
        };
        if (rel.starts_with("references/") || rel.starts_with("assets/"))
            && validate_resource_rel_path(&parsed.name, rel).is_ok()
        {
            truncate_resource_utf8_safe(&mut content);
            resources.push((rel.to_owned(), content));
        }
    }
    resources.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((parsed, resources))
}

fn normalize_and_validate_remote_skill_url(raw: &str) -> ServiceResult<String> {
    let trimmed = raw.trim();
    match remote_skill_url_problem(trimmed) {
        Some(UrlProblem::Required) => {
            return Err(ServiceError::invalid_arg(
                "Remote skill URL must not be empty",
            ));
        }
        Some(UrlProblem::Invalid) => {
            return Err(ServiceError::invalid_arg(format!(
                "Invalid remote skill URL: {trimmed}"
            )));
        }
        Some(UrlProblem::Insecure) => {
            return Err(ServiceError::invalid_arg(
                "Remote skill URL must use HTTPS (plain HTTP is only allowed for loopback hosts)",
            ));
        }
        None => {}
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| ServiceError::invalid_arg(format!("Invalid remote skill URL: {err}")))?;
    // Convenience: rewrite `https://github.com/<owner>/<repo>/blob/<ref>/<path>` to raw content.
    if parsed.host_str() == Some("github.com") {
        let segs: Vec<&str> = parsed
            .path_segments()
            .map(|c| c.collect())
            .unwrap_or_default();
        if segs.len() >= 5 && segs[2] == "blob" {
            let owner = segs[0];
            let repo = segs[1];
            let branch = segs[3];
            let rest = segs[4..].join("/");
            return Ok(format!(
                "https://raw.githubusercontent.com/{owner}/{repo}/{branch}/{rest}"
            ));
        }
    }
    Ok(parsed.to_string())
}

fn is_remote_skill_due(
    schedule: SkillRefreshSchedule,
    last_synced_at: Option<&str>,
    is_startup: bool,
    now: DateTime<Utc>,
) -> bool {
    match schedule {
        SkillRefreshSchedule::Manual => false,
        SkillRefreshSchedule::OnStartup => is_startup,
        SkillRefreshSchedule::Every6Hours => elapsed_exceeds(last_synced_at, now, 6 * 3600),
        SkillRefreshSchedule::Daily => elapsed_exceeds(last_synced_at, now, 24 * 3600),
        SkillRefreshSchedule::Weekly => elapsed_exceeds(last_synced_at, now, 7 * 24 * 3600),
    }
}

fn elapsed_exceeds(last_synced_at: Option<&str>, now: DateTime<Utc>, threshold_secs: i64) -> bool {
    let Some(raw) = last_synced_at else {
        return true;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
        return true;
    };
    now.signed_duration_since(parsed.with_timezone(&Utc))
        .num_seconds()
        >= threshold_secs
}

/// Renders structured skill fields into canonical `SKILL.md` frontmatter + body text.
pub fn render_skill_markdown(
    name: &str,
    display_name: Option<&str>,
    description: &str,
    allowed_tools: &[String],
    markdown_body: &str,
) -> String {
    render_skill_markdown_with_extra(
        name,
        display_name,
        description,
        allowed_tools,
        None,
        markdown_body,
    )
}

fn render_skill_markdown_with_extra(
    name: &str,
    display_name: Option<&str>,
    description: &str,
    allowed_tools: &[String],
    extra: Option<&ExtraFrontmatter>,
    markdown_body: &str,
) -> String {
    let mut out = String::with_capacity(markdown_body.len() + 256);
    out.push_str("---\n");
    out.push_str("name: ");
    out.push_str(name);
    out.push('\n');
    out.push_str("description: ");
    out.push_str(&serde_json::to_string(description).unwrap_or_else(|_| "\"\"".to_owned()));
    out.push('\n');
    if let Some(license) = extra
        .and_then(|e| e.license.as_deref())
        .filter(|s| !s.is_empty())
    {
        out.push_str("license: ");
        out.push_str(&serde_json::to_string(license).unwrap_or_default());
        out.push('\n');
    }
    if let Some(compat) = extra
        .and_then(|e| e.compatibility.as_deref())
        .filter(|s| !s.is_empty())
    {
        out.push_str("compatibility: ");
        out.push_str(&serde_json::to_string(compat).unwrap_or_default());
        out.push('\n');
    }
    let mut meta = extra.map(|e| e.metadata.clone()).unwrap_or_default();
    if let Some(dn) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
        meta.insert("display-name".to_owned(), Value::String(dn.to_owned()));
    }
    if !meta.is_empty() {
        out.push_str("metadata:\n");
        for (k, v) in &meta {
            out.push_str("  ");
            out.push_str(k);
            out.push_str(": ");
            out.push_str(&serde_json::to_string(v).unwrap_or_else(|_| "\"\"".to_owned()));
            out.push('\n');
        }
    }
    if !allowed_tools.is_empty() {
        out.push_str("allowed-tools:\n");
        for tool in allowed_tools {
            out.push_str("  - ");
            out.push_str(&serde_json::to_string(tool).unwrap_or_else(|_| tool.clone()));
            out.push('\n');
        }
    }
    out.push_str("---\n");
    if !markdown_body.is_empty() {
        out.push_str(markdown_body.trim_start_matches(['\r', '\n']));
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

fn extract_display_name_from_metadata(metadata: &BTreeMapJson) -> Option<String> {
    for key in ["display-name", "display_name", "displayName", "title"] {
        if let Some(val) = metadata.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn skill_row_exists_on(conn: &Connection, name: &str) -> rv_db::DbResult<bool> {
    Ok(conn
        .prepare_cached(r#"SELECT 1 FROM "skills" WHERE "name" = ?1 LIMIT 1"#)?
        .query_row([name], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some())
}

macro_rules! map_stored_skill_row {
    ($row:expr) => {{
        let row = $row;
        let name: String = row.get(0)?;
        let source_raw: String = row.get(1)?;
        let display_name: Option<String> = row.get(2)?;
        let description: String = row.get(3)?;
        let tools_json: String = row.get(4)?;
        let extra_json: Option<String> = row.get(5)?;
        let markdown_body: String = row.get(6)?;
        let enabled: i64 = row.get(7)?;
        let remote_url: Option<String> = row.get(8)?;
        let schedule_raw: Option<String> = row.get(9)?;
        let etag: Option<String> = row.get(10)?;
        let last_synced_at: Option<String> = row.get(11)?;
        let last_error: Option<String> = row.get(12)?;

        let source = match source_raw.as_str() {
            "remote" => SkillSourceKind::Remote,
            _ => SkillSourceKind::User,
        };
        let allowed_tools: Vec<String> = serde_json::from_str(&tools_json).unwrap_or_default();
        let extra: ExtraFrontmatter = extra_json
            .as_deref()
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        let refresh_schedule = match source {
            SkillSourceKind::Remote => Some(
                schedule_raw
                    .and_then(|s| serde_json::from_value(Value::String(s)).ok())
                    .unwrap_or_default(),
            ),
            _ => None,
        };
        let clean_display = display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| extract_display_name_from_metadata(&extra.metadata));

        Ok(StoredSkillRow {
            name,
            source,
            display_name: clean_display,
            description,
            allowed_tools,
            extra,
            markdown_body,
            enabled: enabled != 0,
            remote_url,
            refresh_schedule,
            etag,
            last_synced_at,
            last_error,
        })
    }};
}

const STORED_SKILL_SELECT: &str = r#"SELECT "name", "source", "display_name", "description",
    "allowed_tools_json", "extra_frontmatter_json", "markdown_body", "enabled", "remote_url",
    "refresh_schedule", "etag", "last_synced_at", "last_error"
    FROM "skills""#;

fn load_all_stored_skills_on(conn: &Connection) -> rv_db::DbResult<Vec<StoredSkillRow>> {
    let mut stmt = conn.prepare_cached(&format!(r#"{STORED_SKILL_SELECT} ORDER BY "name" ASC"#))?;
    let rows = stmt.query_map([], |r| map_stored_skill_row!(r))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn load_stored_skill_on(conn: &Connection, name: &str) -> rv_db::DbResult<Option<StoredSkillRow>> {
    conn.prepare_cached(&format!(r#"{STORED_SKILL_SELECT} WHERE "name" = ?1"#))?
        .query_row([name], |r| map_stored_skill_row!(r))
        .optional()
        .map_err(Into::into)
}

fn load_skill_resource_paths_on(conn: &Connection, name: &str) -> rv_db::DbResult<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "rel_path" FROM "skill_resources"
           WHERE "skill_name" = ?1 ORDER BY "rel_path" ASC"#,
    )?;
    let rows = stmt.query_map([name], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn load_all_skill_resource_paths_on(
    conn: &Connection,
) -> rv_db::DbResult<HashMap<String, Vec<String>>> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "skill_name", "rel_path" FROM "skill_resources"
           ORDER BY "skill_name" ASC, "rel_path" ASC"#,
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for row in rows {
        let (skill, path) = row?;
        map.entry(skill).or_default().push(path);
    }
    Ok(map)
}

fn load_skill_resources_full_on(
    conn: &Connection,
    name: &str,
) -> rv_db::DbResult<Vec<(String, Vec<u8>)>> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "rel_path", "content" FROM "skill_resources"
           WHERE "skill_name" = ?1 ORDER BY "rel_path" ASC"#,
    )?;
    let rows = stmt.query_map([name], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

struct LegacyDiskSkill {
    parsed: ParsedSkill,
    resources: Vec<(String, Vec<u8>)>,
}

fn scan_legacy_disk_skills(legacy_skills_dir: &Path) -> Vec<LegacyDiskSkill> {
    let Ok(dir_meta) = fs::symlink_metadata(legacy_skills_dir) else {
        return Vec::new();
    };
    if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(legacy_skills_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let Some(dir_name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name_ok(&dir_name) {
            continue;
        }
        let skill_dir = entry.path();
        let skill_md = skill_dir.join("SKILL.md");
        let Ok(md_meta) = fs::symlink_metadata(&skill_md) else {
            continue;
        };
        if !md_meta.is_file() || md_meta.file_type().is_symlink() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&skill_md) else {
            continue;
        };
        let Ok(parsed) = parse_skill(&raw) else {
            continue;
        };
        if parsed.name != dir_name || !validate_skill(&parsed).is_empty() {
            continue;
        }
        let mut resources = Vec::new();
        for sub in ["references", "assets"] {
            let sub_dir = skill_dir.join(sub);
            if fs::symlink_metadata(&sub_dir)
                .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            {
                collect_legacy_resources(&sub_dir, sub, &mut resources);
            }
        }
        out.push(LegacyDiskSkill { parsed, resources });
    }
    out
}

fn collect_legacy_resources(dir: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let rel = format!("{prefix}/{name}");
        if meta.is_dir() {
            collect_legacy_resources(&entry.path(), &rel, out);
        } else if meta.is_file()
            && let Ok(file) = fs::File::open(entry.path())
        {
            let mut bytes = Vec::new();
            if file
                .take(MAX_RESOURCE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .is_ok()
            {
                truncate_resource_utf8_safe(&mut bytes);
                out.push((rel, bytes));
            }
        }
    }
}

fn truncate_resource_utf8_safe(bytes: &mut Vec<u8>) {
    if bytes.len() > MAX_RESOURCE_BYTES {
        bytes.truncate(MAX_RESOURCE_BYTES);
        if let Err(error) = std::str::from_utf8(bytes)
            && error.error_len().is_none()
        {
            bytes.truncate(error.valid_up_to());
        }
    }
}

fn render_prompt_block(skills: &[SkillSummary]) -> String {
    let mut out = String::with_capacity(skills.len() * 192 + 48);
    out.push_str("<available_skills>\n");
    for skill in skills {
        out.push_str("<skill>\n<name>");
        push_xml_escaped(&mut out, &skill.name);
        out.push_str("</name>\n<description>");
        push_xml_escaped(&mut out, &skill.description);
        out.push_str("</description>\n</skill>\n");
    }
    out.push_str("</available_skills>");
    out
}

fn render_agent_instructions(
    catalog: &[SkillSummary],
    provider: ProviderKind,
) -> ServiceResult<String> {
    let mut rendered = String::with_capacity(catalog.len() * 160 + 64);
    if provider == ProviderKind::Anthropic {
        rendered.push_str("<available_skills>\n");
        for (idx, skill) in catalog.iter().enumerate() {
            if idx > 0 {
                rendered.push('\n');
            }
            rendered.push_str("  <skill name=\"");
            push_xml_escaped(&mut rendered, &skill.name);
            rendered.push_str("\">");
            push_xml_escaped(&mut rendered, &skill.description);
            rendered.push_str("</skill>");
        }
        rendered.push_str("\n</available_skills>");
    } else {
        rendered.push_str("## Available skills\n\n");
        for (idx, skill) in catalog.iter().enumerate() {
            if idx > 0 {
                rendered.push('\n');
            }
            rendered.push_str("- **");
            rendered.push_str(&skill.name);
            rendered.push_str("**: ");
            rendered.push_str(&skill.description);
        }
    }
    if rendered.encode_utf16().count().div_ceil(4) > 4000 {
        return Err(ServiceError::provider_error(
            "Skill catalog exceeds the 4000-token limit",
        ));
    }
    Ok(format!(
        "You have access to a library of skills. When a task matches one, call the `load_skill` tool with its name to load its full instructions before proceeding.\n\n{rendered}\n\nTo read a skill’s bundled resource files, call `read_skill_resource` with the skill name and the resource path."
    ))
}

fn render_skill_state(catalog: &[SkillSummary]) -> Value {
    json!({
        "catalog": catalog.iter().map(|skill| json!({"name":skill.name,"description":skill.description})).collect::<Vec<_>>(),
        "activated": [],
    })
}

/// Why [`parse_skill`] cannot read a `SKILL.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SkillParseError {
    #[error("SKILL.md is missing YAML frontmatter")]
    MissingFrontmatter,
    #[error("SKILL.md frontmatter is not closed")]
    UnclosedFrontmatter,
    #[error("Skill frontmatter is missing name")]
    MissingName,
}

pub fn parse_skill(raw: &str) -> Result<ParsedSkill, SkillParseError> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let Some((opening, rest)) = trimmed.split_once('\n') else {
        return Err(SkillParseError::MissingFrontmatter);
    };
    if opening.trim_end_matches('\r') != "---" {
        return Err(SkillParseError::MissingFrontmatter);
    }
    let mut end = 0;
    let mut body = None;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" {
            body = Some(&rest[end + line.len()..]);
            break;
        }
        end += line.len();
    }
    let Some(body) = body else {
        return Err(SkillParseError::UnclosedFrontmatter);
    };
    let front = &rest[..end];
    let body = body.trim_start_matches(['\r', '\n']).to_owned();
    let mut name = None;
    let mut description = None;
    let mut license = None;
    let mut compatibility = None;
    let mut metadata = BTreeMap::new();
    let mut allowed_tools = Vec::new();
    let mut warnings = Vec::new();
    let mut in_metadata = false;
    let lines = front
        .split('\n')
        .map(|line| line.trim_end_matches('\r'))
        .collect::<Vec<_>>();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            index += 1;
            continue;
        }
        if in_metadata && (line.starts_with(' ') || line.starts_with('\t')) {
            if let Some((key, value)) = split_yaml(line.trim()) {
                metadata.insert(key, parse_yaml_value(&value));
            }
            index += 1;
            continue;
        }
        in_metadata = false;
        let Some((key, value)) = split_yaml(line.trim()) else {
            warnings.push(format!("Ignored frontmatter line: {line}"));
            index += 1;
            continue;
        };
        if matches!(
            key.as_str(),
            "allowed-tools" | "allowed_tools" | "allowedTools"
        ) && value.is_empty()
            && let Some((items, next)) = read_yaml_list(&lines, index + 1)
        {
            allowed_tools = items;
            index = next;
            continue;
        }
        let (parsed, next) = if is_block_scalar(&value) {
            let (text, next) = read_block_scalar(&lines, index + 1, &value);
            (text, next)
        } else {
            (unquote(&value), index + 1)
        };
        index = next;
        match key.as_str() {
            "name" => name = Some(parsed),
            "description" => description = Some(parsed),
            "license" => license = Some(parsed),
            "compatibility" => compatibility = Some(parsed),
            "display-name" | "display_name" | "displayName" => {
                if !parsed.trim().is_empty() {
                    metadata.insert("display-name".to_owned(), Value::String(parsed));
                }
            }
            "metadata" if value.is_empty() => in_metadata = true,
            "metadata" => {
                if let Some(entries) = value.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    let mut start = 0;
                    for end in yaml_delimiters(entries, ',').chain(std::iter::once(entries.len())) {
                        if let Some((key, value)) = split_yaml(&entries[start..end]) {
                            metadata.insert(key, parse_yaml_value(&value));
                        }
                        start = end + 1;
                    }
                }
            }
            "allowed-tools" | "allowed_tools" | "allowedTools" => {
                allowed_tools = split_tool_list(&parsed);
            }
            other => warnings.push(format!("Unknown frontmatter key: {other}")),
        }
    }
    let name = name.ok_or(SkillParseError::MissingName)?;
    let description = description.unwrap_or_default();
    if description.is_empty() {
        warnings.push("description is empty".to_owned());
    }
    Ok(ParsedSkill {
        name,
        description,
        license,
        compatibility,
        metadata,
        allowed_tools,
        body,
        warnings,
    })
}

fn is_block_scalar(value: &str) -> bool {
    matches!(value, "|" | ">" | "|-" | ">-" | "|+" | ">+")
}

fn read_block_scalar(lines: &[&str], start: usize, indicator: &str) -> (String, usize) {
    let folded = indicator.starts_with('>');
    let mut collected = Vec::new();
    let mut index = start;
    while index < lines.len() {
        let line = lines[index];
        if line.is_empty() {
            collected.push(String::new());
            index += 1;
            continue;
        }
        if !(line.starts_with(' ') || line.starts_with('\t')) {
            break;
        }
        collected.push(line.trim().to_owned());
        index += 1;
    }
    let mut text = if folded {
        collected.join(" ")
    } else {
        collected.join("\n")
    };
    if indicator.ends_with('-') {
        text = text.trim_end().to_owned();
    }
    (text, index)
}

fn read_yaml_list(lines: &[&str], start: usize) -> Option<(Vec<String>, usize)> {
    let mut items = Vec::new();
    let mut next = start;
    for (index, line) in lines.iter().enumerate().skip(start) {
        let trimmed = strip_yaml_comment(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            items.push(unquote(rest));
        } else if trimmed == "-" {
            items.push(String::new());
        } else {
            break;
        }
        next = index + 1;
    }
    (!items.is_empty()).then_some((items, next))
}

fn split_tool_list(value: &str) -> Vec<String> {
    value
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(value)
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(unquote)
        .collect()
}

fn get_allowed_skill_detail(
    service: &SkillsService,
    only: Option<&[String]>,
    name: &str,
) -> Result<SkillDetail, ToolExecutionError> {
    if !only.is_none_or(|names| names.is_empty() || names.iter().any(|allowed| allowed == name)) {
        return Err(ToolExecutionError::other(format!(
            "Skill \"{name}\" is disabled or not allowed"
        )));
    }
    let detail = service.get(name).map_err(|_| {
        ToolExecutionError::other(format!("Skill \"{name}\" is disabled or not allowed"))
    })?;
    if !detail.summary.enabled {
        return Err(ToolExecutionError::other(format!(
            "Skill \"{name}\" is disabled or not allowed"
        )));
    }
    Ok(detail)
}

pub fn validate_skill(skill: &ParsedSkill) -> Vec<SkillIssue> {
    let mut issues = Vec::new();
    if !name_ok(&skill.name) {
        issues.push(SkillIssue {
            target: "name".to_owned(),
            message: format!("Invalid skill name \"{}\"", skill.name),
        });
    }
    if skill.description.trim().is_empty() {
        issues.push(SkillIssue {
            target: "description".to_owned(),
            message: "description is required".to_owned(),
        });
    }
    for (key, value) in &skill.metadata {
        if value.is_null() {
            issues.push(SkillIssue {
                target: format!("metadata.{key}"),
                message: format!("metadata.{key} is empty"),
            });
        }
    }
    if skill.description.chars().count() > 1024 {
        issues.push(SkillIssue {
            target: "description".to_owned(),
            message: "description exceeds 1024 characters".to_owned(),
        });
    }
    issues
}

fn name_ok(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(NAME_PATTERN).expect("valid skill name regex"))
        .is_match(name)
}

fn split_yaml(line: &str) -> Option<(String, String)> {
    let line = strip_yaml_comment(line);
    let colon = yaml_delimiters(line, ':').next()?;
    Some((unquote(&line[..colon]), line[colon + 1..].trim().to_owned()))
}

fn strip_yaml_comment(line: &str) -> &str {
    let end = yaml_delimiters(line, '#')
        .find(|&index| index == 0 || line[..index].ends_with(char::is_whitespace))
        .unwrap_or(line.len());
    &line[..end]
}

fn yaml_delimiters(line: &str, delimiter: char) -> impl Iterator<Item = usize> + '_ {
    let mut quote = None;
    let mut escaped = false;
    let mut token_start = true;
    let mut flow_depth = usize::from(delimiter == ',');
    let mut chars = line.char_indices().peekable();
    std::iter::from_fn(move || {
        while let Some((index, ch)) = chars.next() {
            let separator =
                quote.is_none() && ch == delimiter && (delimiter != ',' || flow_depth == 1);
            if escaped {
                escaped = false;
            } else {
                match quote {
                    Some('"') if ch == '\\' => escaped = true,
                    Some('\'')
                        if ch == '\'' && chars.peek().is_some_and(|(_, next)| *next == '\'') =>
                    {
                        chars.next();
                    }
                    Some(open) if ch == open => quote = None,
                    None if token_start && matches!(ch, '"' | '\'') => {
                        quote = Some(ch);
                        token_start = false;
                    }
                    None if token_start && matches!(ch, '{' | '[') => flow_depth += 1,
                    None if flow_depth > 0 && matches!(ch, '}' | ']') => {
                        flow_depth -= 1;
                        token_start = false;
                    }
                    None if ch == ',' && flow_depth > 0 => token_start = true,
                    None if ch == ':'
                        && chars.peek().is_some_and(|(_, next)| {
                            next.is_whitespace() || matches!(next, '"' | '\'' | '{' | '[')
                        }) =>
                    {
                        token_start = true
                    }
                    None if token_start
                        && ch == '-'
                        && chars.peek().is_some_and(|(_, next)| next.is_whitespace()) => {}
                    None if !ch.is_whitespace() => token_start = false,
                    _ => {}
                }
            }
            if separator {
                return Some(index);
            }
        }
        None
    })
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if let Ok(parsed) = serde_json::from_str::<String>(value) {
        return parsed;
    }
    value
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .map_or_else(|| value.to_owned(), |s| s.replace("''", "'"))
}

fn parse_yaml_value(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| Value::String(unquote(value)))
}

fn validate_resource_rel_path(name: &str, rel: &str) -> ServiceResult<()> {
    use std::path::Component;

    let mut components = Path::new(rel).components().peekable();
    if !name_ok(name)
        || rel.contains(['\0', '\\'])
        || components.peek().is_none()
        || components.any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(ServiceError::invalid_arg("Invalid skill resource path"));
    }
    Ok(())
}

fn read_builtin_resource(name: &str, rel: &str) -> ServiceResult<Vec<u8>> {
    validate_resource_rel_path(name, rel)?;
    builtins()
        .iter()
        .find(|skill| skill.parsed.name == name)
        .and_then(|skill| skill.resources.iter().find(|resource| resource.path == rel))
        .map(|resource| resource.bytes.to_vec())
        .ok_or_else(|| ServiceError::not_found("Skill resource was not found"))
}

fn push_xml_escaped(out: &mut String, value: &str) {
    if !value
        .as_bytes()
        .iter()
        .any(|&b| matches!(b, b'&' | b'<' | b'>'))
    {
        out.push_str(value);
        return;
    }
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::RpcErrorCode;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_camel_case_allowed_tools_as_list_and_scalar() {
        for tools in ["\n  - Read\n  - Write", " Read, Write"] {
            let skill = parse_skill(&format!(
                "---\nname: demo\ndescription: A demo skill.\nallowedTools:{tools}\n---\nBody"
            ))
            .unwrap();
            assert_eq!(skill.allowed_tools, ["Read", "Write"]);
            assert!(skill.warnings.is_empty(), "{:?}", skill.warnings);
        }
    }

    #[test]
    fn parses_allowed_tools_block_lists_with_blank_lines_and_comments() {
        for key in ["allowedTools", "allowed-tools"] {
            let skill = parse_skill(&format!(
                "---\nname: demo\ndescription: A demo skill.\n{key}:\n\
                 \n  # Before tools\n  - Read\n\n# Between tools\n  - Write\n\
                 \n  # After tools\nlicense: MIT\n---\nBody"
            ))
            .unwrap();
            assert_eq!(skill.allowed_tools, ["Read", "Write"]);
            assert_eq!(skill.license.as_deref(), Some("MIT"));
            assert!(skill.warnings.is_empty(), "{:?}", skill.warnings);
        }
    }

    #[test]
    fn parses_inline_metadata_and_yaml_comments() {
        let skill = parse_skill(
            r#"---
name: metadata-fixture # trailing comment
description: "Tags with #, commas, and \"quotes\"" # keep the quoted hash
metadata: {owner: 'Artist''s #1, Inc.', "tag:format": "v1#demo", enabled: true} # map comment
allowed-tools:
  - get_tracks # list comment
---
Body.
"#,
        )
        .unwrap();
        assert_eq!(skill.name, "metadata-fixture");
        assert_eq!(skill.description, "Tags with #, commas, and \"quotes\"");
        assert_eq!(skill.metadata["owner"], "Artist's #1, Inc.");
        assert_eq!(skill.metadata["tag:format"], "v1#demo");
        assert_eq!(skill.metadata["enabled"], true);
        assert_eq!(skill.allowed_tools, ["get_tracks"]);
    }

    #[test]
    fn cached_builtin_skills_are_untouchable_and_parse_once() {
        let db = LibraryDatabase::open_in_memory().unwrap();
        let svc = SkillsService::new_sqlite(db);

        let first_list = svc.list().unwrap();
        let count_after_first = builtin_skill_parse_count();
        assert_eq!(count_after_first, 9);

        for _ in 0..20 {
            assert_eq!(svc.list().unwrap(), first_list);
            let block = svc.prompt_block(None).unwrap();
            assert_eq!(block, render_prompt_block(&first_list));
            let ant = svc
                .agent_integration(None, ProviderKind::Anthropic)
                .unwrap();
            assert_eq!(
                ant.instructions,
                render_agent_instructions(&first_list, ProviderKind::Anthropic).unwrap()
            );
            assert_eq!(ant.state, render_skill_state(&first_list));
            assert_eq!(ant.tools.len(), 2);
            let oai = svc.agent_integration(None, ProviderKind::Openai).unwrap();
            assert_eq!(
                oai.instructions,
                render_agent_instructions(&first_list, ProviderKind::Openai).unwrap()
            );
        }
        assert_eq!(builtin_skill_parse_count(), count_after_first);

        // Builtin skills strictly reject edit, overwrite, delete, and disable.
        assert_eq!(
            svc.set_skill_enabled("album-cleanup", false)
                .unwrap_err()
                .code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            svc.delete_skill("album-cleanup").unwrap_err().code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            svc.create_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "album-cleanup".to_owned(),
                display_name: None,
                description: "attempt overwrite".to_owned(),
                allowed_tools: vec![],
                markdown_body: "body".to_owned(),
                enabled: true,
            })
            .unwrap_err()
            .code,
            RpcErrorCode::Conflict
        );
        assert_eq!(
            svc.update_user_skill(SaveUserSkillInput {
                original_name: Some("album-cleanup".to_owned()),
                name: "album-cleanup-2".to_owned(),
                display_name: None,
                description: "attempt rename".to_owned(),
                allowed_tools: vec![],
                markdown_body: "body".to_owned(),
                enabled: true,
            })
            .unwrap_err()
            .code,
            RpcErrorCode::Conflict
        );
    }

    #[test]
    fn sqlite_user_skills_crud_rename_legacy_import_and_slash_commands() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_skill_dir = dir.path().join("skills").join("legacy-curation");
        fs::create_dir_all(legacy_skill_dir.join("references")).unwrap();
        fs::write(
            legacy_skill_dir.join("SKILL.md"),
            "---\nname: legacy-curation\ndescription: Imported from v1 folder.\nallowed-tools:\n  - search_tracks\n---\n# Legacy Guide\nKeep lossless masters.\n",
        )
        .unwrap();
        fs::write(
            legacy_skill_dir.join("references/rules.md"),
            "Always check sample rate.",
        )
        .unwrap();

        let db = LibraryDatabase::open_in_memory().unwrap();
        let svc = SkillsService::new(db.clone(), dir.path());
        // Remove the on-disk folder completely: SQLite is now the sole source of truth!
        fs::remove_dir_all(dir.path().join("skills")).unwrap();
        assert_eq!(
            svc.ensure_legacy_disk_skills_imported(&dir.path().join("skills"))
                .unwrap(),
            0
        );

        let imported = svc.get("legacy-curation").unwrap();
        assert_eq!(imported.summary.source, SkillSourceKind::User);
        assert_eq!(imported.summary.resources, ["references/rules.md"]);
        assert!(imported.body.contains("Keep lossless masters."));

        // Full user skill CRUD + rename.
        let created = svc
            .create_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "classical-tagging".to_owned(),
                display_name: Some("古典曲目整理".to_owned()),
                description: "Normalize composer, conductor, and movement tags.".to_owned(),
                allowed_tools: vec!["search_tracks".to_owned(), "update_tags".to_owned()],
                markdown_body: "## Steps\n1. Inspect movements.".to_owned(),
                enabled: true,
            })
            .unwrap();
        assert_eq!(
            created.summary.display_name.as_deref(),
            Some("古典曲目整理")
        );
        let reparsed = parse_skill(&created.raw_markdown).unwrap();
        assert_eq!(reparsed.name, "classical-tagging");
        assert_eq!(reparsed.allowed_tools, ["search_tracks", "update_tags"]);

        let renamed = svc
            .update_user_skill(SaveUserSkillInput {
                original_name: Some("classical-tagging".to_owned()),
                name: "classical-master-tags".to_owned(),
                display_name: Some("古典母带标签".to_owned()),
                description: "Updated classical tagger.".to_owned(),
                allowed_tools: vec!["get_tracks".to_owned()],
                markdown_body: "## Updated\nCheck opus numbers.".to_owned(),
                enabled: false,
            })
            .unwrap();
        assert_eq!(renamed.summary.name, "classical-master-tags");
        assert!(!renamed.summary.enabled);
        assert!(svc.get("classical-tagging").is_err());

        // Slash commands include /compact, /new, /undo, /clear + active skills (excluding disabled).
        let slash = svc.list_slash_commands().unwrap();
        for expected in [
            "/compact",
            "/new",
            "/undo",
            "/clear",
            "/legacy-curation",
            "/tag-conventions",
        ] {
            assert!(
                slash.iter().any(|item| item.trigger == expected),
                "missing {expected} in {slash:?}"
            );
        }
        assert!(
            !slash
                .iter()
                .any(|item| item.trigger == "/classical-master-tags")
        );
        assert_eq!(
            parse_slash_command(" /compact now "),
            Some(("compact", "now"))
        );

        let toggled = svc
            .set_skill_enabled("classical-master-tags", true)
            .unwrap();
        assert!(toggled.enabled);
        svc.delete_skill("classical-master-tags").unwrap();
        assert_eq!(
            svc.get("classical-master-tags").unwrap_err().code,
            RpcErrorCode::NotFound
        );
    }

    #[tokio::test]
    async fn remote_skills_sync_with_etag_reject_edits_and_honor_schedules() {
        let version = Arc::new(AtomicUsize::new(1));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ver_server = Arc::clone(&version);

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let ver = Arc::clone(&ver_server);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let current_v = ver.load(Ordering::SeqCst);
                    let current_etag = format!("\"v{current_v}\"");
                    if req.lines().any(|line| {
                        line.to_ascii_lowercase().starts_with("if-none-match:")
                            && line.contains(&current_etag)
                    }) {
                        let _ = socket
                            .write_all(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let body = format!(
                        "---\nname: remote-jazz-guide\ndisplay-name: Jazz Guide v{current_v}\ndescription: Remote jazz tagging v{current_v}.\nallowed-tools:\n  - search_tracks\n---\n# Jazz v{current_v}\nUse Blue Note conventions.\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/markdown; charset=utf-8\r\nETag: {current_etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let db = LibraryDatabase::open_in_memory().unwrap();
        let svc = SkillsService::new_sqlite(db);
        let url = format!("http://127.0.0.1:{port}/SKILL.md");

        let remote = svc
            .add_remote_skill(&url, SkillRefreshSchedule::OnStartup)
            .await
            .unwrap();
        assert_eq!(remote.summary.source, SkillSourceKind::Remote);
        assert_eq!(
            remote.summary.display_name.as_deref(),
            Some("Jazz Guide v1")
        );
        assert_eq!(
            remote.summary.refresh_schedule,
            Some(SkillRefreshSchedule::OnStartup)
        );
        assert!(remote.summary.last_synced_at.is_some());

        // Remote skills strictly reject user content/metadata edits!
        assert_eq!(
            svc.update_user_skill(SaveUserSkillInput {
                original_name: Some("remote-jazz-guide".to_owned()),
                name: "remote-jazz-guide".to_owned(),
                display_name: Some("Hacked".to_owned()),
                description: "Hacked".to_owned(),
                allowed_tools: vec![],
                markdown_body: "Hacked".to_owned(),
                enabled: true,
            })
            .unwrap_err()
            .code,
            RpcErrorCode::Conflict
        );

        // 304 Not Modified keeps v1 intact.
        let not_mod = svc.sync_remote_skill("remote-jazz-guide").await.unwrap();
        assert_eq!(
            not_mod.summary.display_name.as_deref(),
            Some("Jazz Guide v1")
        );

        // Bump upstream to v2 and run startup scheduler -> refreshes automatically!
        version.store(2, Ordering::SeqCst);
        let non_startup = svc.sync_due_remote_skills(false).await.unwrap();
        assert!(non_startup.is_empty());
        let startup_synced = svc.sync_due_remote_skills(true).await.unwrap();
        assert_eq!(startup_synced.len(), 1);
        assert_eq!(
            startup_synced[0].display_name.as_deref(),
            Some("Jazz Guide v2")
        );

        // Toggle schedule & enabled, then delete.
        let sched = svc
            .update_remote_skill_schedule("remote-jazz-guide", SkillRefreshSchedule::Daily)
            .unwrap();
        assert_eq!(sched.refresh_schedule, Some(SkillRefreshSchedule::Daily));
        let disabled = svc.set_skill_enabled("remote-jazz-guide", false).unwrap();
        assert!(!disabled.enabled);
        svc.delete_skill("remote-jazz-guide").unwrap();
        assert!(svc.get("remote-jazz-guide").is_err());
    }

    #[tokio::test]
    async fn builtin_skill_resources_enforce_path_confinement_and_read_both_modes() {
        assert_eq!(
            read_builtin_resource("tag-conventions", "../SKILL.md")
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            read_builtin_resource("tag-conventions", "./references/field-formats.md")
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            read_builtin_resource("tag-conventions", "/etc/passwd")
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            read_builtin_resource("tag-conventions", "references\\field-formats.md")
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            read_builtin_resource("tag-conventions", "references/a\0b.md")
                .unwrap_err()
                .code,
            RpcErrorCode::InvalidArgument
        );
        assert_eq!(
            read_builtin_resource("tag-conventions", "references/missing.md")
                .unwrap_err()
                .code,
            RpcErrorCode::NotFound
        );
        let raw = read_builtin_resource("tag-conventions", "references/field-formats.md").unwrap();
        assert!(String::from_utf8(raw).unwrap().contains("# Field formats"));

        let db = LibraryDatabase::open_in_memory().unwrap();
        let svc = SkillsService::new_sqlite(db);

        let unstructured = svc.tools(None).unwrap();
        let plain = unstructured[1]
            .run(json!({"skill": "tag-conventions", "path": "references/text-fidelity.md"}))
            .await
            .unwrap();
        assert!(plain.as_text().unwrap().contains("# Text fidelity"));

        let structured = svc.agent_integration(None, ProviderKind::Openai).unwrap();
        let loaded = structured.tools[0]
            .run(json!({"name": "tag-conventions"}))
            .await
            .unwrap();
        assert_eq!(
            loaded.as_json().unwrap()["resources"],
            json!(["references/field-formats.md", "references/text-fidelity.md"])
        );
    }

    #[test]
    fn skill_mutation_mutex_recovers_after_poison() {
        let _ = std::thread::spawn(|| {
            let _guard = SKILL_MUTATION.lock().unwrap();
            panic!("poison skill mutation");
        })
        .join();
        let db = LibraryDatabase::open_in_memory().unwrap();
        let svc = SkillsService::new_sqlite(db);
        let created = svc
            .create_user_skill(SaveUserSkillInput {
                original_name: None,
                name: "poison-recovery-skill".to_owned(),
                display_name: None,
                description: "Recovers cleanly.".to_owned(),
                allowed_tools: vec![],
                markdown_body: "Body".to_owned(),
                enabled: true,
            })
            .unwrap();
        assert!(created.summary.enabled);
        let summary = svc
            .set_skill_enabled("poison-recovery-skill", false)
            .unwrap();
        assert!(!summary.enabled);
        let restored = svc
            .set_skill_enabled("poison-recovery-skill", true)
            .unwrap();
        assert!(restored.enabled);
    }

    #[test]
    fn builtin_skills_omit_redundant_license_frontmatter() {
        let skills_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/skills");
        let mut skill_files = Vec::new();
        for entry in fs::read_dir(&skills_root).expect("assets/skills directory") {
            let entry = entry.expect("skill directory entry");
            let skill_md = entry.path().join("SKILL.md");
            if skill_md.is_file() {
                skill_files.push(skill_md);
            }
        }
        skill_files.sort();
        assert_eq!(
            skill_files.len(),
            builtins().len(),
            "every built-in skill directory must be compiled in"
        );
        for path in &skill_files {
            let raw = fs::read_to_string(path).expect("read SKILL.md");
            let parsed = parse_skill(&raw).expect("parse built-in SKILL.md");
            assert!(
                parsed.license.is_none(),
                "{} must omit redundant license frontmatter (inherits root MIT LICENSE), found {:?}",
                path.display(),
                parsed.license
            );
        }
        for builtin in builtins() {
            assert!(
                builtin.parsed.license.is_none(),
                "built-in skill {} must omit license frontmatter",
                builtin.parsed.name
            );
        }
    }
}
