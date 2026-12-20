//! Narrow reads and writes for UI & plugin crates beyond the core library table:
//! conversation transcripts/checkpoints, 3-protocol AI providers & model catalogs,
//! 100% SQLite skills (built-in/user/remote), visual MCP policies & 24px bottom-bar health,
//! global network proxy secret & connectivity test, unified metadata editing, and cover cache.
//!
//! Engine handles stay gated behind `#[cfg(any(test, feature = "test-support"))]` (Decision #30).

use std::time::Duration;

use rv_ai::{PortableCheckpoint, StaleCompactionCheckpoint, StoredMessage};
use rv_audio::CoverCacheStatus;
use rv_core::{
    ApplyEditsResult, DeleteProviderModelParams, FetchRemoteSkillInput, LibraryChangeReason,
    McpAggregateHealth, McpServerSummary, McpToolPolicy, NetworkProxySettings, OkResult,
    ProviderModelEntry, ProviderSummary, ProxyTestResult, ResolveToolApprovalParams,
    RpcErrorPayload, SaveUserSkillInput, SkillDetail, SkillSummary, UpdateRemoteSkillSyncInput,
    UpsertProviderModelInput,
};
use rv_media::{
    PartialEditCommit, TrackEditCapabilities, UnifiedMetadataEditRequest,
    apply_unified_metadata_edits_with_progress, inspect_track_edit_capabilities,
};

use crate::error::{map_domain_error_to_rpc, rpc};
use crate::media_ops::{MediaOperation, edit_outcomes};
use crate::service::AppService;

const PROXY_TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Parameters for `proxy.testConnection` and [`AppService::test_proxy_connectivity`].
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyTestInput {
    #[serde(default)]
    pub proxy: Option<NetworkProxySettings>,
    #[serde(default)]
    pub target_url: Option<String>,
    #[serde(default)]
    pub password_override: Option<String>,
}

impl AppService {
    /// Every stored message of `conversation_id`, oldest first, as the agent replays them.
    pub async fn agent_stored_messages(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<StoredMessage>, RpcErrorPayload> {
        self.run_blocking(move |app| app.agent_stored_messages_blocking(conversation_id))
            .await
    }

    /// Blocking form of [`Self::agent_stored_messages`].
    pub fn agent_stored_messages_blocking(
        &self,
        conversation_id: i64,
    ) -> Result<Vec<StoredMessage>, RpcErrorPayload> {
        rpc(self.persistence().load_stored_messages(conversation_id))
    }

    /// The portable checkpoint stored for `conversation_id` when it still describes
    /// `messages` under `strategy_key`; `Ok(None)` when none is stored, `Err` when the stored
    /// one is stale or cannot be read.
    pub async fn agent_portable_checkpoint(
        &self,
        conversation_id: i64,
        strategy_key: String,
        messages: Vec<StoredMessage>,
    ) -> Result<Option<PortableCheckpoint>, StaleCompactionCheckpoint> {
        self.run_blocking(move |app| {
            Ok(app.agent_portable_checkpoint_blocking(conversation_id, &strategy_key, &messages))
        })
        .await
        .unwrap_or(Err(StaleCompactionCheckpoint))
    }

    /// Blocking form of [`Self::agent_portable_checkpoint`].
    pub fn agent_portable_checkpoint_blocking(
        &self,
        conversation_id: i64,
        strategy_key: &str,
        messages: &[StoredMessage],
    ) -> Result<Option<PortableCheckpoint>, StaleCompactionCheckpoint> {
        rv_ai::load_portable_checkpoint(self.persistence(), conversation_id, strategy_key, messages)
    }

    /// Provider `provider_id`. `NotFound` when it does not exist.
    pub async fn providers_get(
        &self,
        provider_id: i64,
    ) -> Result<ProviderSummary, RpcErrorPayload> {
        self.run_blocking(move |app| app.providers_get_blocking(provider_id))
            .await
    }

    /// Blocking form of [`Self::providers_get`].
    pub fn providers_get_blocking(
        &self,
        provider_id: i64,
    ) -> Result<ProviderSummary, RpcErrorPayload> {
        rpc(self.providers().get_provider(provider_id))
    }

    // -------------------------------------------------------------------------
    // Global Network Proxy Secrets & Connectivity
    // -------------------------------------------------------------------------

    /// Stores the encrypted password for the global `Custom` network proxy in `SecretStore`.
    pub fn set_global_proxy_password(&self, password: &str) -> Result<OkResult, RpcErrorPayload> {
        rpc(rv_ai::set_global_proxy_password(self.secrets(), password))?;
        self.invalidate_settings_cache();
        Ok(OkResult::OK)
    }

    /// Clears the global `Custom` network proxy password from `SecretStore`.
    pub fn clear_global_proxy_password(&self) -> Result<OkResult, RpcErrorPayload> {
        rpc(rv_ai::clear_global_proxy_password(self.secrets()))?;
        self.invalidate_settings_cache();
        Ok(OkResult::OK)
    }

    /// Returns `true` when an encrypted global proxy password is stored in `SecretStore`.
    pub fn has_global_proxy_password(&self) -> Result<bool, RpcErrorPayload> {
        rpc(rv_ai::has_global_proxy_password(self.secrets()))
    }

    /// Probes network connectivity through `params.proxy` (or the persisted global `NetworkProxySettings`
    /// when `params.proxy` is `None`).
    pub async fn test_proxy_connectivity(
        &self,
        params: &ProxyTestInput,
    ) -> Result<ProxyTestResult, RpcErrorPayload> {
        let effective_proxy: NetworkProxySettings = match &params.proxy {
            Some(proxy) => proxy.clone(),
            None => self.get_settings()?.proxy,
        };
        rv_ai::test_proxy_connectivity(
            &effective_proxy,
            Some(self.secrets()),
            params.target_url.as_deref(),
            params.password_override.as_deref(),
            PROXY_TEST_TIMEOUT,
        )
        .await
        .map_err(map_domain_error_to_rpc)
    }

    // -------------------------------------------------------------------------
    // 3-Protocol AI Providers Model Catalog
    // -------------------------------------------------------------------------

    /// Fetches models from remote `/v1/models`, merges into SQLite preserving user toggles and
    /// manual models, and returns the updated model catalog for `provider_id`.
    pub async fn fetch_provider_models(
        &self,
        provider_id: i64,
    ) -> Result<Vec<ProviderModelEntry>, RpcErrorPayload> {
        self.providers()
            .fetch_provider_models(provider_id)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    /// Lists cached & manually added [`ProviderModelEntry`] rows for `provider_id`.
    pub async fn list_provider_models(
        &self,
        provider_id: i64,
    ) -> Result<Vec<ProviderModelEntry>, RpcErrorPayload> {
        self.run_blocking(move |app| app.list_provider_models_blocking(provider_id))
            .await
    }

    /// Blocking form of [`Self::list_provider_models`].
    pub fn list_provider_models_blocking(
        &self,
        provider_id: i64,
    ) -> Result<Vec<ProviderModelEntry>, RpcErrorPayload> {
        rpc(self.providers().list_provider_models(provider_id))
    }

    /// Adds a manual model entry to `provider_id`.
    pub async fn add_manual_model(
        &self,
        provider_id: i64,
        model_id: impl Into<String>,
        display_name: Option<String>,
    ) -> Result<ProviderModelEntry, RpcErrorPayload> {
        self.upsert_provider_model(UpsertProviderModelInput {
            provider_id,
            original_model_id: None,
            id: model_id.into(),
            display_name,
            supported_reasoning_efforts: Vec::new(),
            enabled: true,
        })
        .await
    }

    /// Creates or updates a [`ProviderModelEntry`] on `input.provider_id`.
    pub async fn upsert_provider_model(
        &self,
        input: UpsertProviderModelInput,
    ) -> Result<ProviderModelEntry, RpcErrorPayload> {
        self.run_blocking(move |app| app.upsert_provider_model_blocking(input))
            .await
    }

    /// Blocking form of [`Self::upsert_provider_model`].
    pub fn upsert_provider_model_blocking(
        &self,
        input: UpsertProviderModelInput,
    ) -> Result<ProviderModelEntry, RpcErrorPayload> {
        rpc(self.providers().upsert_provider_model(input))
    }

    /// Alias for [`Self::upsert_provider_model`] used by settings forms updating model capabilities/visibility.
    pub async fn update_provider_model(
        &self,
        input: UpsertProviderModelInput,
    ) -> Result<ProviderModelEntry, RpcErrorPayload> {
        self.upsert_provider_model(input).await
    }

    /// Deletes a manually added model from `provider_id` (fetched models can be hidden via `enabled: false`).
    pub async fn delete_manual_model(
        &self,
        provider_id: i64,
        model_id: impl Into<String>,
    ) -> Result<OkResult, RpcErrorPayload> {
        let model_id = model_id.into();
        self.run_blocking(move |app| {
            app.delete_provider_model_blocking(&DeleteProviderModelParams {
                provider_id,
                model_id,
            })
        })
        .await
    }

    /// Blocking form of `providers.deleteModel`.
    pub fn delete_provider_model_blocking(
        &self,
        params: &DeleteProviderModelParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self
            .providers()
            .delete_manual_model(params.provider_id, &params.model_id))?;
        Ok(OkResult::OK)
    }

    // -------------------------------------------------------------------------
    // 100% SQLite Skills (Builtin / User / Remote + Slash Commands)
    // -------------------------------------------------------------------------

    /// Creates or updates a `User`-origin skill directly in SQLite (`Builtin` skills are rejected).
    pub async fn save_user_skill(
        &self,
        input: SaveUserSkillInput,
    ) -> Result<SkillDetail, RpcErrorPayload> {
        self.run_blocking(move |app| app.save_user_skill_blocking(input))
            .await
    }

    /// Blocking form of [`Self::save_user_skill`].
    pub fn save_user_skill_blocking(
        &self,
        input: SaveUserSkillInput,
    ) -> Result<SkillDetail, RpcErrorPayload> {
        rpc(self.skills().save_user_skill(input))
    }

    /// Downloads, validates (`<= 256 KiB` UTF-8 Markdown), and stores a `Remote` skill in SQLite.
    pub async fn add_remote_skill(
        &self,
        input: FetchRemoteSkillInput,
    ) -> Result<SkillDetail, RpcErrorPayload> {
        self.skills()
            .fetch_remote_skill(input)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    /// Re-fetches an existing `Remote` skill from its stored `source_url`.
    pub async fn sync_remote_skill(&self, name: &str) -> Result<SkillDetail, RpcErrorPayload> {
        self.skills()
            .sync_remote_skill(name)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    /// Updates a `Remote` skill's automatic refresh schedule (`Manual`, `OnStartup`, `Daily`, `Weekly`).
    pub async fn update_remote_skill_schedule(
        &self,
        input: UpdateRemoteSkillSyncInput,
    ) -> Result<SkillSummary, RpcErrorPayload> {
        self.run_blocking(move |app| app.update_remote_skill_schedule_blocking(input))
            .await
    }

    /// Blocking form of [`Self::update_remote_skill_schedule`].
    pub fn update_remote_skill_schedule_blocking(
        &self,
        input: UpdateRemoteSkillSyncInput,
    ) -> Result<SkillSummary, RpcErrorPayload> {
        rpc(self.skills().update_remote_sync(input))
    }

    /// Synchronizes all enabled `Remote` skills whose `refresh_schedule` is due.
    pub async fn sync_due_remote_skills(
        &self,
        is_startup: bool,
    ) -> Result<Vec<SkillSummary>, RpcErrorPayload> {
        self.skills()
            .sync_due_remote_skills(is_startup)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    /// Enabled skills eligible for `/skill-name` slash-command autocomplete in AI Chat.
    pub fn list_slash_commands(&self) -> Result<Vec<SkillSummary>, RpcErrorPayload> {
        Ok(self
            .skills_list()?
            .into_iter()
            .filter(|skill| skill.enabled)
            .collect())
    }

    // -------------------------------------------------------------------------
    // Visual MCP Tool Policies, Inline Approvals & 24px Status Bar Health
    // -------------------------------------------------------------------------

    /// Sets a per-tool execution policy override (`Auto`, `Ask`, `Deny`) on MCP server `server_id`.
    pub async fn set_mcp_tool_policy(
        &self,
        server_id: i64,
        tool_name: impl Into<String>,
        policy: McpToolPolicy,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        let tool_name = tool_name.into();
        self.run_blocking(move |app| {
            app.set_mcp_tool_policy_blocking(server_id, &tool_name, policy)
        })
        .await
    }

    /// Blocking form of [`Self::set_mcp_tool_policy`].
    pub fn set_mcp_tool_policy_blocking(
        &self,
        server_id: i64,
        tool_name: &str,
        policy: McpToolPolicy,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        rpc(self.mcp().set_mcp_tool_policy(server_id, tool_name, policy))
    }

    /// Sets a group-level execution policy (`Auto`, `Ask`, `Deny`) across read-only (`read_only: true`)
    /// or mutating (`read_only: false`) tools on MCP server `server_id`.
    pub async fn set_mcp_group_policy(
        &self,
        server_id: i64,
        read_only: bool,
        policy: McpToolPolicy,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        self.run_blocking(move |app| {
            app.set_mcp_group_policy_blocking(server_id, read_only, policy)
        })
        .await
    }

    /// Blocking form of [`Self::set_mcp_group_policy`].
    pub fn set_mcp_group_policy_blocking(
        &self,
        server_id: i64,
        read_only: bool,
        policy: McpToolPolicy,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        rpc(self
            .mcp()
            .set_mcp_group_policy(server_id, read_only, policy))
    }

    /// Resolves an inline chat tool-approval request (`Allow once`, `Always allow`, or `Deny`).
    pub fn resolve_tool_approval(
        &self,
        params: &ResolveToolApprovalParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self
            .agent()
            .resolve_tool_approval(&params.call_id, params.decision))?;
        Ok(OkResult::OK)
    }

    /// Computes the 4-state [`McpAggregateHealth`] (`Hidden`, `Healthy`, `Degraded`, `AllFailed`)
    /// rendered by the 24px bottom status bar.
    pub fn mcp_aggregate_health(&self) -> Result<McpAggregateHealth, RpcErrorPayload> {
        rpc(self.mcp().mcp_aggregate_health())
    }

    // -------------------------------------------------------------------------
    // Unified Single / Multi-Track Metadata Editing
    // -------------------------------------------------------------------------

    /// Inspects format-aware tag, cover-art, and virtual subtrack edit capabilities for `track_ids`.
    pub async fn inspect_track_edit_capabilities(
        &self,
        track_ids: Vec<i64>,
    ) -> Result<Vec<TrackEditCapabilities>, RpcErrorPayload> {
        self.run_blocking(move |app| app.inspect_track_edit_capabilities_blocking(&track_ids))
            .await
    }

    /// Blocking form of [`Self::inspect_track_edit_capabilities`].
    pub fn inspect_track_edit_capabilities_blocking(
        &self,
        track_ids: &[i64],
    ) -> Result<Vec<TrackEditCapabilities>, RpcErrorPayload> {
        let mut out = Vec::with_capacity(track_ids.len());
        for &track_id in track_ids {
            let detail = self.track_detail(track_id)?;
            out.push(inspect_track_edit_capabilities(&detail));
        }
        Ok(out)
    }

    /// Applies unified single/multi-track tag and cover edits, preserving `<Mixed>` untouched fields,
    /// invalidating caches, and emitting `LibraryChanged(Edit)`.
    pub async fn apply_unified_metadata_edits(
        &self,
        mut request: UnifiedMetadataEditRequest,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        if request.taglib.is_none() {
            request.taglib = self.taglib_executor();
        }
        if request.data_dir.as_os_str().is_empty() {
            request.data_dir = self.data_dir().to_path_buf();
        }
        let total = i64::try_from(request.track_ids.len()).unwrap_or(i64::MAX);
        let operation = if request.shared_fields.is_empty()
            && request.per_track_fields.is_empty()
            && request.cover.is_some()
        {
            MediaOperation::Cover
        } else {
            MediaOperation::Edit
        };
        let db = self.db().clone();
        let result = match self
            .media_operations()
            .observe_mutation(
                operation,
                total,
                |progress| async move {
                    apply_unified_metadata_edits_with_progress(&db, &request, Some(progress)).await
                },
                |res| edit_outcomes(total, res),
            )
            .await
        {
            Ok(res) => res,
            Err(error) => {
                if let Some(PartialEditCommit::Apply {
                    updated_track_ids, ..
                }) = &error.partial
                {
                    self.library_changed(LibraryChangeReason::Edit, updated_track_ids.clone());
                }
                return Err(map_domain_error_to_rpc(error));
            }
        };
        self.library_changed(LibraryChangeReason::Edit, result.updated_track_ids.clone());
        Ok(result)
    }

    // -------------------------------------------------------------------------
    // Extracted Cover-Art Cache Narrow Helpers
    // -------------------------------------------------------------------------

    /// Size and file count of the extracted-cover cache (walks the cache directory).
    pub async fn cover_cache_status(&self) -> Result<CoverCacheStatus, RpcErrorPayload> {
        self.run_blocking(|app| app.cover_cache_status_blocking())
            .await
    }

    /// Blocking form of [`Self::cover_cache_status`].
    pub fn cover_cache_status_blocking(&self) -> Result<CoverCacheStatus, RpcErrorPayload> {
        rpc(self.cover_cache().status())
    }

    /// Deletes every extracted cover; they are extracted again when next shown.
    pub async fn cover_cache_clear(&self) -> Result<(), RpcErrorPayload> {
        self.run_blocking(|app| app.cover_cache_clear_blocking())
            .await
    }

    /// Blocking form of [`Self::cover_cache_clear`].
    pub fn cover_cache_clear_blocking(&self) -> Result<(), RpcErrorPayload> {
        rpc(self.cover_cache().clear())
    }
}
