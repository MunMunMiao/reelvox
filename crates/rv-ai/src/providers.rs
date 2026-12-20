//! 3-protocol AI provider catalog (`Anthropic`, `Openai`, `Google`), per-provider `provider_models`
//! catalog management, upstream model discovery, and encrypted API keys.
//!
//! Plaintext API keys never appear on [`ProviderSummary`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use rv_core::{
    CreateProviderInput, ModelSource, ORDERED_REASONING_EFFORTS, OpenaiApiMode, ProviderKind,
    ProviderModelEntry, ProviderSummary, ProviderTestResult, ReasoningEffort, UpdateProviderInput,
    UpsertProviderModelInput, resolve_supported_reasoning_efforts,
};
use rv_db::{Connection, LibraryDatabase, OptionalExtension};
use rv_secrets::SecretStore;
use serde_json::Value;
use url::Url;

use crate::error::{ServiceError, ServiceResult};
use crate::proxy::{build_global_http_client, load_global_proxy_settings};
use crate::url_policy::{UrlProblem, provider_base_url_problem, provider_optional_url_problem};

const SECRET_NAMESPACE: &str = "provider";
const PROVIDER_SELECT: &str = r#"SELECT "id", "kind", "name", "api_url", "models_url", "openai_api_mode", "options", "enabled", "created_at" FROM "providers""#;
const DEFAULT_MODELS_TIMEOUT: Duration = Duration::from_secs(15);

macro_rules! map_provider_row {
    ($row:expr) => {{
        let row = $row;
        Ok(ProviderRow {
            id: row.get(0)?,
            kind: row.get(1)?,
            name: row.get(2)?,
            api_url: row.get(3)?,
            models_url: row.get(4)?,
            openai_api_mode: row.get(5)?,
            options: row.get(6)?,
            enabled: row.get::<_, i64>(7)? != 0,
            created_at: row.get(8)?,
        })
    }};
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct ProvidersRepository {
    db: LibraryDatabase,
    secrets: SecretStore,
}

impl ProvidersRepository {
    pub fn new(db: LibraryDatabase, secrets: SecretStore) -> Self {
        Self { db, secrets }
    }

    pub fn database(&self) -> &LibraryDatabase {
        &self.db
    }

    pub fn secrets(&self) -> &SecretStore {
        &self.secrets
    }

    pub(crate) fn http_client_for(
        &self,
        target_url: Option<&str>,
        timeout: Option<Duration>,
    ) -> ServiceResult<reqwest::Client> {
        let proxy = load_global_proxy_settings(&self.db)?;
        build_global_http_client(
            &proxy,
            Some(&self.secrets),
            target_url,
            reqwest::redirect::Policy::limited(10),
            timeout,
        )
    }

    pub fn list_providers(&self) -> ServiceResult<Vec<ProviderSummary>> {
        let keyed: BTreeSet<String> = self
            .secrets
            .list_keys(SECRET_NAMESPACE)?
            .into_iter()
            .collect();
        let (rows, mut models_by_provider) = self.db.with_conn(|conn| {
            let mut stmt =
                conn.prepare_cached(&format!(r#"{PROVIDER_SELECT} ORDER BY "id" ASC"#))?;
            let providers = stmt
                .query_map([], |row| map_provider_row!(row))?
                .collect::<Result<Vec<_>, _>>()?;
            let models = load_all_provider_models_on(conn)?;
            Ok((providers, models))
        })?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let has_key = keyed.contains(&row.id.to_string());
                let models = models_by_provider.remove(&row.id).unwrap_or_default();
                row.into_summary(has_key, models)
            })
            .collect())
    }

    pub fn get_provider(&self, id: i64) -> ServiceResult<ProviderSummary> {
        let (row, models) = self.db.with_conn(|conn| {
            let row = conn
                .prepare_cached(&format!(r#"{PROVIDER_SELECT} WHERE "id" = ?1"#))?
                .query_row([id], |row| map_provider_row!(row))
                .optional()?;
            let Some(row) = row else {
                return Ok((None, Vec::new()));
            };
            let models = load_provider_models_on(conn, id)?;
            Ok((Some(row), models))
        })?;
        let row =
            row.ok_or_else(|| ServiceError::not_found(format!("Provider {id} was not found")))?;
        let has_api_key = self.secrets.has_secret(SECRET_NAMESPACE, &id.to_string())?;
        Ok(row.into_summary(has_api_key, models))
    }

    /// Provider row plus the resolved credential used by adapters.
    /// Decryption failures surface as keyring errors and never as an empty key.
    pub fn get_provider_with_secret(&self, id: i64) -> ServiceResult<(ProviderSummary, String)> {
        let provider = self.get_provider(id)?;
        let api_key = self.resolve_api_key(&provider)?;
        Ok((provider, api_key))
    }

    /// Fallback enabled provider used only when a historical conversation's `provider_id` was deleted.
    pub fn resolve_fallback_provider(&self) -> ServiceResult<Option<ProviderSummary>> {
        Ok(self
            .list_providers()?
            .into_iter()
            .find(|provider| provider.enabled))
    }

    pub fn create_provider(&self, input: CreateProviderInput) -> ServiceResult<ProviderSummary> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(ServiceError::invalid_arg("Provider name must be non-empty"));
        }
        if self.name_taken(&name, None)? {
            return Err(ServiceError::already_exists(format!(
                "Provider \"{name}\" already exists"
            )));
        }
        let mut options = input.options.clone().unwrap_or_default();
        let allow_insecure = allow_insecure_from_options(&options);
        let api_url = validate_provider_url(input.api_url.as_deref(), allow_insecure, "API URL")?;
        let models_url =
            validate_provider_url(input.models_url.as_deref(), allow_insecure, "models URL")?;
        let openai_api_mode = input
            .openai_api_mode
            .or_else(|| openai_mode_from_options(&options))
            .unwrap_or_default();
        sync_openai_mode_option(input.kind, openai_api_mode, &mut options);

        let initial_models = prepare_initial_models(input.kind, input.models.as_deref())?;
        let enabled = input.enabled.unwrap_or(true);
        let now = rv_core::now_iso();

        let id = self.db.with_transaction(|tx| {
            tx.prepare_cached(
                r#"INSERT INTO "providers"
                   ("kind", "name", "api_url", "models_url", "openai_api_mode", "options", "created_at", "enabled")
                   VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"#,
            )?
            .execute((
                input.kind.as_str(),
                &name,
                api_url.as_deref(),
                models_url.as_deref(),
                openai_api_mode.as_str(),
                serde_json::to_string(&options).unwrap_or_else(|_| "{}".to_owned()),
                &now,
                i64::from(enabled),
            ))?;
            let provider_id = tx.last_insert_rowid();
            for (pos, entry) in initial_models.iter().enumerate() {
                insert_provider_model_on(tx, provider_id, entry, pos)?;
            }
            Ok(provider_id)
        })?;

        if let Some(trimmed) = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            && let Err(error) = self
                .secrets
                .set_secret(SECRET_NAMESPACE, &id.to_string(), trimmed)
        {
            let _ = self.db.with_conn(|conn| {
                conn.prepare_cached(r#"DELETE FROM "providers" WHERE "id" = ?1"#)?
                    .execute([id])?;
                Ok(())
            });
            return Err(error.into());
        }
        self.get_provider(id)
    }

    pub fn update_provider(&self, input: UpdateProviderInput) -> ServiceResult<ProviderSummary> {
        let current = self.get_provider(input.id)?;
        let next_name = input
            .name
            .as_deref()
            .map(str::trim)
            .unwrap_or(current.name.as_str())
            .to_owned();
        if next_name.is_empty() {
            return Err(ServiceError::invalid_arg("Provider name must be non-empty"));
        }
        if next_name != current.name && self.name_taken(&next_name, Some(input.id))? {
            return Err(ServiceError::already_exists(format!(
                "Provider \"{next_name}\" already exists"
            )));
        }
        let mut next_options = input
            .options
            .clone()
            .unwrap_or_else(|| current.options.clone());
        let allow_insecure = allow_insecure_from_options(&next_options);

        let raw_next_api_url = match &input.api_url {
            None => current.api_url.as_deref(),
            Some(None) => None,
            Some(Some(raw)) => Some(raw.as_str()),
        };
        let next_api_url = validate_provider_url(raw_next_api_url, allow_insecure, "API URL")?;

        let raw_next_models_url = match &input.models_url {
            None => current.models_url.as_deref(),
            Some(None) => None,
            Some(Some(raw)) => Some(raw.as_str()),
        };
        let next_models_url =
            validate_provider_url(raw_next_models_url, allow_insecure, "models URL")?;

        let next_mode = input
            .openai_api_mode
            .or_else(|| input.options.as_ref().and_then(openai_mode_from_options))
            .unwrap_or(current.openai_api_mode);
        sync_openai_mode_option(current.kind, next_mode, &mut next_options);

        let enabled = input.enabled.unwrap_or(current.enabled);
        self.db.with_conn(|conn| {
            conn.prepare_cached(
                r#"UPDATE "providers"
                   SET "name" = ?1, "api_url" = ?2, "models_url" = ?3, "openai_api_mode" = ?4,
                       "options" = ?5, "enabled" = ?6
                   WHERE "id" = ?7"#,
            )?
            .execute((
                &next_name,
                next_api_url.as_deref(),
                next_models_url.as_deref(),
                next_mode.as_str(),
                serde_json::to_string(&next_options).unwrap_or_else(|_| "{}".to_owned()),
                i64::from(enabled),
                input.id,
            ))?;
            Ok(())
        })?;
        self.get_provider(input.id)
    }

    pub fn delete_provider(&self, id: i64) -> ServiceResult<()> {
        self.get_provider(id)?;
        self.db.with_conn(|conn| {
            conn.prepare_cached(r#"DELETE FROM "providers" WHERE "id" = ?1"#)?
                .execute([id])?;
            Ok(())
        })?;
        self.secrets
            .delete_secret(SECRET_NAMESPACE, &id.to_string())?;
        Ok(())
    }

    pub fn set_api_key(&self, id: i64, api_key: &str) -> ServiceResult<()> {
        self.get_provider(id)?;
        let trimmed = api_key.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_arg("API key must be non-empty"));
        }
        self.secrets
            .set_secret(SECRET_NAMESPACE, &id.to_string(), trimmed)?;
        Ok(())
    }

    pub fn clear_api_key(&self, id: i64) -> ServiceResult<()> {
        self.get_provider(id)?;
        self.secrets
            .delete_secret(SECRET_NAMESPACE, &id.to_string())?;
        Ok(())
    }

    pub fn resolve_api_key(&self, provider: &ProviderSummary) -> ServiceResult<String> {
        let key = provider.id.to_string();
        match self.secrets.get_secret(SECRET_NAMESPACE, &key)? {
            Some(secret) => Ok(secret),
            None if provider.kind == ProviderKind::Openai && provider.api_url.is_some() => {
                // Custom / self-hosted OpenAI-compatible servers (e.g. Ollama / vLLM / llama.cpp)
                // frequently run without bearer authentication.
                Ok(String::new())
            }
            None => Err(rv_secrets::KeyringError::secret_missing(format!(
                "Secret \"{SECRET_NAMESPACE}/{key}\" is not configured"
            ))
            .into()),
        }
    }

    /// Lists all `provider_models` entries belonging to `provider_id` in catalog display order.
    pub fn list_provider_models(&self, provider_id: i64) -> ServiceResult<Vec<ProviderModelEntry>> {
        self.ensure_provider_exists(provider_id)?;
        self.db
            .with_conn(|conn| load_provider_models_on(conn, provider_id))
            .map_err(Into::into)
    }

    /// Adds a `ModelSource::Manual` model entry to `provider_id`, enforcing `UNIQUE(provider_id, model_id)`.
    pub fn add_manual_model(
        &self,
        provider_id: i64,
        model_id: &str,
        display_name: Option<&str>,
        reasoning_efforts: Vec<ReasoningEffort>,
        enabled: bool,
    ) -> ServiceResult<ProviderModelEntry> {
        self.ensure_provider_exists(provider_id)?;
        let clean_id = normalize_model_id(model_id)?;
        let clean_display = normalize_display_name(display_name);
        let clean_efforts = canonicalize_reasoning_efforts(&reasoning_efforts);
        let entry = ProviderModelEntry {
            id: clean_id.clone(),
            display_name: clean_display,
            source: ModelSource::Manual,
            supported_reasoning_efforts: clean_efforts,
            enabled,
        };
        let conflict = self.db.with_transaction(|tx| {
            let exists = model_exists_on(tx, provider_id, &clean_id)?;
            if exists {
                return Ok(true);
            }
            let next_pos: i64 = tx
                .prepare_cached(
                    r#"SELECT COALESCE(MAX("position"), -1) + 1 FROM "provider_models" WHERE "provider_id" = ?1"#,
                )?
                .query_row([provider_id], |r| r.get(0))?;
            insert_provider_model_on(
                tx,
                provider_id,
                &entry,
                usize::try_from(next_pos.max(0)).unwrap_or(0),
            )?;
            Ok(false)
        })?;
        if conflict {
            return Err(ServiceError::conflict(format!(
                "Model \"{clean_id}\" already exists on provider {provider_id}"
            )));
        }
        Ok(entry)
    }

    /// Updates an existing model entry on `provider_id` (including optional rename from
    /// `original_model_id -> id`, `display_name`, `supported_reasoning_efforts`, and `enabled`),
    /// rejecting any `model_id` collision within the same provider.
    pub fn update_provider_model(
        &self,
        input: UpsertProviderModelInput,
    ) -> ServiceResult<ProviderModelEntry> {
        self.ensure_provider_exists(input.provider_id)?;
        let new_id = normalize_model_id(&input.id)?;
        let target_id = match input.original_model_id.as_deref() {
            Some(orig) => normalize_model_id(orig)?,
            None => new_id.clone(),
        };
        let clean_display = normalize_display_name(input.display_name.as_deref());
        let clean_efforts = canonicalize_reasoning_efforts(&input.supported_reasoning_efforts);
        let efforts_json =
            serde_json::to_string(&clean_efforts).unwrap_or_else(|_| "[]".to_owned());

        enum Outcome {
            NotFound,
            Conflict,
            Updated(ModelSource),
        }

        let outcome = self.db.with_transaction(|tx| {
            let existing_source: Option<String> = tx
                .prepare_cached(
                    r#"SELECT "source" FROM "provider_models" WHERE "provider_id" = ?1 AND "model_id" = ?2"#,
                )?
                .query_row((input.provider_id, target_id.as_str()), |r| r.get(0))
                .optional()?;
            let Some(raw_source) = existing_source else {
                return Ok(Outcome::NotFound);
            };
            if new_id != target_id && model_exists_on(tx, input.provider_id, &new_id)? {
                return Ok(Outcome::Conflict);
            }
            let next_source = if new_id != target_id {
                ModelSource::Manual
            } else {
                parse_model_source(&raw_source)
            };
            tx.prepare_cached(
                r#"UPDATE "provider_models"
                   SET "model_id" = ?1, "display_name" = ?2, "source" = ?3,
                       "reasoning_efforts_json" = ?4, "enabled" = ?5
                   WHERE "provider_id" = ?6 AND "model_id" = ?7"#,
            )?
            .execute((
                &new_id,
                clean_display.as_deref(),
                model_source_str(next_source),
                &efforts_json,
                i64::from(input.enabled),
                input.provider_id,
                &target_id,
            ))?;
            Ok(Outcome::Updated(next_source))
        })?;

        match outcome {
            Outcome::NotFound => Err(ServiceError::not_found(format!(
                "Model \"{target_id}\" was not found on provider {}",
                input.provider_id
            ))),
            Outcome::Conflict => Err(ServiceError::conflict(format!(
                "Model \"{new_id}\" already exists on provider {}",
                input.provider_id
            ))),
            Outcome::Updated(source) => Ok(ProviderModelEntry {
                id: new_id,
                display_name: clean_display,
                source,
                supported_reasoning_efforts: clean_efforts,
                enabled: input.enabled,
            }),
        }
    }

    /// Unified RPC entry point (`providers.upsertModel`): adds a manual model when
    /// `original_model_id` is `None`, or updates an existing model when `original_model_id` is `Some`.
    pub fn upsert_provider_model(
        &self,
        input: UpsertProviderModelInput,
    ) -> ServiceResult<ProviderModelEntry> {
        if input.original_model_id.is_none() {
            self.add_manual_model(
                input.provider_id,
                &input.id,
                input.display_name.as_deref(),
                input.supported_reasoning_efforts,
                input.enabled,
            )
        } else {
            self.update_provider_model(input)
        }
    }

    /// Deletes a `ModelSource::Manual` model entry (`NotFound` if missing, `Conflict` if `AutoFetched`).
    pub fn delete_manual_model(&self, provider_id: i64, model_id: &str) -> ServiceResult<()> {
        self.ensure_provider_exists(provider_id)?;
        let clean_id = normalize_model_id(model_id)?;
        enum Outcome {
            NotFound,
            NotManual,
            Deleted,
        }
        let outcome = self.db.with_transaction(|tx| {
            let source: Option<String> = tx
                .prepare_cached(
                    r#"SELECT "source" FROM "provider_models" WHERE "provider_id" = ?1 AND "model_id" = ?2"#,
                )?
                .query_row((provider_id, clean_id.as_str()), |r| r.get(0))
                .optional()?;
            let Some(source) = source else {
                return Ok(Outcome::NotFound);
            };
            if parse_model_source(&source) != ModelSource::Manual {
                return Ok(Outcome::NotManual);
            }
            tx.prepare_cached(
                r#"DELETE FROM "provider_models" WHERE "provider_id" = ?1 AND "model_id" = ?2"#,
            )?
            .execute((provider_id, clean_id.as_str()))?;
            Ok(Outcome::Deleted)
        })?;
        match outcome {
            Outcome::NotFound => Err(ServiceError::not_found(format!(
                "Model \"{clean_id}\" was not found on provider {provider_id}"
            ))),
            Outcome::NotManual => Err(ServiceError::conflict(format!(
                "Auto-fetched model \"{clean_id}\" cannot be deleted via delete_manual_model"
            ))),
            Outcome::Deleted => Ok(()),
        }
    }

    /// Deletes any model row from `provider_models` (`providers.deleteModel`).
    pub fn delete_provider_model(&self, provider_id: i64, model_id: &str) -> ServiceResult<()> {
        self.ensure_provider_exists(provider_id)?;
        let clean_id = normalize_model_id(model_id)?;
        let deleted = self.db.with_conn(|conn| {
            Ok(conn
                .prepare_cached(
                    r#"DELETE FROM "provider_models" WHERE "provider_id" = ?1 AND "model_id" = ?2"#,
                )?
                .execute((provider_id, clean_id.as_str()))?)
        })?;
        if deleted == 0 {
            return Err(ServiceError::not_found(format!(
                "Model \"{clean_id}\" was not found on provider {provider_id}"
            )));
        }
        Ok(())
    }

    /// Fetches the upstream models catalog using the active global proxy, extracts reasoning
    /// efforts via `rv_core::model_reasoning` + upstream metadata, and merges `AutoFetched` rows
    /// into `provider_models` while preserving user `enabled` toggles and `Manual` entries.
    pub async fn fetch_provider_models(
        &self,
        provider_id: i64,
    ) -> ServiceResult<Vec<ProviderModelEntry>> {
        self.fetch_provider_models_with_timeout(provider_id, DEFAULT_MODELS_TIMEOUT)
            .await
    }

    pub async fn fetch_provider_models_with_timeout(
        &self,
        provider_id: i64,
        timeout: Duration,
    ) -> ServiceResult<Vec<ProviderModelEntry>> {
        let fetched = self.probe_upstream_models(provider_id, timeout).await?;
        self.db.with_transaction(|tx| {
            let existing = load_provider_models_on(tx, provider_id)?;
            let mut manual_ids = BTreeSet::new();
            let mut auto_existing: HashMap<String, ProviderModelEntry> = HashMap::new();
            for item in existing {
                match item.source {
                    ModelSource::Manual => {
                        manual_ids.insert(item.id);
                    }
                    ModelSource::AutoFetched => {
                        auto_existing.insert(item.id.clone(), item);
                    }
                }
            }

            // Remove stale auto-fetched rows while leaving all Manual entries intact.
            tx.prepare_cached(
                r#"DELETE FROM "provider_models" WHERE "provider_id" = ?1 AND "source" != 'manual'"#,
            )?
            .execute([provider_id])?;

            let mut pos = 0usize;
            for mut upstream in fetched {
                if manual_ids.contains(&upstream.id) {
                    // Never overwrite a Manual entry with an AutoFetched duplicate.
                    continue;
                }
                if let Some(prev) = auto_existing.get(&upstream.id) {
                    upstream.enabled = prev.enabled;
                    if prev.display_name.is_some() {
                        upstream.display_name = prev.display_name.clone();
                    }
                }
                upstream.source = ModelSource::AutoFetched;
                insert_provider_model_on(tx, provider_id, &upstream, pos)?;
                pos += 1;
            }

            // Re-number manual entries monotonically after auto-fetched rows so ordering stays clean.
            let manual_ordered: Vec<String> = {
                let mut stmt = tx.prepare_cached(
                    r#"SELECT "model_id" FROM "provider_models"
                       WHERE "provider_id" = ?1 AND "source" = 'manual'
                       ORDER BY "position" ASC, "model_id" ASC"#,
                )?;
                let rows = stmt.query_map([provider_id], |r| r.get::<_, String>(0))?;
                rows.collect::<Result<Vec<_>, _>>()?
            };
            for mid in manual_ordered {
                tx.prepare_cached(
                    r#"UPDATE "provider_models" SET "position" = ?1
                       WHERE "provider_id" = ?2 AND "model_id" = ?3"#,
                )?
                .execute((i64::try_from(pos).unwrap_or(0), provider_id, &mid))?;
                pos += 1;
            }
            Ok(())
        })?;
        self.list_provider_models(provider_id)
    }

    /// Probes upstream model IDs without mutating `provider_models`.
    pub async fn list_models(&self, id: i64, timeout: Duration) -> ServiceResult<Vec<String>> {
        let entries = self.probe_upstream_models(id, timeout).await?;
        Ok(entries.into_iter().map(|entry| entry.id).collect())
    }

    pub async fn test_connection(&self, id: i64) -> ServiceResult<ProviderTestResult> {
        let started = Instant::now();
        let models = self
            .probe_upstream_models(id, Duration::from_secs(10))
            .await?;
        let latency_ms = (started.elapsed().as_secs_f64() * 1000.0).round().max(1.0);
        Ok(ProviderTestResult {
            ok: true,
            latency_ms,
            model_count: i64::try_from(models.len()).unwrap_or(i64::MAX),
        })
    }

    async fn probe_upstream_models(
        &self,
        id: i64,
        timeout: Duration,
    ) -> ServiceResult<Vec<ProviderModelEntry>> {
        let provider = self.get_provider(id)?;
        let api_key = self.resolve_api_key(&provider)?;
        let probe = build_models_probe_request(&provider, &api_key);
        let mut headers = HeaderMap::new();
        for (name, value) in &probe.headers {
            if let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                headers.insert(name, value);
            }
        }
        let http = self.http_client_for(Some(&probe.url), Some(timeout))?;
        let response = http
            .get(&probe.url)
            .headers(headers)
            .timeout(timeout)
            .send()
            .await
            .map_err(|error| classify_transport_error(&error, &provider.name))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(classify_http_status(status.as_u16(), &body, &provider.name));
        }
        parse_upstream_models(&body, provider.kind, &provider.name)
    }

    fn ensure_provider_exists(&self, id: i64) -> ServiceResult<()> {
        let found = self.db.with_conn(|conn| {
            Ok(conn
                .prepare_cached(r#"SELECT 1 FROM "providers" WHERE "id" = ?1 LIMIT 1"#)?
                .query_row([id], |row| row.get::<_, i64>(0))
                .optional()?
                .is_some())
        })?;
        if found {
            Ok(())
        } else {
            Err(ServiceError::not_found(format!(
                "Provider {id} was not found"
            )))
        }
    }

    fn name_taken(&self, name: &str, exclude: Option<i64>) -> ServiceResult<bool> {
        self.db
            .with_conn(|conn| {
                let found = if let Some(exclude) = exclude {
                    conn.prepare_cached(
                        r#"SELECT "id" FROM "providers" WHERE "name" = ?1 AND "id" != ?2"#,
                    )?
                    .query_row((name, exclude), |row| row.get::<_, i64>(0))
                    .optional()?
                } else {
                    conn.prepare_cached(r#"SELECT "id" FROM "providers" WHERE "name" = ?1"#)?
                        .query_row([name], |row| row.get::<_, i64>(0))
                        .optional()?
                };
                Ok(found.is_some())
            })
            .map_err(Into::into)
    }
}

#[derive(Clone)]
struct ProviderRow {
    id: i64,
    kind: String,
    name: String,
    api_url: Option<String>,
    models_url: Option<String>,
    openai_api_mode: String,
    options: String,
    enabled: bool,
    created_at: Option<String>,
}

impl ProviderRow {
    fn into_summary(self, has_api_key: bool, models: Vec<ProviderModelEntry>) -> ProviderSummary {
        let kind = parse_kind(&self.kind);
        let options = parse_object(&self.options);
        let openai_api_mode = parse_openai_mode(&self.openai_api_mode)
            .or_else(|| openai_mode_from_options(&options))
            .unwrap_or_default();
        ProviderSummary {
            id: self.id,
            kind,
            name: self.name,
            api_url: self
                .api_url
                .map(|u| u.trim().trim_end_matches('/').to_owned())
                .filter(|u| !u.is_empty()),
            models_url: self
                .models_url
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty()),
            openai_api_mode,
            models,
            options,
            enabled: self.enabled,
            has_api_key,
            created_at: self.created_at,
        }
    }
}

fn parse_kind(raw: &str) -> ProviderKind {
    match raw {
        "anthropic" => ProviderKind::Anthropic,
        "google" | "gemini" => ProviderKind::Google,
        _ => ProviderKind::Openai,
    }
}

fn parse_openai_mode(raw: &str) -> Option<OpenaiApiMode> {
    match raw.trim() {
        "responses" => Some(OpenaiApiMode::Responses),
        "chat-completions" => Some(OpenaiApiMode::ChatCompletions),
        _ => None,
    }
}

pub(crate) fn openai_mode_from_options(options: &BTreeMap<String, Value>) -> Option<OpenaiApiMode> {
    for key in ["openaiApiMode", "api", "apiStyle", "wireApi"] {
        if let Some(raw) = options.get(key).and_then(Value::as_str)
            && let Some(mode) = parse_openai_mode(raw)
        {
            return Some(mode);
        }
    }
    None
}

fn sync_openai_mode_option(
    kind: ProviderKind,
    mode: OpenaiApiMode,
    options: &mut BTreeMap<String, Value>,
) {
    if kind == ProviderKind::Openai {
        options.insert(
            "openaiApiMode".to_owned(),
            Value::String(mode.as_str().to_owned()),
        );
        if options.contains_key("api") {
            options.insert("api".to_owned(), Value::String(mode.as_str().to_owned()));
        }
    }
}

fn allow_insecure_from_options(options: &BTreeMap<String, Value>) -> bool {
    options.get("allowInsecureHttp").and_then(Value::as_bool) == Some(true)
}

fn parse_object(raw: &str) -> BTreeMap<String, Value> {
    serde_json::from_str::<BTreeMap<String, Value>>(raw).unwrap_or_default()
}

fn model_source_str(source: ModelSource) -> &'static str {
    match source {
        ModelSource::AutoFetched => "auto-fetched",
        ModelSource::Manual => "manual",
    }
}

fn parse_model_source(raw: &str) -> ModelSource {
    match raw {
        "manual" => ModelSource::Manual,
        _ => ModelSource::AutoFetched,
    }
}

fn normalize_model_id(raw: &str) -> ServiceResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ServiceError::invalid_arg("Model ID must be non-empty"));
    }
    Ok(trimmed.to_owned())
}

fn normalize_display_name(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn canonicalize_reasoning_efforts(efforts: &[ReasoningEffort]) -> Vec<ReasoningEffort> {
    ORDERED_REASONING_EFFORTS
        .iter()
        .copied()
        .filter(|candidate| efforts.contains(candidate))
        .collect()
}

fn prepare_initial_models(
    kind: ProviderKind,
    models: Option<&[ProviderModelEntry]>,
) -> ServiceResult<Vec<ProviderModelEntry>> {
    let Some(models) = models else {
        return Ok(Vec::new());
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(models.len());
    for entry in models {
        let id = normalize_model_id(&entry.id)?;
        if !seen.insert(id.clone()) {
            return Err(ServiceError::conflict(format!(
                "Duplicate model ID \"{id}\" in provider model catalog"
            )));
        }
        let efforts = if entry.supported_reasoning_efforts.is_empty() {
            resolve_supported_reasoning_efforts(kind, &id).to_vec()
        } else {
            canonicalize_reasoning_efforts(&entry.supported_reasoning_efforts)
        };
        out.push(ProviderModelEntry {
            id,
            display_name: normalize_display_name(entry.display_name.as_deref()),
            source: entry.source,
            supported_reasoning_efforts: efforts,
            enabled: entry.enabled,
        });
    }
    Ok(out)
}

fn model_exists_on(conn: &Connection, provider_id: i64, model_id: &str) -> rv_db::DbResult<bool> {
    Ok(conn
        .prepare_cached(
            r#"SELECT 1 FROM "provider_models" WHERE "provider_id" = ?1 AND "model_id" = ?2 LIMIT 1"#,
        )?
        .query_row((provider_id, model_id), |r| r.get::<_, i64>(0))
        .optional()?
        .is_some())
}

fn insert_provider_model_on(
    conn: &Connection,
    provider_id: i64,
    entry: &ProviderModelEntry,
    position: usize,
) -> rv_db::DbResult<()> {
    let efforts_json = serde_json::to_string(&entry.supported_reasoning_efforts)
        .unwrap_or_else(|_| "[]".to_owned());
    conn.prepare_cached(
        r#"INSERT INTO "provider_models"
           ("provider_id", "model_id", "display_name", "source", "reasoning_efforts_json", "enabled", "position")
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"#,
    )?
    .execute((
        provider_id,
        &entry.id,
        entry.display_name.as_deref(),
        model_source_str(entry.source),
        &efforts_json,
        i64::from(entry.enabled),
        i64::try_from(position).unwrap_or(0),
    ))?;
    Ok(())
}

macro_rules! map_provider_model_row {
    ($row:expr) => {{
        let row = $row;
        let provider_id: i64 = row.get(0)?;
        let id: String = row.get(1)?;
        let display_name: Option<String> = row.get(2)?;
        let source_raw: String = row.get(3)?;
        let efforts_raw: String = row.get(4)?;
        let enabled: i64 = row.get(5)?;
        let efforts: Vec<ReasoningEffort> = serde_json::from_str(&efforts_raw).unwrap_or_default();
        Ok((
            provider_id,
            ProviderModelEntry {
                id,
                display_name: normalize_display_name(display_name.as_deref()),
                source: parse_model_source(&source_raw),
                supported_reasoning_efforts: canonicalize_reasoning_efforts(&efforts),
                enabled: enabled != 0,
            },
        ))
    }};
}

fn load_provider_models_on(
    conn: &Connection,
    provider_id: i64,
) -> rv_db::DbResult<Vec<ProviderModelEntry>> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "provider_id", "model_id", "display_name", "source", "reasoning_efforts_json", "enabled"
           FROM "provider_models"
           WHERE "provider_id" = ?1
           ORDER BY "position" ASC, "model_id" ASC"#,
    )?;
    let rows = stmt.query_map([provider_id], |r| map_provider_model_row!(r))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?.1);
    }
    Ok(out)
}

fn load_all_provider_models_on(
    conn: &Connection,
) -> rv_db::DbResult<HashMap<i64, Vec<ProviderModelEntry>>> {
    let mut stmt = conn.prepare_cached(
        r#"SELECT "provider_id", "model_id", "display_name", "source", "reasoning_efforts_json", "enabled"
           FROM "provider_models"
           ORDER BY "provider_id" ASC, "position" ASC, "model_id" ASC"#,
    )?;
    let rows = stmt.query_map([], |r| map_provider_model_row!(r))?;
    let mut map: HashMap<i64, Vec<ProviderModelEntry>> = HashMap::new();
    for row in rows {
        let (pid, entry) = row?;
        map.entry(pid).or_default().push(entry);
    }
    Ok(map)
}

/// Validates and normalizes an optional provider `api_url` or `models_url` (`None` when blank).
pub fn validate_provider_url(
    raw: Option<&str>,
    allow_insecure_http: bool,
    label: &str,
) -> ServiceResult<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim().trim_end_matches('/').to_owned();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match provider_optional_url_problem(Some(raw), allow_insecure_http) {
        Some(UrlProblem::Required) => Err(ServiceError::invalid_arg(format!(
            "Provider {label} is required"
        ))),
        Some(UrlProblem::Invalid) => Err(ServiceError::invalid_arg(format!(
            "Invalid provider {label}: {trimmed}"
        ))),
        Some(UrlProblem::Insecure) => {
            let host = Url::parse(&trimmed)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_owned))
                .unwrap_or_default();
            Err(ServiceError::invalid_arg(format!(
                "Insecure HTTP {label} rejected for non-loopback host \"{host}\""
            )))
        }
        None => Ok(Some(trimmed)),
    }
}

/// Validates a provider base URL string; returns `""` when blank (meaning use official fallback).
pub fn validate_provider_base_url(
    kind: ProviderKind,
    raw_base_url: &str,
    allow_insecure_http: bool,
) -> ServiceResult<String> {
    let trimmed = raw_base_url.trim().trim_end_matches('/').to_owned();
    match provider_base_url_problem(kind, raw_base_url, allow_insecure_http) {
        Some(UrlProblem::Required) => Err(ServiceError::invalid_arg(
            "Provider API URL must be non-empty",
        )),
        Some(UrlProblem::Invalid) => Err(ServiceError::invalid_arg(format!(
            "Invalid provider API URL: {trimmed}"
        ))),
        Some(UrlProblem::Insecure) => {
            let host = Url::parse(&trimmed)
                .ok()
                .and_then(|parsed| parsed.host_str().map(str::to_owned))
                .unwrap_or_default();
            Err(ServiceError::invalid_arg(format!(
                "Insecure HTTP API URL rejected for non-loopback host \"{host}\""
            )))
        }
        None => Ok(trimmed),
    }
}

/// Builds the HTTP request (URL + authentication headers) used to fetch a provider's model list.
///
/// Honors `provider.models_url` when set; otherwise derives the models endpoint from
/// `provider.api_url` or the official fallback URL for `provider.kind`:
/// - `Anthropic`: `https://api.anthropic.com/v1/models`
/// - `Openai`: `https://api.openai.com/v1/models`
/// - `Google`: `https://generativelanguage.googleapis.com/v1beta/models`
pub fn build_models_probe_request(provider: &ProviderSummary, api_key: &str) -> ProbeRequest {
    let url = provider
        .models_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let custom_api = provider
                .api_url
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/'))
                .filter(|s| !s.is_empty());
            if let Some(api) = custom_api
                && api.ends_with("/models")
            {
                api.to_owned()
            } else {
                provider.kind.default_models_url(custom_api)
            }
        });

    let headers = match provider.kind {
        ProviderKind::Anthropic => vec![
            ("x-api-key".to_owned(), api_key.to_owned()),
            ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
        ],
        ProviderKind::Google => vec![("x-goog-api-key".to_owned(), api_key.to_owned())],
        ProviderKind::Openai => bearer_headers(api_key),
    };
    ProbeRequest { url, headers }
}

fn bearer_headers(api_key: &str) -> Vec<(String, String)> {
    if api_key.is_empty() {
        Vec::new()
    } else {
        vec![("Authorization".to_owned(), format!("Bearer {api_key}"))]
    }
}

fn parse_upstream_models(
    body: &str,
    kind: ProviderKind,
    provider_name: &str,
) -> ServiceResult<Vec<ProviderModelEntry>> {
    let value = serde_json::from_str::<Value>(body).map_err(|err| {
        ServiceError::provider_error(format!(
            "Provider \"{provider_name}\" returned invalid models JSON: {err}"
        ))
    })?;
    let Some(object) = value.as_object() else {
        return Err(ServiceError::provider_error(format!(
            "Provider \"{provider_name}\" returned a non-object models response"
        )));
    };

    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(data) = object.get("data") {
        let Some(data) = data.as_array() else {
            return Err(ServiceError::provider_error(format!(
                "Provider \"{provider_name}\" returned invalid \"data\" field in models response"
            )));
        };
        for item in data {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(raw_id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = raw_id.trim();
            if id.is_empty() || !seen.insert(id.to_owned()) {
                continue;
            }
            let display_name = extract_upstream_display_name(obj, id);
            let efforts = extract_upstream_reasoning_efforts(kind, id, obj);
            entries.push(ProviderModelEntry {
                id: id.to_owned(),
                display_name,
                source: ModelSource::AutoFetched,
                supported_reasoning_efforts: efforts,
                enabled: true,
            });
        }
    }

    if let Some(models) = object.get("models") {
        let Some(models) = models.as_array() else {
            return Err(ServiceError::provider_error(format!(
                "Provider \"{provider_name}\" returned invalid \"models\" field in models response"
            )));
        };
        for item in models {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if kind == ProviderKind::Google
                && let Some(methods) = obj
                    .get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                && !methods.is_empty()
                && !methods.iter().any(|m| {
                    m.as_str()
                        .is_some_and(|s| s == "generateContent" || s == "streamGenerateContent")
                })
            {
                continue;
            }
            let raw_id = obj
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| obj.get("name").and_then(Value::as_str))
                .unwrap_or("")
                .trim();
            let clean_id = raw_id.strip_prefix("models/").unwrap_or(raw_id).trim();
            if clean_id.is_empty() || !seen.insert(clean_id.to_owned()) {
                continue;
            }
            let display_name = extract_upstream_display_name(obj, clean_id);
            let efforts = extract_upstream_reasoning_efforts(kind, clean_id, obj);
            entries.push(ProviderModelEntry {
                id: clean_id.to_owned(),
                display_name,
                source: ModelSource::AutoFetched,
                supported_reasoning_efforts: efforts,
                enabled: true,
            });
        }
    }

    Ok(entries)
}

fn extract_upstream_display_name(
    obj: &serde_json::Map<String, Value>,
    model_id: &str,
) -> Option<String> {
    let raw = obj
        .get("display_name")
        .or_else(|| obj.get("displayName"))
        .and_then(Value::as_str)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == model_id {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn extract_upstream_reasoning_efforts(
    kind: ProviderKind,
    model_id: &str,
    obj: &serde_json::Map<String, Value>,
) -> Vec<ReasoningEffort> {
    // 1. Check explicit upstream effort array if provided by the gateway/provider.
    for ptr in [
        "/supported_reasoning_efforts",
        "/supportedReasoningEfforts",
        "/reasoning_efforts",
        "/reasoningEfforts",
        "/capabilities/reasoning_efforts",
        "/capabilities/supported_reasoning_efforts",
    ] {
        if let Some(arr) = obj_pointer(obj, ptr).and_then(Value::as_array) {
            let parsed: Vec<ReasoningEffort> = arr
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|s| serde_json::from_value(Value::String(s.to_ascii_lowercase())).ok())
                .collect();
            let canonical = canonicalize_reasoning_efforts(&parsed);
            if !canonical.is_empty() {
                return canonical;
            }
        }
    }

    // 2. Consult `rv_core::model_reasoning` catalog & regex heuristics.
    let catalog = resolve_supported_reasoning_efforts(kind, model_id);
    if !catalog.is_empty() {
        return catalog.to_vec();
    }

    // 3. Check upstream boolean thinking/reasoning capability flags (e.g. Gemini `thinking: true`).
    let upstream_thinking = obj.get("thinking").and_then(Value::as_bool) == Some(true)
        || obj.get("reasoning").and_then(Value::as_bool) == Some(true)
        || obj_pointer(obj, "/capabilities/thinking").and_then(Value::as_bool) == Some(true)
        || obj_pointer(obj, "/capabilities/reasoning").and_then(Value::as_bool) == Some(true);
    if upstream_thinking {
        return match kind {
            ProviderKind::Anthropic => {
                vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                ]
            }
            ProviderKind::Openai => vec![
                ReasoningEffort::Off,
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
            ProviderKind::Google => vec![
                ReasoningEffort::Minimal,
                ReasoningEffort::Low,
                ReasoningEffort::Medium,
                ReasoningEffort::High,
            ],
        };
    }

    Vec::new()
}

fn obj_pointer<'a>(obj: &'a serde_json::Map<String, Value>, pointer: &str) -> Option<&'a Value> {
    let mut parts = pointer.trim_start_matches('/').split('/');
    let first = parts.next()?;
    let mut cur = obj.get(first)?;
    for part in parts {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn classify_http_status(status: u16, body: &str, provider_name: &str) -> ServiceError {
    let snippet = rv_secrets::redact_sensitive_text(&body.chars().take(240).collect::<String>());
    match status {
        401 | 403 => ServiceError::auth_failed(format!(
            "Authentication failed for \"{provider_name}\" ({status}): {snippet}"
        )),
        429 => ServiceError::rate_limited(format!(
            "Rate limited by \"{provider_name}\" (429): {snippet}"
        )),
        500.. => ServiceError::provider_error(format!(
            "Provider \"{provider_name}\" returned {status}: {snippet}"
        )),
        _ => ServiceError::provider_error(format!(
            "Provider \"{provider_name}\" failed with status {status}: {snippet}"
        )),
    }
}

fn classify_transport_error(error: &reqwest::Error, provider_name: &str) -> ServiceError {
    if error.is_timeout() {
        ServiceError::timeout(format!("Timed out connecting to \"{provider_name}\""))
    } else {
        ServiceError::network_error(format!(
            "Network error connecting to \"{provider_name}\": {}",
            rv_secrets::redact_sensitive_text(&error.to_string())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::RpcErrorCode;
    use rv_secrets::AesGcmCipher;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_repo() -> ProvidersRepository {
        let db = LibraryDatabase::open_in_memory().unwrap();
        let secrets = SecretStore::new(db.connection().clone(), Arc::new(AesGcmCipher::generate()));
        ProvidersRepository::new(db, secrets)
    }

    #[test]
    fn official_fallback_urls_and_manual_model_uniqueness_hold() {
        let repo = test_repo();
        assert_eq!(
            repo.create_provider(CreateProviderInput {
                kind: ProviderKind::Openai,
                name: "   ".to_owned(),
                api_url: None,
                models_url: None,
                openai_api_mode: None,
                models: None,
                options: None,
                enabled: None,
                api_key: None,
            })
            .unwrap_err()
            .code,
            RpcErrorCode::InvalidArgument
        );

        for (kind, expected_models_url) in [
            (
                ProviderKind::Anthropic,
                "https://api.anthropic.com/v1/models",
            ),
            (ProviderKind::Openai, "https://api.openai.com/v1/models"),
            (
                ProviderKind::Google,
                "https://generativelanguage.googleapis.com/v1beta/models",
            ),
        ] {
            let p = repo
                .create_provider(CreateProviderInput {
                    kind,
                    name: format!("Official-{kind}"),
                    api_url: None,
                    models_url: None,
                    openai_api_mode: None,
                    models: None,
                    options: None,
                    enabled: None,
                    api_key: Some("sk-test-key".to_owned()),
                })
                .unwrap();
            assert_eq!(p.api_url, None);
            assert_eq!(p.models_url, None);
            assert_eq!(build_models_probe_request(&p, "k").url, expected_models_url);
        }

        let providers = repo.list_providers().unwrap();
        let p_id = providers[0].id;
        let added = repo
            .add_manual_model(
                p_id,
                "claude-custom-1",
                Some("Claude Custom 1"),
                vec![ReasoningEffort::High, ReasoningEffort::Low],
                true,
            )
            .unwrap();
        assert_eq!(added.source, ModelSource::Manual);
        assert_eq!(added.display_name.as_deref(), Some("Claude Custom 1"));
        assert_eq!(
            added.supported_reasoning_efforts,
            vec![ReasoningEffort::Low, ReasoningEffort::High]
        );

        // Duplicate model_id within the same provider must fail with Conflict.
        let dup_err = repo
            .add_manual_model(p_id, "claude-custom-1", None, vec![], true)
            .unwrap_err();
        assert_eq!(dup_err.code, RpcErrorCode::Conflict);

        // Same model_id on a DIFFERENT provider is allowed.
        let other_id = providers[1].id;
        repo.add_manual_model(other_id, "claude-custom-1", None, vec![], true)
            .unwrap();
    }

    #[tokio::test]
    async fn fetch_provider_models_merges_auto_fetched_preserving_toggles_and_manual_models() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    let body = serde_json::json!({
                        "models": [
                            {
                                "name": "models/gemini-2.5-pro",
                                "displayName": "Gemini 2.5 Pro",
                                "thinking": true,
                                "supportedGenerationMethods": ["generateContent"]
                            },
                            {
                                "name": "models/gemini-2.5-flash",
                                "displayName": "Gemini 2.5 Flash",
                                "supportedGenerationMethods": ["generateContent"]
                            },
                            {
                                "name": "models/text-embedding-004",
                                "supportedGenerationMethods": ["embedContent"]
                            }
                        ]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let repo = test_repo();
        let gem = repo
            .create_provider(CreateProviderInput {
                kind: ProviderKind::Google,
                name: "My Gemini".to_owned(),
                api_url: Some(format!("http://127.0.0.1:{port}")),
                models_url: None,
                openai_api_mode: None,
                models: None,
                options: None,
                enabled: Some(true),
                api_key: Some("AIzaSyTestKey1234567890".to_owned()),
            })
            .unwrap();

        // Add a manual model before auto-fetching.
        repo.add_manual_model(
            gem.id,
            "gemini-exp-manual",
            Some("My Experimental Gemini"),
            vec![ReasoningEffort::Medium],
            true,
        )
        .unwrap();

        let first = repo.fetch_provider_models(gem.id).await.unwrap();
        // Embedding-only model skipped; 2 auto-fetched + 1 manual = 3 models.
        assert_eq!(first.len(), 3);
        assert!(first.iter().any(|m| m.id == "gemini-2.5-pro"
            && m.enabled
            && !m.supported_reasoning_efforts.is_empty()));
        assert!(
            first
                .iter()
                .any(|m| m.id == "gemini-2.5-flash" && m.enabled)
        );
        assert!(
            first
                .iter()
                .any(|m| m.id == "gemini-exp-manual" && m.source == ModelSource::Manual)
        );

        // User disables gemini-2.5-flash; re-fetching must preserve enabled = false AND keep manual entry.
        repo.update_provider_model(UpsertProviderModelInput {
            provider_id: gem.id,
            original_model_id: Some("gemini-2.5-flash".to_owned()),
            id: "gemini-2.5-flash".to_owned(),
            display_name: Some("Flash Custom Label".to_owned()),
            supported_reasoning_efforts: vec![ReasoningEffort::Off, ReasoningEffort::High],
            enabled: false,
        })
        .unwrap();

        let second = repo.fetch_provider_models(gem.id).await.unwrap();
        let flash = second.iter().find(|m| m.id == "gemini-2.5-flash").unwrap();
        assert!(!flash.enabled);
        assert_eq!(flash.display_name.as_deref(), Some("Flash Custom Label"));
        assert!(
            second
                .iter()
                .any(|m| m.id == "gemini-exp-manual" && m.source == ModelSource::Manual)
        );
    }
}
