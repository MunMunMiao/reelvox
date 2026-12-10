//! Worklist order, paste, id-list and membership APIs, plus the blocking-pool bridge.
//!
//! Each operation has two forms. The `async` one runs its SQLite work on Tokio's blocking
//! pool ([`AppService::run_blocking`]) and is what UI code should spawn; the `_blocking` one
//! is for callers already on a blocking thread and for tests.

use rv_core::{
    LibraryQuery, PasteTracksParams, PasteTracksResult, ReorderWorklistParams, RpcErrorPayload,
    WorklistMembershipCount, WorklistOrderResult,
};

use crate::error::{internal_error, rpc};
use crate::service::AppService;
use crate::validate;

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
}
