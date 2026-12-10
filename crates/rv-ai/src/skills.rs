//! Built-in and user skills.
//!
//! Built-in skills are compiled in from `assets/skills/`. User skills override
//! built-ins when a prompt is assembled. Symlinks are rejected.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use rig::completion::message::ToolName;
use rig::tool::{DynamicTool, ToolExecutionError, ToolOutput};
use rv_core::{ProviderKind, RpcErrorCode, SkillDetail, SkillSourceKind, SkillSummary};
use rv_db::{LibraryDatabase, LibraryRepository};
use serde_json::{Value, json};

use crate::error::{ServiceError, ServiceResult};

const DISABLED_KEY: &str = "skills.disabled";
const NAME_PATTERN: &str = r"^[a-z0-9][a-z0-9-]{0,63}$";
static SKILL_MUTATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
static BUILTIN_PARSE_COUNT: AtomicUsize = AtomicUsize::new(0);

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
    fn summary(&self, overridden: bool, enabled: bool) -> SkillSummary {
        SkillSummary {
            name: self.parsed.name.clone(),
            description: self.parsed.description.clone(),
            source: SkillSourceKind::Builtin,
            enabled,
            overridden,
            license: self.parsed.license.clone(),
            compatibility: self.parsed.compatibility.clone(),
            allowed_tools: self.parsed.allowed_tools.clone(),
            dir_path: None,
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

fn default_builtin_summaries() -> &'static [SkillSummary] {
    static SUMMARIES: OnceLock<Vec<SkillSummary>> = OnceLock::new();
    SUMMARIES.get_or_init(|| {
        let mut out: Vec<SkillSummary> = builtins()
            .iter()
            .map(|skill| skill.summary(false, true))
            .collect();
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

pub type BTreeMapJson = std::collections::BTreeMap<String, Value>;

#[derive(Debug)]
pub struct SkillIssue {
    pub target: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SkillsService {
    repo: LibraryRepository,
    user_dir: PathBuf,
}

fn builtin_detail(
    name: &str,
    builtin: Option<&BuiltinSkill>,
    enabled: bool,
) -> ServiceResult<SkillDetail> {
    let Some(builtin) = builtin else {
        return Err(ServiceError::new(
            RpcErrorCode::NotFound,
            format!("Skill \"{name}\" was not found"),
        ));
    };
    Ok(SkillDetail {
        summary: builtin.summary(false, enabled),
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
    pub fn new(db: LibraryDatabase, data_dir: impl AsRef<Path>) -> Self {
        Self {
            repo: LibraryRepository::new(db),
            user_dir: data_dir.as_ref().join("skills"),
        }
    }

    pub fn user_dir(&self) -> &Path {
        &self.user_dir
    }

    pub fn list(&self) -> ServiceResult<Vec<SkillSummary>> {
        let disabled = self.disabled_set()?;
        let user = self.scan_user_dirs()?;
        if user.is_empty() && disabled.is_empty() {
            return Ok(default_builtin_summaries().to_vec());
        }
        let mut summaries = Vec::with_capacity(builtins().len() + user.len());
        if user.is_empty() {
            for skill in builtins() {
                let name = &skill.parsed.name;
                summaries.push(skill.summary(false, !disabled.contains(name)));
            }
        } else {
            let user_names: HashSet<&str> =
                user.iter().map(|item| item.parsed.name.as_str()).collect();
            let builtin_names = default_builtin_names();
            for skill in builtins() {
                let name = skill.parsed.name.as_str();
                summaries.push(skill.summary(user_names.contains(name), !disabled.contains(name)));
            }
            for skill in &user {
                let overridden = builtin_names.contains(skill.parsed.name.as_str());
                summaries.push(skill.summary(overridden, !disabled.contains(&skill.parsed.name)));
            }
        }
        summaries.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(summaries)
    }

    pub fn get(&self, name: &str) -> ServiceResult<SkillDetail> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                "Skill name must not be empty",
            ));
        }
        let disabled = self.disabled_set()?;
        let enabled = !disabled.contains(clean);
        let builtin = builtins().iter().find(|skill| skill.parsed.name == clean);

        if name_ok(clean) {
            let entry_dir = self.user_dir.join(clean);
            if let Ok(dir_meta) = fs::symlink_metadata(&entry_dir)
                && dir_meta.is_dir()
                && let Some(user_skill) = self.load_user_skill_dir(&entry_dir, clean)?
            {
                let summary = user_skill.summary(builtin.is_some(), enabled);
                return Ok(SkillDetail {
                    summary,
                    body: user_skill.parsed.body,
                    raw_markdown: user_skill.raw_markdown,
                });
            }
        }

        builtin_detail(clean, builtin, enabled)
    }

    /// The built-in skill `name` as shipped, even when a user skill overrides it.
    pub fn get_builtin(&self, name: &str) -> ServiceResult<SkillDetail> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                "Skill name must not be empty",
            ));
        }
        let enabled = !self.disabled_set()?.contains(clean);
        let builtin = builtins().iter().find(|skill| skill.parsed.name == clean);
        builtin_detail(clean, builtin, enabled)
    }

    pub fn install(&self, source_path: &str, overwrite: bool) -> ServiceResult<SkillSummary> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let trimmed = source_path.trim();
        let abs = PathBuf::from(trimmed);
        if trimmed.is_empty() || !abs.exists() {
            return Err(ServiceError::new(
                RpcErrorCode::NotFound,
                format!("Skill directory not found: {source_path}"),
            ));
        }
        let stat = fs::symlink_metadata(&abs)
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        if !stat.is_dir() {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Skill path is not a directory: {source_path}"),
            ));
        }
        let skill_md = abs.join("SKILL.md");
        let md_stat = fs::symlink_metadata(&skill_md).map_err(|_| {
            ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Missing SKILL.md inside {}", abs.display()),
            )
        })?;
        if !md_stat.is_file() {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Missing SKILL.md inside {}", abs.display()),
            ));
        }
        let raw = fs::read_to_string(&skill_md).map_err(|error| {
            ServiceError::new(
                RpcErrorCode::IoError,
                format!("Could not read SKILL.md: {error}"),
            )
        })?;
        let parsed = parse_skill(&raw).map_err(|error| {
            ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Invalid SKILL.md frontmatter: {error}"),
            )
        })?;
        let issues = validate_skill(&parsed);
        if !issues.is_empty() {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!(
                    "Skill validation failed: {}",
                    issues
                        .iter()
                        .map(|issue| issue.message.as_str())
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            ));
        }
        if !name_ok(&parsed.name)
            || Path::new(&parsed.name).file_name().and_then(|n| n.to_str())
                != Some(parsed.name.as_str())
        {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Invalid skill directory name: {}", parsed.name),
            ));
        }
        collect_files(&abs, "")?;
        fs::create_dir_all(&self.user_dir)
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        if self
            .user_dir
            .canonicalize()
            .map_err(skill_io)?
            .starts_with(abs.canonicalize().map_err(skill_io)?)
        {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                "Skill source contains the installation directory",
            ));
        }
        let dest = self.user_dir.join(&parsed.name);
        let existing = fs::symlink_metadata(&dest).ok();
        if let Some(existing) = &existing {
            if !overwrite {
                return Err(ServiceError::new(
                    RpcErrorCode::AlreadyExists,
                    format!("Skill \"{}\" is already installed", parsed.name),
                ));
            }
            if !existing.is_dir() {
                return Err(ServiceError::new(
                    RpcErrorCode::SkillInvalid,
                    "Installed skill is not a directory",
                ));
            }
        }
        let suffix = uuid::Uuid::new_v4();
        let staged = self.user_dir.join(format!(".skill-install-{suffix}"));
        let backup = self.user_dir.join(format!(".skill-backup-{suffix}"));
        let install = (|| {
            copy_dir(&abs, &staged)?;
            if existing.is_some() {
                fs::rename(&dest, &backup).map_err(skill_io)?;
            }
            if let Err(error) = fs::rename(&staged, &dest) {
                if existing.is_some() {
                    fs::rename(&backup, &dest).map_err(skill_io)?;
                }
                return Err(skill_io(error));
            }
            if existing.is_some() {
                fs::remove_dir_all(&backup).map_err(skill_io)?;
            }
            Ok(())
        })();
        if install.is_err() {
            let _ = fs::remove_dir_all(staged);
        }
        install?;
        self.list()?
            .into_iter()
            .find(|item| item.name == parsed.name && item.source == SkillSourceKind::User)
            .ok_or_else(|| {
                ServiceError::new(
                    RpcErrorCode::IoError,
                    format!("Installed skill \"{}\" could not be reloaded", parsed.name),
                )
            })
    }

    pub fn remove(&self, name: &str) -> ServiceResult<()> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean = name.trim();
        if !name_ok(clean) {
            return Err(ServiceError::new(
                RpcErrorCode::InvalidArgument,
                format!("Invalid user skill name: {name}"),
            ));
        }
        let target = self.user_dir.join(clean);
        if !target.exists() {
            return Err(ServiceError::new(
                RpcErrorCode::NotFound,
                format!("User skill \"{clean}\" is not installed"),
            ));
        }
        fs::remove_dir_all(target)
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        let mut disabled = self.disabled_set()?;
        if disabled.remove(clean) {
            self.save_disabled(&disabled)?;
        }
        Ok(())
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> ServiceResult<SkillSummary> {
        let _mutation = crate::lock_unpoisoned(&SKILL_MUTATION, "skill mutation");
        let clean = name.trim();
        if !self.list()?.iter().any(|item| item.name == clean) {
            return Err(ServiceError::new(
                RpcErrorCode::NotFound,
                format!("Skill \"{clean}\" was not found"),
            ));
        }
        let mut disabled = self.disabled_set()?;
        if enabled {
            disabled.remove(clean);
        } else {
            disabled.insert(clean.to_owned());
        }
        self.save_disabled(&disabled)?;
        self.list()?
            .into_iter()
            .find(|item| item.name == clean)
            .ok_or_else(|| {
                ServiceError::new(
                    RpcErrorCode::NotFound,
                    format!("Skill \"{clean}\" disappeared after toggle"),
                )
            })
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
        let service_dir = self.user_dir.clone();
        let db = self.repo.handle().clone();
        let load = {
            let dir = service_dir.clone();
            let db = db.clone();
            let only_owned = only_owned.clone();
            DynamicTool::new(
                load_skill_tool_name().clone(),
                "Activate an available skill by name. Returns its full instructions plus a list of any bundled resources and scripts.",
                load_schema,
                move |args| {
                    let dir = dir.clone();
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
                        let service = SkillsService {
                            repo: LibraryRepository::new(db),
                            user_dir: dir,
                        };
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
                                "scripts": skill_scripts(&detail.summary),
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
                let dir = service_dir.clone();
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
                    let service = SkillsService {
                        repo: LibraryRepository::new(db),
                        user_dir: dir,
                    };
                    let detail = get_allowed_skill_detail(&service, only_owned.as_deref(), &name)?;
                    let under_assets = rel.starts_with("assets/");
                    if structured && !under_assets && !rel.starts_with("references/") {
                        return Err(ToolExecutionError::invalid_args(
                            "Expected a path under references/ or assets/",
                        ));
                    }
                    let content = match detail.summary.source {
                        SkillSourceKind::User => read_resource(&service.user_dir, &name, &rel),
                        SkillSourceKind::Builtin => read_builtin_resource(&name, &rel),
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
        // Skill bodies and bundled resources are user-installed files of any size.
        Ok(vec![
            crate::output_cap::bounded_tool(load),
            crate::output_cap::bounded_tool(read),
        ])
    }

    fn enabled_skills(&self, only: Option<&[String]>) -> ServiceResult<Vec<SkillSummary>> {
        let items = self.list()?;
        if only.is_none_or(|names| names.is_empty())
            && items.iter().all(|s| s.enabled && !s.overridden)
        {
            return Ok(items);
        }
        let mut chosen = std::collections::BTreeMap::<String, SkillSummary>::new();
        for skill in items {
            if skill.enabled
                && only.is_none_or(|names| names.is_empty() || names.contains(&skill.name))
                && (skill.source == SkillSourceKind::User || !skill.overridden)
            {
                chosen.insert(skill.name.clone(), skill);
            }
        }
        Ok(chosen.into_values().collect())
    }

    fn disabled_set(&self) -> ServiceResult<std::collections::BTreeSet<String>> {
        let raw = self.repo.get_setting(DISABLED_KEY)?;
        let Some(raw) = raw else {
            return Ok(std::collections::BTreeSet::new());
        };
        let parsed = serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default();
        Ok(parsed.into_iter().collect())
    }

    fn save_disabled(&self, disabled: &std::collections::BTreeSet<String>) -> ServiceResult<()> {
        let values: Vec<_> = disabled.iter().cloned().collect();
        self.repo.set_setting(
            DISABLED_KEY,
            &serde_json::to_string(&values).unwrap_or_else(|_| "[]".to_owned()),
        )?;
        Ok(())
    }

    fn load_user_skill_dir(
        &self,
        entry_dir: &Path,
        dir_name: &str,
    ) -> ServiceResult<Option<UserSkill>> {
        let skill_md = entry_dir.join("SKILL.md");
        let Ok(meta) = fs::symlink_metadata(&skill_md) else {
            return Ok(None);
        };
        if !meta.is_file() {
            return Ok(None);
        }
        let Some((parsed, issues, raw_markdown)) = load_cached_user_skill(&skill_md, &meta)? else {
            return Ok(None);
        };
        if parsed.name != dir_name {
            return Ok(None);
        }
        let resources = collect_files(entry_dir, "").unwrap_or_default();
        Ok(Some(UserSkill {
            parsed,
            raw_markdown,
            dir: entry_dir.to_path_buf(),
            resources,
            issues,
        }))
    }

    fn scan_user_dirs(&self) -> ServiceResult<Vec<UserSkill>> {
        if !self.user_dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let entries = fs::read_dir(&self.user_dir)
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        for entry in entries {
            let entry = entry
                .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
            let file_type = entry
                .file_type()
                .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
            let name = entry.file_name();
            let Some(dir_name) = name.to_str() else {
                continue;
            };
            if !file_type.is_dir() || !name_ok(dir_name) {
                continue;
            }
            if let Some(skill) = self.load_user_skill_dir(&entry.path(), dir_name)? {
                out.push(skill);
            }
        }
        Ok(out)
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
        out.push_str("</description>\n");
        if let Some(path) = &skill.dir_path {
            out.push_str("<location>");
            push_xml_escaped(&mut out, path);
            out.push_str("</location>\n");
        }
        out.push_str("</skill>\n");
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
        return Err(ServiceError::new(
            RpcErrorCode::ProviderError,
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

fn skill_io(error: std::io::Error) -> ServiceError {
    ServiceError::new(RpcErrorCode::IoError, error.to_string())
}

#[derive(Clone)]
struct CachedUserSkillEntry {
    modified: Option<SystemTime>,
    len: u64,
    parsed: ParsedSkill,
    raw_markdown: String,
    issues: Vec<(String, String)>,
}

fn load_cached_user_skill(
    skill_md: &Path,
    meta: &fs::Metadata,
) -> ServiceResult<Option<(ParsedSkill, Vec<SkillIssue>, String)>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedUserSkillEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let modified = meta.modified().ok();
    let len = meta.len();
    if modified.is_some() {
        let guard = crate::lock_unpoisoned(cache, "user skill cache");
        if let Some(hit) = guard.get(skill_md)
            && hit.modified == modified
            && hit.len == len
        {
            let issues = hit
                .issues
                .iter()
                .map(|(target, message)| SkillIssue {
                    target: target.clone(),
                    message: message.clone(),
                })
                .collect();
            return Ok(Some((hit.parsed.clone(), issues, hit.raw_markdown.clone())));
        }
    }
    let raw = fs::read_to_string(skill_md)
        .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
    let Ok(parsed) = parse_skill(&raw) else {
        return Ok(None);
    };
    let issues = validate_skill(&parsed);
    {
        let mut guard = crate::lock_unpoisoned(cache, "user skill cache");
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(
            skill_md.to_path_buf(),
            CachedUserSkillEntry {
                modified,
                len,
                parsed: parsed.clone(),
                raw_markdown: raw.clone(),
                issues: issues
                    .iter()
                    .map(|i| (i.target.clone(), i.message.clone()))
                    .collect(),
            },
        );
    }
    Ok(Some((parsed, issues, raw)))
}

struct UserSkill {
    parsed: ParsedSkill,
    raw_markdown: String,
    dir: PathBuf,
    resources: Vec<String>,
    issues: Vec<SkillIssue>,
}

impl UserSkill {
    fn summary(&self, overridden: bool, enabled: bool) -> SkillSummary {
        let mut warnings = self.parsed.warnings.clone();
        warnings.extend(
            self.issues
                .iter()
                .map(|issue| format!("{}: {}", issue.target, issue.message)),
        );
        SkillSummary {
            name: self.parsed.name.clone(),
            description: self.parsed.description.clone(),
            source: SkillSourceKind::User,
            enabled,
            overridden,
            license: self.parsed.license.clone(),
            compatibility: self.parsed.compatibility.clone(),
            allowed_tools: self.parsed.allowed_tools.clone(),
            dir_path: Some(self.dir.display().to_string()),
            resources: self.resources.clone(),
            warnings,
        }
    }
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
    let mut metadata = std::collections::BTreeMap::new();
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

fn collect_files(dir: &Path, prefix: &str) -> ServiceResult<Vec<String>> {
    let mut out = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        let name = entry.file_name().to_string_lossy().to_string();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!("Symbolic links are not permitted in skill directory: {rel}"),
            ));
        }
        if meta.is_dir() {
            out.extend(collect_files(&entry.path(), &rel)?);
        } else if meta.is_file() && name != "SKILL.md" {
            out.push(rel);
        }
    }
    Ok(out)
}

fn copy_dir(source: &Path, dest: &Path) -> ServiceResult<()> {
    fs::create_dir_all(dest)
        .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
    for entry in fs::read_dir(source)
        .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?
    {
        let entry =
            entry.map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        if meta.file_type().is_symlink() {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                format!(
                    "Symbolic links are not permitted in skill directory: {}",
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
        let target = dest.join(entry.file_name());
        if meta.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if meta.is_file() {
            fs::copy(entry.path(), target)
                .map_err(|error| ServiceError::new(RpcErrorCode::IoError, error.to_string()))?;
        }
    }
    Ok(())
}

fn skill_scripts(summary: &SkillSummary) -> Vec<Value> {
    let Some(root) = summary.dir_path.as_deref() else {
        return vec![];
    };
    let root = Path::new(root).join("scripts");
    if !fs::symlink_metadata(&root).is_ok_and(|meta| meta.is_dir()) {
        return vec![];
    }
    collect_files(&root, "scripts")
        .unwrap_or_default()
        .into_iter()
        .map(|path| json!({"path":path,"executable":false,"reason":"no-runtime"}))
        .collect()
}

fn validate_resource_rel_path(name: &str, rel: &str) -> ServiceResult<()> {
    use std::path::Component;

    let mut components = Path::new(rel).components().peekable();
    if !name_ok(name)
        || rel.contains(['\0', '\\'])
        || components.peek().is_none()
        || components.any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(ServiceError::new(
            RpcErrorCode::InvalidArgument,
            "Invalid skill resource path",
        ));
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
        .ok_or_else(|| ServiceError::new(RpcErrorCode::NotFound, "Skill resource was not found"))
}

fn read_resource(user_dir: &Path, name: &str, rel: &str) -> ServiceResult<Vec<u8>> {
    validate_resource_rel_path(name, rel)?;
    let mut candidate = user_dir.join(name);
    for component in Path::new(rel).components() {
        candidate.push(component.as_os_str());
        if fs::symlink_metadata(&candidate).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(ServiceError::new(
                RpcErrorCode::SkillInvalid,
                "Symbolic links are not permitted",
            ));
        }
    }
    let root_canon = user_dir
        .canonicalize()
        .map_err(|error| ServiceError::new(RpcErrorCode::NotFound, error.to_string()))?
        .join(name);
    let file_canon = candidate
        .canonicalize()
        .map_err(|error| ServiceError::new(RpcErrorCode::NotFound, error.to_string()))?;
    if !file_canon.starts_with(&root_canon) {
        return Err(ServiceError::new(
            RpcErrorCode::SkillInvalid,
            "Skill resource escapes the skill directory",
        ));
    }
    read_regular_resource(&file_canon)
}

fn read_regular_resource(path: &Path) -> ServiceResult<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        #[cfg(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        const FLAGS: i32 = 0x4 | 0x100; // O_NONBLOCK | O_NOFOLLOW
        #[cfg(all(
            any(target_os = "linux", target_os = "android"),
            any(
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "powerpc",
                target_arch = "powerpc64"
            )
        ))]
        const FLAGS: i32 = 0x800 | 0x8000;
        #[cfg(all(
            any(target_os = "linux", target_os = "android"),
            not(any(
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "powerpc",
                target_arch = "powerpc64"
            ))
        ))]
        const FLAGS: i32 = 0x800 | 0x2_0000;
        options.custom_flags(FLAGS);
    }
    let io_error =
        |error: std::io::Error| ServiceError::new(RpcErrorCode::IoError, error.to_string());
    let file = options.open(path).map_err(io_error)?;
    if !file.metadata().map_err(io_error)?.is_file() {
        return Err(ServiceError::new(
            RpcErrorCode::NotFound,
            "Skill resource must be a regular file",
        ));
    }
    // Read only what the tool output cap can show: a longer resource is cut (on a UTF-8
    // boundary) here and gets its truncation marker from the output cap, so a huge file is
    // never held in memory whole.
    const MAX_RESOURCE_BYTES: usize = crate::output_cap::MAX_TOOL_OUTPUT_CHARS * 4 + 4;
    let mut bytes = Vec::new();
    file.take(MAX_RESOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > MAX_RESOURCE_BYTES {
        bytes.truncate(MAX_RESOURCE_BYTES);
        if let Err(error) = std::str::from_utf8(&bytes)
            && error.error_len().is_none()
        {
            bytes.truncate(error.valid_up_to());
        }
    }
    Ok(bytes)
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
        let block = parse_skill("---\nname: metadata-fixture\ndescription: Artist's tags # comment\nmetadata:\n  owner: Local # comment\n---\nBody").unwrap();
        assert_eq!(block.description, "Artist's tags");
        assert_eq!(block.metadata["owner"], "Local");
        let plain = parse_skill(
            "---\nname: metadata-fixture\ndescription: Read an apostrophe ' # comment\nmetadata: {owner: Local ', label: \"quoted, value\"}\n---\nBody",
        )
        .unwrap();
        assert_eq!(plain.description, "Read an apostrophe '");
        assert_eq!(plain.metadata["owner"], "Local '");
        assert_eq!(plain.metadata["label"], "quoted, value");
    }

    #[cfg(unix)]
    #[test]
    fn skill_resource_reads_require_regular_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("demo");
        fs::create_dir_all(root.join("notes")).unwrap();
        let fifo = root.join("notes").join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let dir = temp.path().to_path_buf();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            send.send(read_resource(&dir, "demo", "notes/fifo"))
                .unwrap()
        });
        let error = receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::NotFound);
        assert!(error.message().contains("regular file"));
    }

    #[cfg(unix)]
    #[test]
    fn skill_resource_open_rechecks_the_validated_path() {
        let dir = tempfile::tempdir().unwrap();
        let resource = dir.path().join("resource");
        fs::write(&resource, b"original resource").unwrap();
        let path = resource.canonicalize().unwrap();
        assert_eq!(read_regular_resource(&path).unwrap(), b"original resource");

        let previous = dir.path().join("previous");
        fs::rename(&path, &previous).unwrap();
        std::os::unix::fs::symlink(&previous, &path).unwrap();
        assert!(read_regular_resource(&path).is_err());
        fs::remove_file(&path).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );

        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            send.send(read_regular_resource(&path)).unwrap();
        });
        let error = receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::NotFound);
    }

    #[test]
    fn cached_builtin_skills_match_rendered_output_and_parse_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = LibraryDatabase::open(dir.path().join("skills.sqlite")).unwrap();
        let svc = SkillsService::new(db, dir.path());

        let first_list = svc.list().unwrap();
        let count_after_first = builtin_skill_parse_count();
        assert_eq!(count_after_first, 7);

        for _ in 0..50 {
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

        let detail = svc.get("tag-conventions").unwrap();
        assert_eq!(detail.summary.name, "tag-conventions");
        assert!(detail.raw_markdown.contains("name: tag-conventions"));
        assert_eq!(
            detail.summary.resources,
            ["references/field-formats.md", "references/text-fidelity.md"]
        );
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

        let dir = tempfile::tempdir().unwrap();
        let db = LibraryDatabase::open(dir.path().join("skills.sqlite")).unwrap();
        let svc = SkillsService::new(db, dir.path());

        let unstructured = svc.tools(None).unwrap();
        let plain = unstructured[1]
            .run(json!({"skill": "tag-conventions", "path": "references/text-fidelity.md"}))
            .await
            .unwrap();
        assert!(plain.as_text().unwrap().contains("# Text fidelity"));
        assert!(
            unstructured[1]
                .run(json!({"skill": "tag-conventions", "path": "../SKILL.md"}))
                .await
                .is_err()
        );
        assert!(
            unstructured[1]
                .run(json!({"skill": "tag-conventions", "path": "references/missing.md"}))
                .await
                .is_err()
        );

        let structured = svc.agent_integration(None, ProviderKind::Openai).unwrap();
        let loaded = structured.tools[0]
            .run(json!({"name": "tag-conventions"}))
            .await
            .unwrap();
        assert_eq!(
            loaded.as_json().unwrap()["resources"],
            json!(["references/field-formats.md", "references/text-fidelity.md"])
        );
        let res = structured.tools[1]
            .run(json!({"skill": "tag-conventions", "path": "references/field-formats.md"}))
            .await
            .unwrap();
        let res_json = res.as_json().unwrap();
        assert_eq!(res_json["skill"], "tag-conventions");
        assert_eq!(res_json["path"], "references/field-formats.md");
        assert_eq!(res_json["encoding"], "utf8");
        assert!(
            res_json["content"]
                .as_str()
                .unwrap()
                .contains("# Field formats")
        );
        assert!(
            structured.tools[1]
                .run(json!({"skill": "tag-conventions", "path": "references/../SKILL.md"}))
                .await
                .is_err()
        );
    }

    #[test]
    fn skill_mutation_mutex_recovers_after_poison() {
        let _ = std::thread::spawn(|| {
            let _guard = SKILL_MUTATION.lock().unwrap();
            panic!("poison skill mutation");
        })
        .join();
        let dir = tempfile::tempdir().unwrap();
        let db = LibraryDatabase::open(dir.path().join("skills.sqlite")).unwrap();
        let svc = SkillsService::new(db, dir.path());
        let summary = svc.set_enabled("album-cleanup", false).unwrap();
        assert!(!summary.enabled);
        let restored = svc.set_enabled("album-cleanup", true).unwrap();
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
