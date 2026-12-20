//! Typed RPC methods and the string dispatcher for [`crate::AppService`].

use std::path::{Path, PathBuf};

use rv_core::{
    AddPathsParams, AppSettings, ApplyEditsResult, BatchEditPreview, BatchEditRequest,
    ConversationIdParams, ConversationSummary, ConversationsListParams, CountResult,
    CreateConversationInput, CreateMcpServerInput, CreateProviderInput, CreateWorklistParams,
    DuplicateWorklistParams, EditBatchDiff, EditSource, FrontendLogEntry, IdParams, LibraryPage,
    LibraryQuery, ListValuesParams, LocateTrackParams, McpServerStatus, McpServerSummary,
    McpToolInfo, McpToolsParams, MessagesListParams, MoveTracksParams, NameParams, OkResult,
    OpenImageViewerInput, OpenToolWindowInput, OpenedResult, Overview, PathParams, ProviderSummary,
    ProviderTestResult, RemovedCount, RenameConversationParams, RenameWorklistParams,
    ReorderTracksParams, ReorderWorklistsParams, RpcErrorPayload, ScanReport, SetApiKeyParams,
    SetCoverInput, SetMcpSecretParams, SetSkillEnabledParams, SetWorklistColumnsParams,
    SettingsPatch, SettingsResetParams, SettingsSnapshot, SkillDetail, SkillSummary,
    SyncWorkspaceParams, TrackDetail, TrackEditPlan, TrackIdParams, TrackIdsParams,
    TrackWorklistsParams, TrackWorklistsResult, TranscodePreset, TranscodeStartParams,
    TranscodeTracksResult, UndoBatchParams, UndoBatchResult, UpdateMcpServerInput,
    UpdateProviderInput, UpdateTagsInput, ValueCount, ViewCounts, WindowIdParams,
    WorklistIdOnlyParams, WorklistIdParams, WorklistSummary, WorklistTracksParams, WorkspaceState,
};
use rv_db::TrackQueryOptions;
use rv_media::{
    ApplyEditsRequest, PartialEditCommit, apply_batch_edit_with_progress,
    apply_track_edits_with_progress, get_edit_batch_diff, list_transcode_presets,
    preview_batch_edit, undo_edit_batch_with_progress,
};
use rv_secrets::{DiagnosticsExportOptions, export_diagnostics_zip};
use serde::Serialize;
use serde_json::Value;

use crate::error::{internal_error, invalid_argument, map_domain_error_to_rpc, not_found, rpc};
use crate::media_ops::{MediaOperation, edit_outcomes, undo_outcomes};
use crate::service::AppService;
use crate::validate;

fn json_of<T: Serialize>(value: &T) -> Result<Value, RpcErrorPayload> {
    serde_json::to_value(value)
        .map_err(|error| internal_error(format!("Failed to encode RPC result: {error}")))
}

fn as_count(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

macro_rules! forward_rpc {
    // No-arg sync: `pub fn foo(&self) -> Result<Ret, RpcErrorPayload>`
    ($($(#[$meta:meta])* fn $name:ident() -> $ret:ty => $svc:ident.$call:ident();)*) => {$(
        $(#[$meta])*
        pub fn $name(&self) -> Result<$ret, RpcErrorPayload> {
            rpc(self.$svc().$call())
        }
    )*};
}

macro_rules! forward_rpc_ok {
    ($($(#[$meta:meta])* fn $name:ident($param:ident: $pty:ty) => |$self_:ident| $body:expr;)*) => {$(
        $(#[$meta])*
        pub fn $name(&self, $param: $pty) -> Result<OkResult, RpcErrorPayload> {
            let $self_ = self;
            $body?;
            Ok(OkResult::OK)
        }
    )*};
}

macro_rules! forward_rpc_mapped {
    ($($(#[$meta:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty => |$self_:ident| $body:expr;)*) => {$(
        $(#[$meta])*
        pub fn $name(&self $(, $arg: $ty)*) -> Result<$ret, RpcErrorPayload> {
            let $self_ = self;
            rpc($body)
        }
    )*};
    (async $($(#[$meta:meta])* fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty => |$self_:ident| $body:expr;)*) => {$(
        $(#[$meta])*
        pub async fn $name(&self $(, $arg: $ty)*) -> Result<$ret, RpcErrorPayload> {
            let $self_ = self;
            $body.await.map_err(map_domain_error_to_rpc)
        }
    )*};
}

impl AppService {
    pub fn query_tracks(&self, query: &LibraryQuery) -> Result<LibraryPage, RpcErrorPayload> {
        validate::validate_library_query_values(query)?;
        rpc(self.repo().query_tracks(query))
    }

    /// Single-pass lightweight table query supporting up to `MAX_TABLE_QUERY_LIMIT` rows
    /// without `tags` JSON decoding or full `comment` / `scan_error` text allocations.
    pub fn query_tracks_table(&self, query: &LibraryQuery) -> Result<LibraryPage, RpcErrorPayload> {
        validate::validate_library_query_values(query)?;
        rpc(self.repo().query_tracks_table(query))
    }

    pub fn view_counts(&self, params: &WorklistIdParams) -> Result<ViewCounts, RpcErrorPayload> {
        rpc(self.repo().view_counts(params.worklist_id))
    }
    pub fn overview(&self, params: &WorklistIdParams) -> Result<Overview, RpcErrorPayload> {
        rpc(self.repo().overview(params.worklist_id))
    }
    pub fn list_field_values(
        &self,
        params: &ListValuesParams,
    ) -> Result<Vec<ValueCount>, RpcErrorPayload> {
        rpc(self
            .repo()
            .list_field_values(params.field, params.worklist_id))
    }
    pub fn list_albums(
        &self,
        params: &WorklistIdParams,
    ) -> Result<Vec<rv_core::AlbumGroup>, RpcErrorPayload> {
        rpc(self.repo().list_albums(params.worklist_id))
    }
    pub fn list_artists(
        &self,
        params: &WorklistIdParams,
    ) -> Result<Vec<rv_core::ArtistGroup>, RpcErrorPayload> {
        rpc(self.repo().list_artists(params.worklist_id))
    }
    pub fn get_tracks(&self, params: &TrackIdsParams) -> Result<Vec<TrackDetail>, RpcErrorPayload> {
        rpc(self.repo().get_tracks(&params.ids))
    }

    /// Fetches `TrackDetail` records with explicit [`TrackQueryOptions`], allowing callers that
    /// only need `TrackRow` fields to skip `tags` JSON parsing.
    pub fn get_tracks_with_options(
        &self,
        params: &TrackIdsParams,
        options: TrackQueryOptions,
    ) -> Result<Vec<TrackDetail>, RpcErrorPayload> {
        rpc(self.repo().get_tracks_with_options(&params.ids, options))
    }

    pub fn reveal_track(&self, params: &TrackIdParams) -> Result<OkResult, RpcErrorPayload> {
        let tracks = rpc(self
            .repo()
            .get_tracks_with_options(&[params.id], TrackQueryOptions::table()))?;
        let track = tracks.first();
        let path = track.map(|item| item.row.path.clone());
        let missing = track.is_none_or(|item| item.row.missing)
            || path
                .as_ref()
                .is_none_or(|value| !Path::new(value).is_file());
        if missing {
            return Err(not_found(
                format!("Track file for {} is missing", params.id),
                path,
            ));
        }
        self.shell_hooks()
            .reveal_in_file_manager(Path::new(path.as_deref().unwrap_or_default()))?;
        Ok(OkResult::OK)
    }

    pub fn track_worklists(
        &self,
        params: &TrackWorklistsParams,
    ) -> Result<TrackWorklistsResult, RpcErrorPayload> {
        Ok(TrackWorklistsResult {
            worklist_ids: rpc(self.repo().list_track_worklist_ids(params.track_id))?,
        })
    }

    forward_rpc! {
        fn list_roots() -> Vec<rv_core::LibraryRootRow> => repo.list_library_roots();
        fn list_worklists() -> Vec<WorklistSummary> => repo.list_worklists();
        fn providers_list() -> Vec<ProviderSummary> => providers.list_providers();
        fn skills_list() -> Vec<SkillSummary> => skills.list();
        fn mcp_list() -> Vec<McpServerSummary> => mcp.list_servers();
        fn mcp_statuses() -> Vec<McpServerStatus> => mcp.statuses();
    }

    pub fn remove_root(&self, params: &PathParams) -> Result<RemovedCount, RpcErrorPayload> {
        let removed = rpc(self.repo().remove_library_root(&params.path))?;
        self.library_changed(rv_core::LibraryChangeReason::Roots, Vec::new());
        Ok(RemovedCount {
            removed_count: as_count(removed),
        })
    }

    fn worklist_op<T>(
        &self,
        res: rv_db::DbResult<T>,
        reason: rv_core::LibraryChangeReason,
        ids: Vec<i64>,
    ) -> Result<T, RpcErrorPayload> {
        let out = rpc(res)?;
        self.library_changed(reason, ids);
        Ok(out)
    }

    pub fn create_worklist(
        &self,
        params: &CreateWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        if let Some(watched_root) = params.watched_root_path.as_deref() {
            return self.create_watched_worklist_blocking(
                &params.name,
                Path::new(watched_root),
                params.column_preset_id,
                params.insert_at,
            );
        }
        let preset_override = if let Some(preset_id) = params.column_preset_id {
            let presets = rpc(self.column_presets().list_presets())?;
            let Some(found) = presets.into_iter().find(|p| p.id == preset_id) else {
                return Err(not_found(
                    format!("Column preset {preset_id} not found"),
                    None,
                ));
            };
            Some(found)
        } else {
            None
        };
        let created = rpc(self.repo().create_worklist(&params.name, params.insert_at))?;
        if let Some(preset) = preset_override {
            rpc(self
                .column_presets()
                .set_worklist_override(&SetWorklistColumnsParams {
                    worklist_id: created.id,
                    preset_id: Some(preset.id),
                    columns: preset.columns,
                    width_mode: preset.width_mode,
                }))?;
        }
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(created)
    }

    pub fn rename_worklist(
        &self,
        params: &RenameWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.worklist_op(
            self.repo()
                .rename_worklist(params.worklist_id, &params.name),
            rv_core::LibraryChangeReason::Worklists,
            Vec::new(),
        )
    }

    pub fn reorder_worklists(
        &self,
        params: &ReorderWorklistsParams,
    ) -> Result<Vec<WorklistSummary>, RpcErrorPayload> {
        self.worklist_op(
            self.repo().reorder_worklists(&params.ordered_ids),
            rv_core::LibraryChangeReason::Worklists,
            Vec::new(),
        )?;
        self.list_worklists()
    }

    pub fn duplicate_worklist(
        &self,
        params: &DuplicateWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.worklist_op(
            self.repo()
                .duplicate_worklist(params.worklist_id, &params.name),
            rv_core::LibraryChangeReason::Worklists,
            Vec::new(),
        )
    }

    pub fn clear_worklist(
        &self,
        params: &WorklistIdOnlyParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.worklist_op(
            self.repo().clear_worklist(params.worklist_id),
            rv_core::LibraryChangeReason::Worklists,
            Vec::new(),
        )?;
        Ok(OkResult::OK)
    }

    pub fn delete_worklist(
        &self,
        params: &WorklistIdOnlyParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.repo().delete_worklist(params.worklist_id))?;
        self.sync_watched_folder_watcher();
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(OkResult::OK)
    }

    pub async fn add_paths(&self, params: &AddPathsParams) -> Result<ScanReport, RpcErrorPayload> {
        let worklist_id = params.worklist_id;
        self.run_blocking(move |app| {
            crate::worklist_ops::ensure_mutable_custom_worklist(app.repo(), worklist_id)
        })
        .await?;

        let paths = params.paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        let sacd_area_preference = self
            .get_settings()
            .map(|settings| settings.library.sacd_area_preference)
            .unwrap_or_default();
        let report = self
            .media_operations()
            .scan(
                self.db(),
                None,
                &paths,
                Some(params.worklist_id),
                params.full.unwrap_or(false),
                sacd_area_preference,
            )
            .await
            .map_err(map_domain_error_to_rpc)?;
        self.library_changed(rv_core::LibraryChangeReason::Import, Vec::new());
        Ok(report)
    }

    pub fn add_tracks(
        &self,
        params: &WorklistTracksParams,
    ) -> Result<CountResult, RpcErrorPayload> {
        let count = self.worklist_op(
            self.repo()
                .add_tracks_to_worklist(params.worklist_id, &params.track_ids),
            rv_core::LibraryChangeReason::Worklists,
            params.track_ids.clone(),
        )?;
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn move_tracks(&self, params: &MoveTracksParams) -> Result<CountResult, RpcErrorPayload> {
        let count = self.worklist_op(
            self.repo().move_tracks_between_worklists(
                params.from_worklist_id,
                params.to_worklist_id,
                &params.track_ids,
            ),
            rv_core::LibraryChangeReason::Worklists,
            params.track_ids.clone(),
        )?;
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn remove_tracks(
        &self,
        params: &WorklistTracksParams,
    ) -> Result<CountResult, RpcErrorPayload> {
        let count = self.worklist_op(
            self.repo()
                .remove_tracks_from_worklist(params.worklist_id, &params.track_ids),
            rv_core::LibraryChangeReason::Remove,
            params.track_ids.clone(),
        )?;
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn reorder_tracks(
        &self,
        params: &ReorderTracksParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.worklist_op(
            self.repo()
                .reorder_worklist_tracks(params.worklist_id, &params.ordered_track_ids),
            rv_core::LibraryChangeReason::Worklists,
            params.ordered_track_ids.clone(),
        )?;
        Ok(OkResult::OK)
    }

    pub async fn update_tags(
        &self,
        input: UpdateTagsInput,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        self.apply_tag_edits(input, MediaOperation::Edit).await
    }

    async fn run_edit_mutation<T, Fut>(
        &self,
        operation: MediaOperation,
        total: i64,
        reason: rv_core::LibraryChangeReason,
        work: impl FnOnce(std::sync::Arc<dyn Fn(usize, usize) + Send + Sync>) -> Fut,
        outcomes: impl FnOnce(&T) -> (i64, i64, i64),
        changed_ids: fn(&T) -> &[i64],
    ) -> Result<T, RpcErrorPayload>
    where
        Fut: std::future::Future<Output = Result<T, rv_media::EditError>>,
    {
        let result = match self
            .media_operations()
            .observe_mutation(operation, total, work, outcomes)
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(ids) = error.partial.as_ref().map(|p| match p {
                    PartialEditCommit::Apply {
                        updated_track_ids, ..
                    } => updated_track_ids,
                    PartialEditCommit::Undo {
                        restored_track_ids, ..
                    } => restored_track_ids,
                }) {
                    self.library_changed(reason, ids.clone());
                }
                return Err(map_domain_error_to_rpc(error));
            }
        };
        self.library_changed(reason, changed_ids(&result).to_vec());
        Ok(result)
    }

    async fn apply_tag_edits(
        &self,
        input: UpdateTagsInput,
        operation: MediaOperation,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        let total = as_count(input.edits.len());
        let request = ApplyEditsRequest {
            taglib: self.taglib_executor(),
            source: input.source.unwrap_or(EditSource::UiSingle),
            summary: input.summary,
            data_dir: self.data_dir().to_path_buf(),
            edits: input.edits,
        };
        self.run_edit_mutation(
            operation,
            total,
            rv_core::LibraryChangeReason::Edit,
            |progress| apply_track_edits_with_progress(self.db(), &request, Some(progress)),
            |result| edit_outcomes(total, result),
            |result| &result.updated_track_ids,
        )
        .await
    }

    pub async fn set_cover(
        &self,
        input: SetCoverInput,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        let edits = input
            .track_ids
            .iter()
            .map(|track_id| TrackEditPlan {
                track_id: *track_id,
                fields: Default::default(),
                cover: Some(input.cover.clone()),
            })
            .collect();
        self.apply_tag_edits(
            UpdateTagsInput {
                source: input.source,
                summary: input.summary,
                edits,
            },
            MediaOperation::Cover,
        )
        .await
    }

    pub async fn undo_batch(
        &self,
        params: &UndoBatchParams,
    ) -> Result<UndoBatchResult, RpcErrorPayload> {
        self.run_edit_mutation(
            MediaOperation::Undo,
            0,
            rv_core::LibraryChangeReason::Undo,
            |progress| {
                undo_edit_batch_with_progress(
                    self.db(),
                    params.batch_id,
                    self.data_dir(),
                    Some(progress),
                    self.taglib_executor(),
                )
            },
            undo_outcomes,
            |result| &result.restored_track_ids,
        )
        .await
    }

    pub fn batch_diff(&self, params: &UndoBatchParams) -> Result<EditBatchDiff, RpcErrorPayload> {
        get_edit_batch_diff(self.db(), params.batch_id).map_err(map_domain_error_to_rpc)
    }

    pub async fn batch_preview(
        &self,
        request: &BatchEditRequest,
    ) -> Result<BatchEditPreview, RpcErrorPayload> {
        validate::validate_batch_rules(&request.rules)?;
        preview_batch_edit(self.db(), request)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub async fn batch_apply(
        &self,
        request: &BatchEditRequest,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        validate::validate_batch_rules(&request.rules)?;
        let total = as_count(request.track_ids.len());
        self.run_edit_mutation(
            MediaOperation::BatchEdit,
            total,
            rv_core::LibraryChangeReason::Edit,
            |progress| {
                apply_batch_edit_with_progress(
                    self.db(),
                    self.data_dir(),
                    request,
                    Some(progress),
                    self.taglib_executor(),
                )
            },
            |result| edit_outcomes(total, result),
            |result| &result.updated_track_ids,
        )
        .await
    }

    pub fn transcode_presets_list(&self) -> Vec<TranscodePreset> {
        list_transcode_presets().to_vec()
    }

    pub async fn transcode_start(
        &self,
        params: &TranscodeStartParams,
    ) -> Result<TranscodeTracksResult, RpcErrorPayload> {
        if let Some(mastering) = &params.mastering {
            validate::validate_transcode_mastering(mastering)?;
        }
        self.media_operations()
            .transcode(self.db(), params)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    /// Desktop batch transcode with live progress and caller-owned cancellation.
    pub async fn transcode_start_with_progress(
        &self,
        request: &rv_media::TranscodeTracksRequest,
        progress: impl FnMut(usize, Option<String>),
    ) -> Result<(TranscodeTracksResult, bool), RpcErrorPayload> {
        let metric = self.telemetry().begin_op(rv_core::MetricOp::MediaTranscode);
        let request = rv_media::TranscodeTracksRequest {
            taglib: self.taglib_executor(),
            ..request.clone()
        };
        let result = rv_media::transcode_tracks_with_progress(self.db(), &request, progress).await;
        metric.finish_result(&result);
        result.map_err(map_domain_error_to_rpc)
    }

    pub fn get_settings(&self) -> Result<AppSettings, RpcErrorPayload> {
        self.settings_snapshot().map(|snapshot| snapshot.settings)
    }

    /// Startup snapshot paired with `has_ws`: `true` iff SQLite holds a `"workspace"` row that
    /// parses cleanly as [`WorkspaceState`] and passes [`WorkspaceState::validate`].
    pub fn initial_settings(&self) -> Result<(SettingsSnapshot, bool), RpcErrorPayload> {
        let mut state = self.lock_settings();
        let db_rev = self.db().data_revision();
        if let Some((cached_db_rev, snapshot, has_ws)) = &state.cached
            && *cached_db_rev == db_rev
            && snapshot.revision == state.revision
        {
            return Ok((snapshot.clone(), *has_ws));
        }
        let (mut settings, raw_workspace) = rpc(self.settings_service().get_with_raw_workspace())?;
        if let rv_core::NetworkProxySettings::Custom(custom_proxy) = &mut settings.proxy {
            custom_proxy.has_password =
                rv_ai::has_global_proxy_password(self.secrets()).unwrap_or(false);
        }
        let parsed = Self::try_parse_workspace_setting(raw_workspace.as_deref());
        let has_ws = parsed.is_some();
        settings.workspace = parsed.unwrap_or_default();
        let snapshot = SettingsSnapshot {
            settings,
            revision: state.revision,
        };
        state.cached = Some((db_rev, snapshot.clone(), has_ws));
        Ok((snapshot, has_ws))
    }

    /// The stored settings and the revision of the last write they include.
    pub fn settings_snapshot(&self) -> Result<SettingsSnapshot, RpcErrorPayload> {
        self.initial_settings().map(|(snapshot, _)| snapshot)
    }

    /// Writes `patch` and returns the settings it committed with that write's revision; the
    /// `SettingsChanged` it emits carries the same revision.
    pub fn set_settings(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, RpcErrorPayload> {
        if let Some(Some(playback)) = &patch.playback {
            crate::dsp_ops::validate_dsp_workspace(&playback.dsp)?;
        }
        if let Some(Some(workspace)) = &patch.workspace {
            validate::validate_workspace_schema(workspace)?;
            validate::response_bounds("settings.set", &json_of(&patch)?)
                .map_err(|error| invalid_argument(error.detail.unwrap_or(error.message)))?;
        }
        let (mut updated, revision) =
            self.update_settings(|| rpc(self.settings_service().set_with_raw_workspace(patch)))?;
        if let rv_core::NetworkProxySettings::Custom(custom_proxy) = &mut updated.settings.proxy {
            custom_proxy.has_password =
                rv_ai::has_global_proxy_password(self.secrets()).unwrap_or(false);
        }
        if !updated.changed_keys.is_empty() {
            self.emit(rv_core::BackendEvent::SettingsChanged(
                rv_core::SettingsChangedPayload {
                    keys: updated.changed_keys,
                    revision,
                },
            ));
        }
        Ok(SettingsSnapshot {
            settings: updated.settings,
            revision,
        })
    }

    pub(crate) fn try_parse_workspace_setting(raw: Option<&str>) -> Option<WorkspaceState> {
        raw.and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|raw| validate::parse_workspace(&raw).ok())
    }

    pub fn reset_settings(
        &self,
        params: &SettingsResetParams,
    ) -> Result<SettingsSnapshot, RpcErrorPayload> {
        let (mut updated, revision) = self.update_settings(|| {
            rpc(self
                .settings_service()
                .reset_with_raw_workspace(params.keys.clone()))
        })?;
        if let rv_core::NetworkProxySettings::Custom(custom_proxy) = &mut updated.settings.proxy {
            custom_proxy.has_password =
                rv_ai::has_global_proxy_password(self.secrets()).unwrap_or(false);
        }
        self.emit(rv_core::BackendEvent::SettingsChanged(
            rv_core::SettingsChangedPayload {
                keys: updated.changed_keys,
                revision,
            },
        ));
        Ok(SettingsSnapshot {
            settings: updated.settings,
            revision,
        })
    }

    forward_rpc_ok! {
        fn log_frontend(entry: &FrontendLogEntry) => |s| s.logger_mut_write(entry);
        fn open_tool_window(params: &OpenToolWindowInput) => |s| s.shell_hooks().open_tool_window(params);
        fn close_tool_window(params: &WindowIdParams) => |s| s.shell_hooks().close_tool_window(&params.window_id);
        fn providers_delete(params: &IdParams) => |s| rpc(s.providers().delete_provider(params.id));
        fn providers_set_api_key(params: &SetApiKeyParams) => |s| rpc(s.providers().set_api_key(params.id, &params.api_key));
        fn providers_clear_api_key(params: &IdParams) => |s| rpc(s.providers().clear_api_key(params.id));
        fn skills_remove(params: &NameParams) => |s| rpc(s.skills().remove(&params.name));
        fn mcp_set_secret(params: &SetMcpSecretParams) => |s| rpc(s.mcp().set_mcp_secret(
            params.id,
            &params.secret,
        ));
    }

    pub fn reveal_data_dir(&self) -> Result<OkResult, RpcErrorPayload> {
        std::fs::create_dir_all(self.data_dir()).map_err(map_domain_error_to_rpc)?;
        self.shell_hooks().reveal_in_file_manager(self.data_dir())?;
        Ok(OkResult::OK)
    }

    pub fn logs_status(&self) -> Result<rv_core::LogsStatus, RpcErrorPayload> {
        self.logger().prune_logs_now();
        Ok(self.logger().get_status(&self.get_settings()?))
    }

    pub fn reveal_logs_dir(&self) -> Result<OkResult, RpcErrorPayload> {
        std::fs::create_dir_all(self.logs_dir()).map_err(map_domain_error_to_rpc)?;
        self.shell_hooks().reveal_in_file_manager(self.logs_dir())?;
        Ok(OkResult::OK)
    }

    pub fn export_diagnostics(&self) -> Result<rv_core::DiagnosticsExport, RpcErrorPayload> {
        self.export_diagnostics_to(self.diagnostics_dir())
    }

    /// Write a redacted diagnostics bundle (logs, settings, versions) into `output_dir`.
    pub fn export_diagnostics_to(
        &self,
        output_dir: &std::path::Path,
    ) -> Result<rv_core::DiagnosticsExport, RpcErrorPayload> {
        let settings = self.get_settings()?;
        let info = json_of(&self.app_info())?;
        export_diagnostics_zip(&DiagnosticsExportOptions {
            output_dir,
            logger: self.logger(),
            settings: &settings,
            system_info: &info,
            now: None,
        })
        .map_err(map_domain_error_to_rpc)
    }

    pub fn sync_workspace(
        &self,
        params: &SyncWorkspaceParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.shell_hooks()
            .sync_workspace(&params.workspace, &params.sender_window_id)?;
        self.emit_workspace(params.workspace.clone(), &params.sender_window_id);
        Ok(OkResult::OK)
    }

    pub fn open_image_viewer(
        &self,
        input: &OpenImageViewerInput,
    ) -> Result<OpenedResult, RpcErrorPayload> {
        crate::shell::validate_image_source(&input.src)?;
        let opened = self.shell_hooks().open_image_viewer(input)?;
        if opened.opened {
            self.emit_image_show(input);
        }
        Ok(opened)
    }

    pub fn close_image_viewer(&self) -> Result<OkResult, RpcErrorPayload> {
        self.shell_hooks().close_image_viewer()?;
        self.emit_image_hide();
        Ok(OkResult::OK)
    }

    pub fn locate_track(&self, params: &LocateTrackParams) -> Result<OkResult, RpcErrorPayload> {
        self.shell_hooks()
            .locate_track(params.track_id, params.worklist_id)?;
        self.emit_locate(params.track_id, params.worklist_id);
        Ok(OkResult::OK)
    }

    forward_rpc_mapped! {
        fn providers_create(input: CreateProviderInput) -> ProviderSummary => |s| s.providers().create_provider(input);
        fn providers_update(input: UpdateProviderInput) -> ProviderSummary => |s| s.providers().update_provider(input);
        fn skills_get(params: &NameParams) -> SkillDetail => |s| s.skills().get(&params.name);
        /// The built-in skill as shipped.
        fn skills_get_builtin(params: &NameParams) -> SkillDetail => |s| s.skills().get_builtin(&params.name);
        fn skills_set_enabled(params: &SetSkillEnabledParams) -> SkillSummary => |s| s.skills().set_enabled(&params.name, params.enabled);
        fn agent_conversations_list(params: &ConversationsListParams) -> Vec<ConversationSummary> => |s| s.persistence().list_conversations(params.worklist_id);
        fn agent_conversation_create(input: CreateConversationInput) -> ConversationSummary => |s| s.persistence().create_conversation(input);
        fn agent_conversation_rename(params: &RenameConversationParams) -> ConversationSummary => |s| s.persistence().rename_conversation(params.conversation_id, &params.title);
        /// One conversation's summary (its provider, model and worklist scope).
        fn agent_conversation(params: &ConversationIdParams) -> ConversationSummary => |s| s.persistence().get_conversation(params.conversation_id);
        /// A value the chat UI keeps beside its conversations (e.g. a context-meter checkpoint),
        /// under its own `namespace`.
        fn agent_ui_meta(namespace: &str, key: &str) -> Option<Value> => |s| s.persistence().meta_get(namespace, key);
        fn set_agent_ui_meta(namespace: &str, key: &str, value: &Value) -> () => |s| s.persistence().meta_set(namespace, key, value);
        fn delete_agent_ui_meta(namespace: &str, key: &str) -> () => |s| s.persistence().meta_delete(namespace, key);
        fn agent_messages_list(params: &MessagesListParams) -> rv_core::AgentMessagesPage => |s| s.persistence().list_messages(params.conversation_id, params.before_id, params.limit);
        fn mcp_create(input: CreateMcpServerInput) -> McpServerSummary => |s| s.mcp().create_server(input);
        fn mcp_update(input: UpdateMcpServerInput) -> McpServerSummary => |s| s.mcp().update_server(input);
        fn mcp_tools(params: &McpToolsParams) -> Vec<McpToolInfo> => |s| s.mcp().list_tools(params.id);
    }

    forward_rpc_mapped! {
        async
        fn providers_test_connection(params: &IdParams) -> ProviderTestResult => |s| s.providers().test_connection(params.id);
        fn agent_compact(params: &ConversationIdParams) -> rv_core::AgentCompactResult => |s| s.agent().compact_conversation(params.conversation_id);
        fn mcp_connect(params: &IdParams) -> McpServerStatus => |s| s.mcp().connect(params.id);
        fn mcp_disconnect(params: &IdParams) -> McpServerStatus => |s| s.mcp().disconnect(params.id);
        fn mcp_oauth_start(params: &IdParams) -> McpServerStatus => |s| s.mcp().oauth_start(params.id);
    }

    pub fn agent_conversation_delete(
        &self,
        params: &ConversationIdParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.cancel_conversation_streams(params.conversation_id);
        rpc(self
            .persistence()
            .delete_conversation(params.conversation_id))?;
        Ok(OkResult::OK)
    }
    pub fn agent_status(&self) -> rv_core::AgentRunStatus {
        self.agent().get_status()
    }
    pub fn agent_cancel(&self, params: &ConversationIdParams) -> OkResult {
        self.cancel_conversation_streams(params.conversation_id);
        OkResult::OK
    }
    pub async fn mcp_delete(&self, params: &IdParams) -> Result<OkResult, RpcErrorPayload> {
        self.mcp()
            .delete_server(params.id)
            .await
            .map_err(map_domain_error_to_rpc)?;
        Ok(OkResult::OK)
    }
    pub fn mcp_oauth_cancel(&self, params: &IdParams) -> OkResult {
        self.mcp().oauth_cancel(params.id);
        OkResult::OK
    }

    pub async fn dispatch(&self, method: &str, params: Value) -> Result<Value, RpcErrorPayload> {
        let span = self.telemetry().begin_rpc(method);
        if !rv_core::is_rpc_method(method) {
            let err = invalid_argument(format!("Unknown RPC method: {method}"));
            span.finish_err();
            return Err(err);
        }
        let outcome = match self
            .dispatch_known(method, params)
            .await
            .map_err(crate::error::redact_rpc_payload)
        {
            Ok(result) => {
                // `library.query`, `library.tracksGet`, and `worklists.selectionSummary` validate
                // bounds directly during owned `Value` construction to avoid redundant tree walks.
                if matches!(
                    method,
                    "library.query" | "library.tracksGet" | "worklists.selectionSummary"
                ) {
                    Ok(result)
                } else {
                    validate::response_bounds(method, &result).map(|()| result)
                }
            }
            Err(error) => Err(error),
        };
        span.finish_result(&outcome);
        outcome
    }

    /// Runs a synchronous SQLite-backed method on the blocking pool and encodes its result.
    /// Boxed for the same stack-size reason as the async arms below.
    async fn json_blocking<T, F>(&self, f: F) -> Result<Value, RpcErrorPayload>
    where
        T: Serialize + Send + 'static,
        F: FnOnce(&AppService) -> Result<T, RpcErrorPayload> + Send + 'static,
    {
        json_of(&Box::pin(self.run_blocking(f)).await?)
    }

    // Box every async arm. Debug builds do not reuse poll stack slots, so
    // inlining all RPC futures into this state machine overflows the
    // default 2 MiB test thread.
    async fn dispatch_known(&self, method: &str, params: Value) -> Result<Value, RpcErrorPayload> {
        macro_rules! arm {
            (empty_blocking $handler:ident) => {{
                validate::empty(&params)?;
                self.json_blocking(|app| app.$handler()).await
            }};
            (blocking_ref $val:ident => $handler:ident) => {{
                let parsed = validate::$val(&params)?;
                self.json_blocking(move |app| app.$handler(&parsed)).await
            }};
            (blocking_val $val:ident => $handler:ident) => {{
                let parsed = validate::$val(&params)?;
                self.json_blocking(move |app| app.$handler(parsed)).await
            }};
            (async_ref $val:ident => $handler:ident) => {{
                let parsed = validate::$val(&params)?;
                json_of(&Box::pin(self.$handler(&parsed)).await?)
            }};
            (async_val $val:ident => $handler:ident) => {{
                let parsed = validate::$val(&params)?;
                json_of(&Box::pin(self.$handler(parsed)).await?)
            }};
            (sync_ref $val:ident => $handler:ident) => {
                json_of(&self.$handler(&validate::$val(&params)?)?)
            };
            (sync_ok $val:ident => $handler:ident) => {
                json_of(&self.$handler(&validate::$val(&params)?))
            };
            (custom $body:block) => {
                $body
            };
        }
        macro_rules! route {
            ($($name:literal => $kind:ident ($($spec:tt)*)),* $(,)?) => {
                match method {
                    $($name => arm!($kind $($spec)*),)*
                    _ => Err(invalid_argument(format!("Unknown RPC method: {method}"))),
                }
            };
        }

        route! {
            "library.query" => custom ({
                let query = validate::library_query(&params)?;
                validate::library_page_into_checked_value(
                    Box::pin(self.run_blocking(move |app| app.query_tracks(&query))).await?,
                )
            }),
            "library.counts" => blocking_ref (worklist_id_params => view_counts),
            "library.overview" => blocking_ref (worklist_id_params => overview),
            "library.listValues" => blocking_ref (list_values => list_field_values),
            "library.listAlbums" => blocking_ref (worklist_id_params => list_albums),
            "library.listArtists" => blocking_ref (worklist_id_params => list_artists),
            "library.tracksGet" => custom ({
                let parsed = validate::track_ids(&params)?;
                validate::track_details_into_checked_value(
                    Box::pin(self.run_blocking(move |app| app.get_tracks(&parsed))).await?,
                )
            }),
            "library.trackReveal" => blocking_ref (track_id => reveal_track),
            "library.trackWorklists" => blocking_ref (track_worklists => track_worklists),
            "worklists.list" => empty_blocking (list_worklists),
            "worklists.create" => blocking_ref (create_worklist => create_worklist),
            "worklists.rename" => blocking_ref (rename_worklist => rename_worklist),
            "worklists.reorder" => blocking_ref (reorder_worklists => reorder_worklists),
            "worklists.duplicate" => blocking_ref (duplicate_worklist => duplicate_worklist),
            "worklists.clear" => blocking_ref (worklist_only => clear_worklist),
            "worklists.delete" => blocking_ref (worklist_only => delete_worklist),
            "worklists.bindWatchedFolder" => blocking_ref (bind_watched_folder => bind_watched_folder_blocking),
            "worklists.refreshWatchedFolder" => custom ({
                let parsed = validate::worklist_only(&params)?;
                self.json_blocking(move |app| app.refresh_watched_folder_blocking(parsed.worklist_id)).await
            }),
            "worklists.columnsGet" => custom ({
                let parsed = validate::worklist_only(&params)?;
                self.json_blocking(move |app| app.get_worklist_columns_blocking(parsed.worklist_id)).await
            }),
            "worklists.columnsSet" => blocking_ref (set_worklist_columns => set_worklist_columns_blocking),
            "worklists.columnsClear" => custom ({
                let parsed = validate::worklist_only(&params)?;
                self.json_blocking(move |app| app.clear_worklist_columns_override_blocking(parsed.worklist_id)).await
            }),
            "worklists.addPaths" => async_ref (add_paths => add_paths),
            "worklists.addTracks" => custom ({
                let parsed = validate::worklist_tracks(&params, 0)?;
                self.json_blocking(move |app| app.add_tracks(&parsed)).await
            }),
            "worklists.moveTracks" => blocking_ref (move_tracks => move_tracks),
            "worklists.removeTracks" => custom ({
                let parsed = validate::worklist_tracks(&params, 0)?;
                self.json_blocking(move |app| app.remove_tracks(&parsed)).await
            }),
            "worklists.reorderTracks" => blocking_ref (reorder_tracks => reorder_tracks),
            "worklists.selectionSummary" => custom ({
                let parsed = validate::worklist_tracks(&params, 0)?;
                validate::selection_summary_into_checked_value(
                    Box::pin(self.run_blocking(move |app| {
                        app.worklist_selection_summary(parsed.worklist_id, &parsed.track_ids)
                    }))
                    .await?,
                )
            }),
            "columnPresets.list" => empty_blocking (list_column_presets_blocking),
            "columnPresets.create" => blocking_ref (create_column_preset => create_column_preset_blocking),
            "columnPresets.update" => blocking_ref (update_column_preset => update_column_preset_blocking),
            "columnPresets.delete" => custom ({
                let parsed = validate::id_params(&params)?;
                self.json_blocking(move |app| app.delete_column_preset_blocking(parsed.id)).await
            }),
            "edit.updateTags" => async_val (update_tags => update_tags),
            "edit.setCover" => async_val (set_cover => set_cover),
            "edit.undoBatch" => async_ref (batch_id => undo_batch),
            "edit.batchDiff" => blocking_ref (batch_id => batch_diff),
            "edit.batchPreview" => async_ref (batch_request => batch_preview),
            "edit.batchApply" => async_ref (batch_request => batch_apply),
            // File probes, cache directory walks and cover extraction block as well.
            "playback.playableInfo" => blocking_val (playable_track => playable_info),
            "playback.cacheStatus" => empty_blocking (playback_cache_status),
            "playback.cacheClear" => empty_blocking (playback_cache_clear),
            "playback.coverCacheStatus" => empty_blocking (cover_art_cache_status),
            "playback.coverCacheClear" => empty_blocking (clear_cover_cache),
            "media.resolveCover" => blocking_val (playable_track => resolve_cover),
            "media.resolveAudio" => blocking_val (playable_track => resolve_audio),
            "transcode.presetsList" => custom ({
                validate::empty(&params)?;
                json_of(&self.transcode_presets_list())
            }),
            "transcode.start" => async_ref (transcode => transcode_start),
            "settings.get" => empty_blocking (settings_snapshot),
            "settings.set" => blocking_val (settings_patch => set_settings),
            "settings.reset" => blocking_ref (settings_reset => reset_settings),
            "proxy.testConnection" => async_ref (proxy_test => test_proxy_connectivity),
            // Tool versions (an FFmpeg probe on first use), capabilities, log files, the
            // diagnostics zip and the file manager all block: run them on the blocking pool.
            "app.info" => custom ({
                validate::empty(&params)?;
                self.json_blocking(|app| Ok(app.app_info())).await
            }),
            "app.capabilities" => custom ({
                validate::empty(&params)?;
                self.json_blocking(|app| Ok(app.app_capabilities())).await
            }),
            "app.revealDataDir" => empty_blocking (reveal_data_dir),
            "app.logFrontend" => blocking_ref (frontend_log => log_frontend),
            "app.logsStatus" => empty_blocking (logs_status),
            "app.revealLogsDir" => empty_blocking (reveal_logs_dir),
            "app.exportDiagnostics" => empty_blocking (export_diagnostics),
            "app.setQuitGuard" => custom ({
                json_of(&self.set_quit_guard(validate::quit_active(&params)?))
            }),
            "app.quitAck" => custom ({
                let parsed = validate::quit_ack(&params)?;
                self.quit_ack(&parsed.request_id);
                json_of(&OkResult::OK)
            }),
            "app.confirmQuit" => custom ({
                let parsed = validate::confirm_quit(&params)?;
                self.confirm_quit(&parsed.request_id, parsed.allow);
                json_of(&OkResult::OK)
            }),
            "windows.openToolWindow" => sync_ref (open_tool_window => open_tool_window),
            "windows.closeToolWindow" => sync_ref (window_id => close_tool_window),
            "windows.syncWorkspace" => sync_ref (sync_workspace => sync_workspace),
            "windows.openImageViewer" => sync_ref (image_viewer => open_image_viewer),
            "windows.closeImageViewer" => custom ({
                validate::empty(&params)?;
                json_of(&self.close_image_viewer()?)
            }),
            "windows.locateTrack" => sync_ref (locate_track => locate_track),
            "providers.list" => empty_blocking (providers_list),
            "providers.create" => blocking_val (create_provider => providers_create),
            "providers.update" => blocking_val (update_provider => providers_update),
            "providers.delete" => blocking_ref (id_params => providers_delete),
            "providers.setApiKey" => blocking_ref (set_api_key => providers_set_api_key),
            "providers.clearApiKey" => blocking_ref (id_params => providers_clear_api_key),
            "providers.testConnection" => async_ref (id_params => providers_test_connection),
            "providers.fetchModels" => custom ({
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.fetch_provider_models(parsed.id)).await?)
            }),
            "providers.upsertModel" => blocking_val (upsert_provider_model => upsert_provider_model_blocking),
            "providers.deleteModel" => blocking_ref (delete_provider_model => delete_provider_model_blocking),
            "skills.list" => empty_blocking (skills_list),
            "skills.get" => blocking_ref (name_params => skills_get),
            "skills.saveUser" => blocking_val (save_user_skill => save_user_skill_blocking),
            "skills.fetchRemote" => async_val (fetch_remote_skill => add_remote_skill),
            "skills.refreshRemote" => custom ({
                let parsed = validate::name_params(&params)?;
                json_of(&Box::pin(self.sync_remote_skill(&parsed.name)).await?)
            }),
            "skills.updateRemoteSync" => blocking_val (update_remote_skill_sync => update_remote_skill_schedule_blocking),
            "skills.remove" => blocking_ref (name_params => skills_remove),
            "skills.setEnabled" => blocking_ref (set_skill_enabled => skills_set_enabled),
            "agent.conversationsList" => blocking_ref (conversations => agent_conversations_list),
            "agent.conversationCreate" => blocking_val (create_conversation => agent_conversation_create),
            "agent.conversationRename" => blocking_ref (rename_conversation => agent_conversation_rename),
            "agent.conversationDelete" => blocking_ref (conversation_id => agent_conversation_delete),
            "agent.messagesList" => blocking_ref (messages_list => agent_messages_list),
            "agent.compact" => async_ref (conversation_id => agent_compact),
            "agent.status" => custom ({
                validate::empty(&params)?;
                json_of(&self.agent_status())
            }),
            "agent.cancel" => sync_ok (conversation_id => agent_cancel),
            "agent.resolveToolApproval" => sync_ref (resolve_tool_approval => resolve_tool_approval),
            "mcp.list" => empty_blocking (mcp_list),
            "mcp.create" => blocking_val (create_mcp => mcp_create),
            "mcp.update" => blocking_val (update_mcp => mcp_update),
            "mcp.delete" => async_ref (id_params => mcp_delete),
            "mcp.setSecret" => blocking_ref (set_mcp_secret => mcp_set_secret),
            "mcp.connect" => async_ref (id_params => mcp_connect),
            "mcp.disconnect" => async_ref (id_params => mcp_disconnect),
            "mcp.statuses" => empty_blocking (mcp_statuses),
            "mcp.tools" => blocking_ref (mcp_tools => mcp_tools),
            "mcp.oauthStart" => async_ref (id_params => mcp_oauth_start),
            "mcp.oauthCancel" => sync_ok (id_params => mcp_oauth_cancel),
        }
    }
}
