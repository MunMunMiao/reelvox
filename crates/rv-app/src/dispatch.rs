//! Typed RPC methods and the string dispatcher for [`crate::AppService`].

use std::path::{Path, PathBuf};

use rv_core::{
    AddPathsParams, AppSettings, ApplyEditsResult, BatchEditPreview, BatchEditRequest,
    ConversationIdParams, ConversationSummary, ConversationsListParams, CountResult,
    CreateConversationInput, CreateMcpServerInput, CreateProviderInput, CreateWorklistParams,
    DuplicateWorklistParams, EditBatchDiff, EditSource, FrontendLogEntry, IdParams,
    InstallSkillParams, LibraryPage, LibraryQuery, ListValuesParams, LocateTrackParams,
    McpServerStatus, McpServerSummary, McpToolInfo, McpToolsParams, MessagesListParams,
    MoveTracksParams, NameParams, OkResult, OpenImageViewerInput, OpenToolWindowInput,
    OpenedResult, Overview, PathParams, ProviderSummary, ProviderTestResult, RemovedCount,
    RenameConversationParams, RenameWorklistParams, ReorderTracksParams, ReorderWorklistsParams,
    RpcErrorPayload, ScanReport, SetApiKeyParams, SetCoverInput, SetMcpSecretParams,
    SetSkillEnabledParams, SettingsPatch, SettingsResetParams, SettingsSnapshot, SkillDetail,
    SkillSummary, SyncWorkspaceParams, TrackDetail, TrackEditPlan, TrackIdParams, TrackIdsParams,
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

    pub fn list_roots(&self) -> Result<Vec<rv_core::LibraryRootRow>, RpcErrorPayload> {
        rpc(self.repo().list_library_roots())
    }

    pub fn remove_root(&self, params: &PathParams) -> Result<RemovedCount, RpcErrorPayload> {
        let removed = rpc(self.repo().remove_library_root(&params.path))?;
        self.library_changed(rv_core::LibraryChangeReason::Roots, Vec::new());
        Ok(RemovedCount {
            removed_count: as_count(removed),
        })
    }

    pub fn list_worklists(&self) -> Result<Vec<WorklistSummary>, RpcErrorPayload> {
        rpc(self.repo().list_worklists())
    }

    pub fn create_worklist(
        &self,
        params: &CreateWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        let created = rpc(self.repo().create_worklist(&params.name, params.insert_at))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(created)
    }

    pub fn rename_worklist(
        &self,
        params: &RenameWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        let renamed = rpc(self
            .repo()
            .rename_worklist(params.worklist_id, &params.name))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(renamed)
    }

    pub fn reorder_worklists(
        &self,
        params: &ReorderWorklistsParams,
    ) -> Result<Vec<WorklistSummary>, RpcErrorPayload> {
        rpc(self.repo().reorder_worklists(&params.ordered_ids))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        self.list_worklists()
    }

    pub fn duplicate_worklist(
        &self,
        params: &DuplicateWorklistParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        let duplicated = rpc(self
            .repo()
            .duplicate_worklist(params.worklist_id, &params.name))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(duplicated)
    }

    pub fn clear_worklist(
        &self,
        params: &WorklistIdOnlyParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.repo().clear_worklist(params.worklist_id))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(OkResult::OK)
    }

    pub fn delete_worklist(
        &self,
        params: &WorklistIdOnlyParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.repo().delete_worklist(params.worklist_id))?;
        self.library_changed(rv_core::LibraryChangeReason::Worklists, Vec::new());
        Ok(OkResult::OK)
    }

    pub async fn add_paths(&self, params: &AddPathsParams) -> Result<ScanReport, RpcErrorPayload> {
        let paths = params.paths.iter().map(PathBuf::from).collect::<Vec<_>>();
        let report = self
            .media_operations()
            .scan(
                self.db(),
                None,
                &paths,
                Some(params.worklist_id),
                params.full.unwrap_or(false),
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
        let count = rpc(self
            .repo()
            .add_tracks_to_worklist(params.worklist_id, &params.track_ids))?;
        self.library_changed(
            rv_core::LibraryChangeReason::Worklists,
            params.track_ids.clone(),
        );
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn move_tracks(&self, params: &MoveTracksParams) -> Result<CountResult, RpcErrorPayload> {
        let count = rpc(self.repo().move_tracks_between_worklists(
            params.from_worklist_id,
            params.to_worklist_id,
            &params.track_ids,
        ))?;
        self.library_changed(
            rv_core::LibraryChangeReason::Worklists,
            params.track_ids.clone(),
        );
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn remove_tracks(
        &self,
        params: &WorklistTracksParams,
    ) -> Result<CountResult, RpcErrorPayload> {
        let count = rpc(self
            .repo()
            .remove_tracks_from_worklist(params.worklist_id, &params.track_ids))?;
        self.library_changed(
            rv_core::LibraryChangeReason::Remove,
            params.track_ids.clone(),
        );
        Ok(CountResult {
            count: as_count(count),
        })
    }

    pub fn reorder_tracks(
        &self,
        params: &ReorderTracksParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self
            .repo()
            .reorder_worklist_tracks(params.worklist_id, &params.ordered_track_ids))?;
        self.library_changed(
            rv_core::LibraryChangeReason::Worklists,
            params.ordered_track_ids.clone(),
        );
        Ok(OkResult::OK)
    }

    pub async fn update_tags(
        &self,
        input: UpdateTagsInput,
    ) -> Result<ApplyEditsResult, RpcErrorPayload> {
        self.apply_tag_edits(input, MediaOperation::Edit).await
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
        let result = match self
            .media_operations()
            .observe_mutation(
                operation,
                total,
                |progress| apply_track_edits_with_progress(self.db(), &request, Some(progress)),
                |result| edit_outcomes(total, result),
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(PartialEditCommit::Apply {
                    updated_track_ids, ..
                }) = &error.partial
                {
                    self.library_changed(
                        rv_core::LibraryChangeReason::Edit,
                        updated_track_ids.clone(),
                    );
                }
                return Err(map_domain_error_to_rpc(error));
            }
        };
        self.library_changed(
            rv_core::LibraryChangeReason::Edit,
            result.updated_track_ids.clone(),
        );
        Ok(result)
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
        let result = match self
            .media_operations()
            .observe_mutation(
                MediaOperation::Undo,
                0,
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
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(PartialEditCommit::Undo {
                    restored_track_ids, ..
                }) = &error.partial
                {
                    self.library_changed(
                        rv_core::LibraryChangeReason::Undo,
                        restored_track_ids.clone(),
                    );
                }
                return Err(map_domain_error_to_rpc(error));
            }
        };
        self.library_changed(
            rv_core::LibraryChangeReason::Undo,
            result.restored_track_ids.clone(),
        );
        Ok(result)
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
        let result = match self
            .media_operations()
            .observe_mutation(
                MediaOperation::BatchEdit,
                total,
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
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(PartialEditCommit::Apply {
                    updated_track_ids, ..
                }) = &error.partial
                {
                    self.library_changed(
                        rv_core::LibraryChangeReason::Edit,
                        updated_track_ids.clone(),
                    );
                }
                return Err(map_domain_error_to_rpc(error));
            }
        };
        self.library_changed(
            rv_core::LibraryChangeReason::Edit,
            result.updated_track_ids.clone(),
        );
        Ok(result)
    }

    pub fn transcode_presets_list(&self) -> Vec<TranscodePreset> {
        list_transcode_presets().to_vec()
    }

    pub async fn transcode_start(
        &self,
        params: &TranscodeStartParams,
    ) -> Result<TranscodeTracksResult, RpcErrorPayload> {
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
        let revision = self.lock_settings();
        let (mut settings, raw_workspace) = rpc(self.settings_service().get_with_raw_workspace())?;
        let parsed = Self::try_parse_workspace_setting(raw_workspace.as_deref());
        let has_ws = parsed.is_some();
        settings.workspace = parsed.unwrap_or_default();
        Ok((
            SettingsSnapshot {
                settings,
                revision: *revision,
            },
            has_ws,
        ))
    }

    /// The stored settings and the revision of the last write they include.
    pub fn settings_snapshot(&self) -> Result<SettingsSnapshot, RpcErrorPayload> {
        self.initial_settings().map(|(snapshot, _)| snapshot)
    }

    /// Writes `patch` and returns the settings it committed with that write's revision; the
    /// `SettingsChanged` it emits carries the same revision.
    pub fn set_settings(&self, patch: SettingsPatch) -> Result<SettingsSnapshot, RpcErrorPayload> {
        if let Some(Some(workspace)) = &patch.workspace {
            validate::validate_workspace_schema(workspace)?;
            validate::response_bounds("settings.set", &json_of(&patch)?)
                .map_err(|error| invalid_argument(error.detail.unwrap_or(error.message)))?;
        }
        let (updated, revision) =
            self.update_settings(|| rpc(self.settings_service().set_with_raw_workspace(patch)))?;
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

    pub(crate) fn parse_workspace_setting(raw: Option<&str>) -> WorkspaceState {
        Self::try_parse_workspace_setting(raw).unwrap_or_default()
    }

    pub fn reset_settings(
        &self,
        params: &SettingsResetParams,
    ) -> Result<SettingsSnapshot, RpcErrorPayload> {
        let (updated, revision) = self.update_settings(|| {
            rpc(self
                .settings_service()
                .reset_with_raw_workspace(params.keys.clone()))
        })?;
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

    pub fn reveal_data_dir(&self) -> Result<OkResult, RpcErrorPayload> {
        std::fs::create_dir_all(self.data_dir()).map_err(map_domain_error_to_rpc)?;
        self.shell_hooks().reveal_in_file_manager(self.data_dir())?;
        Ok(OkResult::OK)
    }

    pub fn log_frontend(&self, entry: &FrontendLogEntry) -> Result<OkResult, RpcErrorPayload> {
        self.logger_mut_write(entry)?;
        Ok(OkResult::OK)
    }

    pub fn logs_status(&self) -> Result<rv_core::LogsStatus, RpcErrorPayload> {
        self.logger().prune_logs_now();
        let settings = self.get_settings()?;
        Ok(self.logger().get_status(&settings))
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

    pub fn open_tool_window(
        &self,
        params: &OpenToolWindowInput,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.shell_hooks().open_tool_window(params)?;
        Ok(OkResult::OK)
    }

    pub fn close_tool_window(&self, params: &WindowIdParams) -> Result<OkResult, RpcErrorPayload> {
        self.shell_hooks().close_tool_window(&params.window_id)?;
        Ok(OkResult::OK)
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

    pub fn providers_list(&self) -> Result<Vec<ProviderSummary>, RpcErrorPayload> {
        rpc(self.providers().list_providers())
    }

    pub fn providers_create(
        &self,
        input: CreateProviderInput,
    ) -> Result<ProviderSummary, RpcErrorPayload> {
        rpc(self.providers().create_provider(input))
    }

    pub fn providers_update(
        &self,
        input: UpdateProviderInput,
    ) -> Result<ProviderSummary, RpcErrorPayload> {
        rpc(self.providers().update_provider(input))
    }

    pub fn providers_delete(&self, params: &IdParams) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.providers().delete_provider(params.id))?;
        Ok(OkResult::OK)
    }

    pub fn providers_set_default(
        &self,
        params: &IdParams,
    ) -> Result<ProviderSummary, RpcErrorPayload> {
        rpc(self.providers().set_default_provider(params.id))
    }

    pub fn providers_set_api_key(
        &self,
        params: &SetApiKeyParams,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.providers().set_api_key(params.id, &params.api_key))?;
        Ok(OkResult::OK)
    }

    pub fn providers_clear_api_key(&self, params: &IdParams) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.providers().clear_api_key(params.id))?;
        Ok(OkResult::OK)
    }

    pub async fn providers_test_connection(
        &self,
        params: &IdParams,
    ) -> Result<ProviderTestResult, RpcErrorPayload> {
        self.providers()
            .test_connection(params.id)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub async fn providers_list_models(
        &self,
        params: &IdParams,
    ) -> Result<Vec<String>, RpcErrorPayload> {
        self.providers()
            .list_models(params.id, std::time::Duration::from_secs(10))
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub fn skills_list(&self) -> Result<Vec<SkillSummary>, RpcErrorPayload> {
        rpc(self.skills().list())
    }

    pub fn skills_get(&self, params: &NameParams) -> Result<SkillDetail, RpcErrorPayload> {
        rpc(self.skills().get(&params.name))
    }

    /// The built-in skill as shipped, even when a user skill with the same name overrides it.
    pub fn skills_get_builtin(&self, params: &NameParams) -> Result<SkillDetail, RpcErrorPayload> {
        rpc(self.skills().get_builtin(&params.name))
    }

    pub fn skills_install(
        &self,
        params: &InstallSkillParams,
    ) -> Result<SkillSummary, RpcErrorPayload> {
        rpc(self
            .skills()
            .install(&params.source_path, params.overwrite.unwrap_or(false)))
    }

    pub fn skills_remove(&self, params: &NameParams) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.skills().remove(&params.name))?;
        Ok(OkResult::OK)
    }

    pub fn skills_set_enabled(
        &self,
        params: &SetSkillEnabledParams,
    ) -> Result<SkillSummary, RpcErrorPayload> {
        rpc(self.skills().set_enabled(&params.name, params.enabled))
    }

    pub fn agent_conversations_list(
        &self,
        params: &ConversationsListParams,
    ) -> Result<Vec<ConversationSummary>, RpcErrorPayload> {
        rpc(self.persistence().list_conversations(params.worklist_id))
    }

    pub fn agent_conversation_create(
        &self,
        input: CreateConversationInput,
    ) -> Result<ConversationSummary, RpcErrorPayload> {
        rpc(self.persistence().create_conversation(input))
    }

    pub fn agent_conversation_rename(
        &self,
        params: &RenameConversationParams,
    ) -> Result<ConversationSummary, RpcErrorPayload> {
        rpc(self
            .persistence()
            .rename_conversation(params.conversation_id, &params.title))
    }

    /// One conversation's summary (its provider, model and worklist scope).
    pub fn agent_conversation(
        &self,
        params: &ConversationIdParams,
    ) -> Result<ConversationSummary, RpcErrorPayload> {
        rpc(self.persistence().get_conversation(params.conversation_id))
    }

    /// A value the chat UI keeps beside its conversations (e.g. a context-meter checkpoint),
    /// under its own `namespace`.
    pub fn agent_ui_meta(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<Value>, RpcErrorPayload> {
        rpc(self.persistence().meta_get(namespace, key))
    }

    pub fn set_agent_ui_meta(
        &self,
        namespace: &str,
        key: &str,
        value: &Value,
    ) -> Result<(), RpcErrorPayload> {
        rpc(self.persistence().meta_set(namespace, key, value))
    }

    pub fn delete_agent_ui_meta(&self, namespace: &str, key: &str) -> Result<(), RpcErrorPayload> {
        rpc(self.persistence().meta_delete(namespace, key))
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

    pub fn agent_messages_list(
        &self,
        params: &MessagesListParams,
    ) -> Result<rv_core::AgentMessagesPage, RpcErrorPayload> {
        rpc(self.persistence().list_messages(
            params.conversation_id,
            params.before_id,
            params.limit,
        ))
    }

    pub async fn agent_compact(
        &self,
        params: &ConversationIdParams,
    ) -> Result<rv_core::AgentCompactResult, RpcErrorPayload> {
        self.agent()
            .compact_conversation(params.conversation_id)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub fn agent_status(&self) -> rv_core::AgentRunStatus {
        self.agent().get_status()
    }

    pub fn agent_cancel(&self, params: &ConversationIdParams) -> OkResult {
        self.cancel_conversation_streams(params.conversation_id);
        OkResult::OK
    }

    pub fn mcp_list(&self) -> Result<Vec<McpServerSummary>, RpcErrorPayload> {
        rpc(self.mcp().list_servers())
    }

    pub fn mcp_create(
        &self,
        input: CreateMcpServerInput,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        rpc(self.mcp().create_server(input))
    }

    pub fn mcp_update(
        &self,
        input: UpdateMcpServerInput,
    ) -> Result<McpServerSummary, RpcErrorPayload> {
        rpc(self.mcp().update_server(input))
    }

    pub async fn mcp_delete(&self, params: &IdParams) -> Result<OkResult, RpcErrorPayload> {
        self.mcp()
            .delete_server(params.id)
            .await
            .map_err(map_domain_error_to_rpc)?;
        Ok(OkResult::OK)
    }

    pub fn mcp_set_secret(&self, params: &SetMcpSecretParams) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.mcp().set_secret(
            params.id,
            params.secret.token.as_deref(),
            params.secret.headers.as_ref(),
            params.secret.client_secret.as_deref(),
        ))?;
        Ok(OkResult::OK)
    }

    pub async fn mcp_connect(&self, params: &IdParams) -> Result<McpServerStatus, RpcErrorPayload> {
        self.mcp()
            .connect(params.id)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub async fn mcp_disconnect(
        &self,
        params: &IdParams,
    ) -> Result<McpServerStatus, RpcErrorPayload> {
        self.mcp()
            .disconnect(params.id)
            .await
            .map_err(map_domain_error_to_rpc)
    }

    pub fn mcp_statuses(&self) -> Result<Vec<McpServerStatus>, RpcErrorPayload> {
        rpc(self.mcp().statuses())
    }

    pub fn mcp_tools(&self, params: &McpToolsParams) -> Result<Vec<McpToolInfo>, RpcErrorPayload> {
        rpc(self.mcp().list_tools(params.id))
    }

    pub async fn mcp_oauth_start(
        &self,
        params: &IdParams,
    ) -> Result<McpServerStatus, RpcErrorPayload> {
        self.mcp()
            .oauth_start(params.id)
            .await
            .map_err(map_domain_error_to_rpc)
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
    // inlining all 16 RPC futures into this state machine overflows the
    // default 2 MiB test thread.
    async fn dispatch_known(&self, method: &str, params: Value) -> Result<Value, RpcErrorPayload> {
        match method {
            "library.query" => {
                let query = validate::library_query(&params)?;
                validate::library_page_into_checked_value(
                    Box::pin(self.run_blocking(move |app| app.query_tracks(&query))).await?,
                )
            }
            "library.counts" => {
                let parsed = validate::worklist_id_params(&params)?;
                self.json_blocking(move |app| app.view_counts(&parsed))
                    .await
            }
            "library.overview" => {
                let parsed = validate::worklist_id_params(&params)?;
                self.json_blocking(move |app| app.overview(&parsed)).await
            }
            "library.listValues" => {
                let parsed = validate::list_values(&params)?;
                self.json_blocking(move |app| app.list_field_values(&parsed))
                    .await
            }
            "library.listAlbums" => {
                let parsed = validate::worklist_id_params(&params)?;
                self.json_blocking(move |app| app.list_albums(&parsed))
                    .await
            }
            "library.listArtists" => {
                let parsed = validate::worklist_id_params(&params)?;
                self.json_blocking(move |app| app.list_artists(&parsed))
                    .await
            }
            "library.tracksGet" => {
                let parsed = validate::track_ids(&params)?;
                validate::track_details_into_checked_value(
                    Box::pin(self.run_blocking(move |app| app.get_tracks(&parsed))).await?,
                )
            }
            "library.trackReveal" => {
                let parsed = validate::track_id(&params)?;
                self.json_blocking(move |app| app.reveal_track(&parsed))
                    .await
            }
            "library.trackWorklists" => {
                let parsed = validate::track_worklists(&params)?;
                self.json_blocking(move |app| app.track_worklists(&parsed))
                    .await
            }
            "library.rootsList" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.list_roots()).await
            }
            "library.rootRemove" => {
                let parsed = validate::path_params(&params)?;
                self.json_blocking(move |app| app.remove_root(&parsed))
                    .await
            }
            "worklists.list" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.list_worklists()).await
            }
            "worklists.create" => {
                let parsed = validate::create_worklist(&params)?;
                self.json_blocking(move |app| app.create_worklist(&parsed))
                    .await
            }
            "worklists.rename" => {
                let parsed = validate::rename_worklist(&params)?;
                self.json_blocking(move |app| app.rename_worklist(&parsed))
                    .await
            }
            "worklists.reorder" => {
                let parsed = validate::reorder_worklists(&params)?;
                self.json_blocking(move |app| app.reorder_worklists(&parsed))
                    .await
            }
            "worklists.duplicate" => {
                let parsed = validate::duplicate_worklist(&params)?;
                self.json_blocking(move |app| app.duplicate_worklist(&parsed))
                    .await
            }
            "worklists.clear" => {
                let parsed = validate::worklist_only(&params)?;
                self.json_blocking(move |app| app.clear_worklist(&parsed))
                    .await
            }
            "worklists.delete" => {
                let parsed = validate::worklist_only(&params)?;
                self.json_blocking(move |app| app.delete_worklist(&parsed))
                    .await
            }
            "worklists.addPaths" => {
                let parsed = validate::add_paths(&params)?;
                json_of(&Box::pin(self.add_paths(&parsed)).await?)
            }
            "worklists.addTracks" => {
                let parsed = validate::worklist_tracks(&params, 0)?;
                self.json_blocking(move |app| app.add_tracks(&parsed)).await
            }
            "worklists.moveTracks" => {
                let parsed = validate::move_tracks(&params)?;
                self.json_blocking(move |app| app.move_tracks(&parsed))
                    .await
            }
            "worklists.removeTracks" => {
                let parsed = validate::worklist_tracks(&params, 0)?;
                self.json_blocking(move |app| app.remove_tracks(&parsed))
                    .await
            }
            "worklists.reorderTracks" => {
                let parsed = validate::reorder_tracks(&params)?;
                self.json_blocking(move |app| app.reorder_tracks(&parsed))
                    .await
            }
            "worklists.selectionSummary" => {
                let parsed = validate::worklist_tracks(&params, 0)?;
                validate::selection_summary_into_checked_value(
                    Box::pin(self.run_blocking(move |app| {
                        app.worklist_selection_summary(parsed.worklist_id, &parsed.track_ids)
                    }))
                    .await?,
                )
            }
            "edit.updateTags" => {
                let parsed = validate::update_tags(&params)?;
                json_of(&Box::pin(self.update_tags(parsed)).await?)
            }
            "edit.setCover" => {
                let parsed = validate::set_cover(&params)?;
                json_of(&Box::pin(self.set_cover(parsed)).await?)
            }
            "edit.undoBatch" => {
                let parsed = validate::batch_id(&params)?;
                json_of(&Box::pin(self.undo_batch(&parsed)).await?)
            }
            "edit.batchDiff" => {
                let parsed = validate::batch_id(&params)?;
                self.json_blocking(move |app| app.batch_diff(&parsed)).await
            }
            "edit.batchPreview" => {
                let parsed = validate::batch_request(&params)?;
                json_of(&Box::pin(self.batch_preview(&parsed)).await?)
            }
            "edit.batchApply" => {
                let parsed = validate::batch_request(&params)?;
                json_of(&Box::pin(self.batch_apply(&parsed)).await?)
            }
            // File probes, cache directory walks and cover extraction block as well.
            "playback.playableInfo" => {
                let track_id = validate::playable_track(&params)?;
                self.json_blocking(move |app| app.playable_info(track_id))
                    .await
            }
            "playback.cacheStatus" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.playback_cache_status()).await
            }
            "playback.cacheClear" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.playback_cache_clear()).await
            }
            "media.resolveCover" => {
                let track_id = validate::playable_track(&params)?;
                self.json_blocking(move |app| app.resolve_cover(track_id))
                    .await
            }
            "media.resolveAudio" => {
                let track_id = validate::playable_track(&params)?;
                self.json_blocking(move |app| app.resolve_audio(track_id))
                    .await
            }
            "transcode.presetsList" => {
                validate::empty(&params)?;
                json_of(&self.transcode_presets_list())
            }
            "transcode.start" => {
                let parsed = validate::transcode(&params)?;
                json_of(&Box::pin(self.transcode_start(&parsed)).await?)
            }
            "settings.get" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.settings_snapshot()).await
            }
            "settings.set" => {
                let patch = validate::settings_patch(&params)?;
                self.json_blocking(move |app| app.set_settings(patch)).await
            }
            "settings.reset" => {
                let parsed = validate::settings_reset(&params)?;
                self.json_blocking(move |app| app.reset_settings(&parsed))
                    .await
            }
            // Tool versions (an FFmpeg probe on first use), log files, the diagnostics zip
            // and the file manager all block: run them on the blocking pool.
            "app.info" => {
                validate::empty(&params)?;
                self.json_blocking(|app| Ok(app.app_info())).await
            }
            "app.revealDataDir" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.reveal_data_dir()).await
            }
            "app.logFrontend" => {
                let entry = validate::frontend_log(&params)?;
                self.json_blocking(move |app| app.log_frontend(&entry))
                    .await
            }
            "app.logsStatus" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.logs_status()).await
            }
            "app.revealLogsDir" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.reveal_logs_dir()).await
            }
            "app.exportDiagnostics" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.export_diagnostics()).await
            }
            "app.setQuitGuard" => json_of(&self.set_quit_guard(validate::quit_active(&params)?)),
            "app.quitAck" => {
                let parsed = validate::quit_ack(&params)?;
                self.quit_ack(&parsed.request_id);
                json_of(&OkResult::OK)
            }
            "app.confirmQuit" => {
                let parsed = validate::confirm_quit(&params)?;
                self.confirm_quit(&parsed.request_id, parsed.allow);
                json_of(&OkResult::OK)
            }
            "windows.openToolWindow" => {
                json_of(&self.open_tool_window(&validate::open_tool_window(&params)?)?)
            }
            "windows.closeToolWindow" => {
                json_of(&self.close_tool_window(&validate::window_id(&params)?)?)
            }
            "windows.syncWorkspace" => {
                json_of(&self.sync_workspace(&validate::sync_workspace(&params)?)?)
            }
            "windows.openImageViewer" => {
                json_of(&self.open_image_viewer(&validate::image_viewer(&params)?)?)
            }
            "windows.closeImageViewer" => {
                validate::empty(&params)?;
                json_of(&self.close_image_viewer()?)
            }
            "windows.locateTrack" => {
                json_of(&self.locate_track(&validate::locate_track(&params)?)?)
            }
            "providers.list" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.providers_list()).await
            }
            "providers.create" => {
                let input = validate::create_provider(&params)?;
                self.json_blocking(move |app| app.providers_create(input))
                    .await
            }
            "providers.update" => {
                let input = validate::update_provider(&params)?;
                self.json_blocking(move |app| app.providers_update(input))
                    .await
            }
            "providers.delete" => {
                let parsed = validate::id_params(&params)?;
                self.json_blocking(move |app| app.providers_delete(&parsed))
                    .await
            }
            "providers.setDefault" => {
                let parsed = validate::id_params(&params)?;
                self.json_blocking(move |app| app.providers_set_default(&parsed))
                    .await
            }
            "providers.setApiKey" => {
                let parsed = validate::set_api_key(&params)?;
                self.json_blocking(move |app| app.providers_set_api_key(&parsed))
                    .await
            }
            "providers.clearApiKey" => {
                let parsed = validate::id_params(&params)?;
                self.json_blocking(move |app| app.providers_clear_api_key(&parsed))
                    .await
            }
            "providers.testConnection" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.providers_test_connection(&parsed)).await?)
            }
            "providers.listModels" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.providers_list_models(&parsed)).await?)
            }
            "skills.list" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.skills_list()).await
            }
            "skills.get" => {
                let parsed = validate::name_params(&params)?;
                self.json_blocking(move |app| app.skills_get(&parsed)).await
            }
            "skills.install" => {
                let parsed = validate::install_skill(&params)?;
                self.json_blocking(move |app| app.skills_install(&parsed))
                    .await
            }
            "skills.remove" => {
                let parsed = validate::name_params(&params)?;
                self.json_blocking(move |app| app.skills_remove(&parsed))
                    .await
            }
            "skills.setEnabled" => {
                let parsed = validate::set_skill_enabled(&params)?;
                self.json_blocking(move |app| app.skills_set_enabled(&parsed))
                    .await
            }
            "agent.conversationsList" => {
                let parsed = validate::conversations(&params)?;
                self.json_blocking(move |app| app.agent_conversations_list(&parsed))
                    .await
            }
            "agent.conversationCreate" => {
                let input = validate::create_conversation(&params)?;
                self.json_blocking(move |app| app.agent_conversation_create(input))
                    .await
            }
            "agent.conversationRename" => {
                let parsed = validate::rename_conversation(&params)?;
                self.json_blocking(move |app| app.agent_conversation_rename(&parsed))
                    .await
            }
            "agent.conversationDelete" => {
                let parsed = validate::conversation_id(&params)?;
                self.json_blocking(move |app| app.agent_conversation_delete(&parsed))
                    .await
            }
            "agent.messagesList" => {
                let parsed = validate::messages_list(&params)?;
                self.json_blocking(move |app| app.agent_messages_list(&parsed))
                    .await
            }
            "agent.compact" => {
                let parsed = validate::conversation_id(&params)?;
                json_of(&Box::pin(self.agent_compact(&parsed)).await?)
            }
            "agent.status" => {
                validate::empty(&params)?;
                json_of(&self.agent_status())
            }
            "agent.cancel" => json_of(&self.agent_cancel(&validate::conversation_id(&params)?)),
            "mcp.list" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.mcp_list()).await
            }
            "mcp.create" => {
                let input = validate::create_mcp(&params)?;
                self.json_blocking(move |app| app.mcp_create(input)).await
            }
            "mcp.update" => {
                let input = validate::update_mcp(&params)?;
                self.json_blocking(move |app| app.mcp_update(input)).await
            }
            "mcp.delete" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.mcp_delete(&parsed)).await?)
            }
            "mcp.setSecret" => {
                let parsed = validate::set_mcp_secret(&params)?;
                self.json_blocking(move |app| app.mcp_set_secret(&parsed))
                    .await
            }
            "mcp.connect" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.mcp_connect(&parsed)).await?)
            }
            "mcp.disconnect" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.mcp_disconnect(&parsed)).await?)
            }
            "mcp.statuses" => {
                validate::empty(&params)?;
                self.json_blocking(|app| app.mcp_statuses()).await
            }
            "mcp.tools" => {
                let parsed = validate::mcp_tools(&params)?;
                self.json_blocking(move |app| app.mcp_tools(&parsed)).await
            }
            "mcp.oauthStart" => {
                let parsed = validate::id_params(&params)?;
                json_of(&Box::pin(self.mcp_oauth_start(&parsed)).await?)
            }
            "mcp.oauthCancel" => json_of(&self.mcp_oauth_cancel(&validate::id_params(&params)?)),
            _ => Err(invalid_argument(format!("Unknown RPC method: {method}"))),
        }
    }
}
