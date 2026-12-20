//! Worklist order, paste, id-list, membership, dual-mode watched-folder playlists,
//! and column preset narrow APIs, plus the blocking-pool bridge.
//!
//! Each operation has two forms. The `async` one runs its SQLite/disk work on Tokio's blocking
//! pool ([`AppService::run_blocking`]) and is what UI code should spawn; the `_blocking` one
//! is for callers already on a blocking thread and for tests.

use std::path::{Path, PathBuf};

use rv_core::{
    BindWatchedFolderParams, ColumnId, ColumnPreset, ColumnWidthMode, CreateColumnPresetParams,
    LibraryChangeReason, LibraryQuery, OkResult, PasteTracksParams, PasteTracksResult,
    ReorderWorklistParams, RpcErrorCode, RpcErrorPayload, SetWorklistColumnsParams,
    UpdateColumnPresetParams, WorklistColumnOverride, WorklistMembershipCount, WorklistOrderResult,
    WorklistSummary,
};
use rv_db::LibraryRepository;

use crate::error::{internal_error, invalid_argument, map_domain_error_to_rpc, not_found, rpc};
use crate::lyrics_ops::block_on;
use crate::service::AppService;
use crate::validate;

/// Rejects manual path imports and mutations targeting a [`rv_core::WorklistMode::WatchedFolder`]
/// playlist with [`RpcErrorCode::Conflict`], or missing playlists with [`RpcErrorCode::NotFound`].
pub(crate) fn ensure_mutable_custom_worklist(
    repo: &LibraryRepository,
    worklist_id: i64,
) -> Result<(), RpcErrorPayload> {
    let worklists = rpc(repo.list_worklists())?;
    let Some(worklist) = worklists.into_iter().find(|wl| wl.id == worklist_id) else {
        return Err(not_found(format!("Worklist {worklist_id} not found"), None));
    };
    if worklist.is_watched_folder() {
        return Err(RpcErrorPayload::new(
            RpcErrorCode::Conflict,
            format!(
                "Worklist '{}' is a watched-folder playlist and rejects manual track edits",
                worklist.name
            ),
            worklist.watched_root_path,
        ));
    }
    Ok(())
}

fn validate_watched_root_dir(root_path: &Path) -> Result<String, RpcErrorPayload> {
    if root_path.as_os_str().is_empty() {
        return Err(invalid_argument("watchedRootPath: must be non-empty"));
    }
    let abs = if root_path.is_absolute() {
        root_path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(root_path)
    };
    let meta = std::fs::metadata(&abs).map_err(|_| {
        invalid_argument(format!(
            "watchedRootPath '{}' does not exist or is unreadable",
            root_path.display()
        ))
    })?;
    if !meta.is_dir() {
        return Err(invalid_argument(format!(
            "watchedRootPath '{}' must be a directory",
            root_path.display()
        )));
    }
    let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
    Ok(canonical.to_string_lossy().into_owned())
}

impl AppService {
    /// Runs `f` (SQLite or other blocking work) on Tokio's blocking pool so it never stalls an
    /// async worker, and returns its result. Outside a Tokio runtime it runs `f` inline.
    pub async fn run_blocking<T, F>(&self, f: F) -> Result<T, RpcErrorPayload>
    where
        T: Send + 'static,
        F: FnOnce(&AppService) -> Result<T, RpcErrorPayload> + Send + 'static,
    {
        let app = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => runtime
                .spawn_blocking(move || f(&app))
                .await
                .map_err(|error| internal_error(format!("Blocking task failed: {error}")))?,
            Err(_) => f(&app),
        }
    }

    /// Every member of `worklist_id` in manual order, ids only. `NotFound` for an unknown
    /// worklist. Replaces paging full `TrackRow`s through `query_tracks_table` to get ids.
    pub async fn worklist_track_ids(&self, worklist_id: i64) -> Result<Vec<i64>, RpcErrorPayload> {
        self.run_blocking(move |app| app.worklist_track_ids_blocking(worklist_id))
            .await
    }

    /// Blocking form of [`Self::worklist_track_ids`].
    pub fn worklist_track_ids_blocking(
        &self,
        worklist_id: i64,
    ) -> Result<Vec<i64>, RpcErrorPayload> {
        rpc(self.repo().worklist_track_ids(worklist_id))
    }

    /// Ids of every track `query` matches, in table order (`limit`/`offset` ignored). Same
    /// filter, search, scope and sort semantics as [`Self::query_tracks_table`].
    pub async fn query_track_ids(&self, query: LibraryQuery) -> Result<Vec<i64>, RpcErrorPayload> {
        self.run_blocking(move |app| app.query_track_ids_blocking(&query))
            .await
    }

    /// Blocking form of [`Self::query_track_ids`].
    pub fn query_track_ids_blocking(
        &self,
        query: &LibraryQuery,
    ) -> Result<Vec<i64>, RpcErrorPayload> {
        validate::validate_library_query_values(query)?;
        rpc(self.repo().query_track_ids(query))
    }

    /// How many of `track_ids` each worklist holds (only worklists holding at least one), by
    /// worklist id, from one query however many ids are passed.
    pub async fn worklist_membership_counts(
        &self,
        track_ids: Vec<i64>,
    ) -> Result<Vec<WorklistMembershipCount>, RpcErrorPayload> {
        self.run_blocking(move |app| app.worklist_membership_counts_blocking(&track_ids))
            .await
    }

    /// Blocking form of [`Self::worklist_membership_counts`].
    pub fn worklist_membership_counts_blocking(
        &self,
        track_ids: &[i64],
    ) -> Result<Vec<WorklistMembershipCount>, RpcErrorPayload> {
        rpc(self.repo().worklist_membership_counts(track_ids))
    }

    /// Pastes clipboard tracks in one transaction and emits one `LibraryChanged(Worklists)`
    /// with the pasted ids when anything changed. All or nothing: on error no membership,
    /// position or cut removal is kept. See [`PasteTracksParams`] for the semantics.
    pub async fn paste_worklist_tracks(
        &self,
        params: PasteTracksParams,
    ) -> Result<PasteTracksResult, RpcErrorPayload> {
        self.library_session()
            .paste_tracks(params)
            .await
            .map(|outcome| outcome.result)
    }

    /// Blocking form of [`Self::paste_worklist_tracks`].
    pub fn paste_worklist_tracks_blocking(
        &self,
        params: &PasteTracksParams,
    ) -> Result<PasteTracksResult, RpcErrorPayload> {
        self.library_session()
            .paste_tracks_blocking(params)
            .map(|outcome| outcome.result)
    }

    /// Validates the reorder against the live membership and applies it in one transaction,
    /// returning the order before and after so the caller needs no read-back. A stale request
    /// fails with `Conflict` and changes nothing. Emits `LibraryChanged(Worklists)` with the
    /// repositioned ids when any position changed.
    pub async fn reorder_worklist(
        &self,
        params: ReorderWorklistParams,
    ) -> Result<WorklistOrderResult, RpcErrorPayload> {
        self.library_session()
            .reorder_tracks_checked(params)
            .await
            .map(|outcome| outcome.result)
    }

    /// Blocking form of [`Self::reorder_worklist`].
    pub fn reorder_worklist_blocking(
        &self,
        params: &ReorderWorklistParams,
    ) -> Result<WorklistOrderResult, RpcErrorPayload> {
        self.library_session()
            .reorder_tracks_checked_blocking(params)
            .map(|outcome| outcome.result)
    }

    fn reconcile_one_watched_blocking(&self, worklist_id: i64) -> Result<(), RpcErrorPayload> {
        let sacd_pref = self
            .get_settings()
            .map(|s| s.library.sacd_area_preference)
            .unwrap_or_default();
        let db = self.db().clone();
        block_on(async move {
            rv_media::reconcile_watched_folder_worklist(&db, worklist_id, sacd_pref, None)
                .await
                .map(|_| ())
                .map_err(map_domain_error_to_rpc)
        })
    }

    /// Creates a `WatchedFolder` playlist bound to `root_path`, optionally assigning `preset_id`
    /// as its column override, reconciles tracks on disk, and activates live folder watching.
    pub async fn create_watched_worklist(
        &self,
        name: impl Into<String>,
        root_path: impl Into<PathBuf>,
        preset_id: Option<i64>,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        let name = name.into();
        let root_path = root_path.into();
        self.run_blocking(move |app| {
            app.create_watched_worklist_blocking(&name, &root_path, preset_id, None)
        })
        .await
    }

    /// Blocking form of [`Self::create_watched_worklist`].
    pub fn create_watched_worklist_blocking(
        &self,
        name: &str,
        root_path: &Path,
        preset_id: Option<i64>,
        insert_at: Option<i64>,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        if name.trim().is_empty() {
            return Err(invalid_argument("name: must be non-empty"));
        }
        let canonical_root = validate_watched_root_dir(root_path)?;
        let preset_override = if let Some(preset_id) = preset_id {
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
        let created = rpc(self
            .repo()
            .create_watched_worklist(name, &canonical_root, insert_at))?;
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
        self.reconcile_one_watched_blocking(created.id)?;
        self.sync_watched_folder_watcher();
        self.library_changed(LibraryChangeReason::Worklists, Vec::new());
        self.library_changed(LibraryChangeReason::Scan, Vec::new());
        self.find_worklist_summary(created.id)
    }

    /// Binds or rebinds an existing playlist to `params.watched_root_path` (`WatchedFolder` mode),
    /// reconciles its tracks from disk, and refreshes the live directory watcher.
    pub async fn bind_watched_folder(
        &self,
        params: BindWatchedFolderParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.run_blocking(move |app| app.bind_watched_folder_blocking(&params))
            .await
    }

    /// Blocking form of [`Self::bind_watched_folder`].
    pub fn bind_watched_folder_blocking(
        &self,
        params: &BindWatchedFolderParams,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        let canonical_root = validate_watched_root_dir(Path::new(&params.watched_root_path))?;
        rpc(self
            .repo()
            .bind_worklist_watched_folder(params.worklist_id, &canonical_root))?;
        self.reconcile_one_watched_blocking(params.worklist_id)?;
        self.sync_watched_folder_watcher();
        self.library_changed(LibraryChangeReason::Worklists, Vec::new());
        self.library_changed(LibraryChangeReason::Scan, Vec::new());
        self.find_worklist_summary(params.worklist_id)
    }

    /// Reconciles a `WatchedFolder` playlist against its bound root directory on disk.
    pub async fn refresh_watched_folder(
        &self,
        worklist_id: i64,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.run_blocking(move |app| app.refresh_watched_folder_blocking(worklist_id))
            .await
    }

    /// Blocking form of [`Self::refresh_watched_folder`].
    pub fn refresh_watched_folder_blocking(
        &self,
        worklist_id: i64,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.reconcile_one_watched_blocking(worklist_id)?;
        self.sync_watched_folder_watcher();
        self.library_changed(LibraryChangeReason::Scan, Vec::new());
        self.find_worklist_summary(worklist_id)
    }

    /// Reconciles every `WatchedFolder` playlist in the library against disk.
    pub async fn reconcile_all_watched_folders(
        &self,
    ) -> Result<Vec<WorklistSummary>, RpcErrorPayload> {
        self.run_blocking(|app| app.reconcile_all_watched_folders_blocking())
            .await
    }

    /// Blocking form of [`Self::reconcile_all_watched_folders`].
    pub fn reconcile_all_watched_folders_blocking(
        &self,
    ) -> Result<Vec<WorklistSummary>, RpcErrorPayload> {
        let watched_ids: Vec<i64> = rpc(self.repo().list_worklists())?
            .into_iter()
            .filter(WorklistSummary::is_watched_folder)
            .map(|wl| wl.id)
            .collect();
        let mut any_reconciled = false;
        for id in watched_ids {
            if self.reconcile_one_watched_blocking(id).is_ok() {
                any_reconciled = true;
            }
        }
        self.sync_watched_folder_watcher();
        if any_reconciled {
            self.library_changed(LibraryChangeReason::Scan, Vec::new());
        }
        self.list_worklists()
    }

    pub(crate) fn find_worklist_summary(
        &self,
        worklist_id: i64,
    ) -> Result<WorklistSummary, RpcErrorPayload> {
        self.list_worklists()?
            .into_iter()
            .find(|wl| wl.id == worklist_id)
            .ok_or_else(|| not_found(format!("Worklist {worklist_id} not found"), None))
    }

    /// Lists all reusable library table [`ColumnPreset`] records.
    pub async fn list_column_presets(&self) -> Result<Vec<ColumnPreset>, RpcErrorPayload> {
        self.run_blocking(|app| app.list_column_presets_blocking())
            .await
    }

    /// Blocking form of [`Self::list_column_presets`].
    pub fn list_column_presets_blocking(&self) -> Result<Vec<ColumnPreset>, RpcErrorPayload> {
        rpc(self.column_presets().list_presets())
    }

    /// Creates a new reusable [`ColumnPreset`].
    pub async fn create_column_preset(
        &self,
        params: CreateColumnPresetParams,
    ) -> Result<ColumnPreset, RpcErrorPayload> {
        self.run_blocking(move |app| app.create_column_preset_blocking(&params))
            .await
    }

    /// Blocking form of [`Self::create_column_preset`].
    pub fn create_column_preset_blocking(
        &self,
        params: &CreateColumnPresetParams,
    ) -> Result<ColumnPreset, RpcErrorPayload> {
        rpc(self.column_presets().create_preset(params))
    }

    /// Updates an existing [`ColumnPreset`] (name, columns, or `is_default`).
    pub async fn update_column_preset(
        &self,
        params: UpdateColumnPresetParams,
    ) -> Result<ColumnPreset, RpcErrorPayload> {
        self.run_blocking(move |app| app.update_column_preset_blocking(&params))
            .await
    }

    /// Blocking form of [`Self::update_column_preset`].
    pub fn update_column_preset_blocking(
        &self,
        params: &UpdateColumnPresetParams,
    ) -> Result<ColumnPreset, RpcErrorPayload> {
        rpc(self.column_presets().update_preset(params))
    }

    /// Deletes a non-last [`ColumnPreset`]; playlists referencing it fall back to the default preset.
    pub async fn delete_column_preset(&self, preset_id: i64) -> Result<OkResult, RpcErrorPayload> {
        self.run_blocking(move |app| app.delete_column_preset_blocking(preset_id))
            .await
    }

    /// Blocking form of [`Self::delete_column_preset`].
    pub fn delete_column_preset_blocking(
        &self,
        preset_id: i64,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.column_presets().delete_preset(preset_id))?;
        Ok(OkResult::OK)
    }

    /// Resolves effective [`WorklistColumnOverride`] for `worklist_id` (per-worklist override ->
    /// bound preset -> global default preset).
    pub async fn get_worklist_columns(
        &self,
        worklist_id: i64,
    ) -> Result<WorklistColumnOverride, RpcErrorPayload> {
        self.run_blocking(move |app| app.get_worklist_columns_blocking(worklist_id))
            .await
    }

    /// Blocking form of [`Self::get_worklist_columns`].
    pub fn get_worklist_columns_blocking(
        &self,
        worklist_id: i64,
    ) -> Result<WorklistColumnOverride, RpcErrorPayload> {
        // Ensure worklist exists first so unknown IDs fail with NotFound.
        let _ = self.find_worklist_summary(worklist_id)?;
        let presets = rpc(self.column_presets().list_presets())?;
        if let Some(mut ov) = rpc(self.column_presets().get_worklist_override(worklist_id))? {
            if let Some(pid) = ov.preset_id
                && let Some(bound) = presets.iter().find(|p| p.id == pid)
            {
                if ov.columns.is_empty() {
                    ov.columns = bound.columns.clone();
                }
                return Ok(ov);
            }
            if !ov.columns.is_empty() {
                return Ok(ov);
            }
        }
        let fallback = presets
            .iter()
            .find(|p| p.is_default)
            .or_else(|| presets.first());
        let (preset_id, columns, width_mode) = match fallback {
            Some(preset) => (Some(preset.id), preset.columns.clone(), preset.width_mode),
            None => (
                None,
                vec![
                    ColumnId::Title,
                    ColumnId::Artist,
                    ColumnId::Album,
                    ColumnId::Duration,
                ],
                ColumnWidthMode::default(),
            ),
        };
        Ok(WorklistColumnOverride {
            worklist_id,
            preset_id,
            columns,
            width_mode,
            updated_at: rv_core::now_iso(),
        })
    }

    /// Sets a playlist's column preset binding or custom column layout override.
    pub async fn set_worklist_columns(
        &self,
        params: SetWorklistColumnsParams,
    ) -> Result<WorklistColumnOverride, RpcErrorPayload> {
        self.run_blocking(move |app| app.set_worklist_columns_blocking(&params))
            .await
    }

    /// Blocking form of [`Self::set_worklist_columns`].
    pub fn set_worklist_columns_blocking(
        &self,
        params: &SetWorklistColumnsParams,
    ) -> Result<WorklistColumnOverride, RpcErrorPayload> {
        let mut effective = params.clone();
        if effective.columns.is_empty()
            && let Some(pid) = effective.preset_id
        {
            let presets = rpc(self.column_presets().list_presets())?;
            if let Some(preset) = presets.into_iter().find(|p| p.id == pid) {
                effective.columns = preset.columns;
            }
        }
        rpc(self.column_presets().set_worklist_override(&effective))
    }

    /// Clears a playlist's column override so it inherits the default [`ColumnPreset`].
    pub async fn clear_worklist_columns_override(
        &self,
        worklist_id: i64,
    ) -> Result<OkResult, RpcErrorPayload> {
        self.run_blocking(move |app| app.clear_worklist_columns_override_blocking(worklist_id))
            .await
    }

    /// Blocking form of [`Self::clear_worklist_columns_override`].
    pub fn clear_worklist_columns_override_blocking(
        &self,
        worklist_id: i64,
    ) -> Result<OkResult, RpcErrorPayload> {
        rpc(self.column_presets().clear_worklist_override(worklist_id))?;
        Ok(OkResult::OK)
    }
}
