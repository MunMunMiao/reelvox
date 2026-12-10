//! Revision-ordered library queries, selection summaries, and atomic worklist mutations.
//!
//! Absorbs stale-response cancellation and write-revision tracking (Decision #21) so multiple UI
//! blocks and headless consumers stay synchronized without duplicating SQLite queries.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use rv_core::{
    I64Set, LibraryChangeReason, LibraryPage, LibraryQuery, LibraryRootRow, Overview,
    PasteTracksParams, PasteTracksResult, ReorderWorklistParams, RpcErrorCode, RpcErrorPayload,
    SelectionSummary, ViewCounts, WorklistOrderResult, WorklistSummary,
};
use rv_db::MAX_TABLE_QUERY_LIMIT;

use crate::error::{invalid_argument, rpc};
use crate::service::{AppInner, AppService};
use crate::validate::{self, MAX_SAFE_INTEGER};

#[cfg(any(test, feature = "test-support"))]
type LoadTestHook = Arc<dyn Fn(u64) + Send + Sync>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Complete library snapshot returned by a non-stale [`LibrarySession::load_page`] call.
#[derive(Debug, Clone)]
pub struct LibraryReloadBundle {
    pub sequence: u64,
    pub write_revision: u64,
    pub query: LibraryQuery,
    pub page: LibraryPage,
    pub worklists: Vec<WorklistSummary>,
    pub roots: Vec<LibraryRootRow>,
    pub counts: Option<ViewCounts>,
    pub overview: Option<Overview>,
}

/// Result of an atomic worklist write paired with the write revision committed to [`LibrarySession`].
#[derive(Debug, Clone)]
pub struct LibraryWriteOutcome<T> {
    pub result: T,
    pub revision: u64,
}

struct InFlightReorderGuard {
    set: Arc<Mutex<I64Set>>,
    worklist_id: i64,
}

impl InFlightReorderGuard {
    fn acquire(set: Arc<Mutex<I64Set>>, worklist_id: i64) -> Result<Self, RpcErrorPayload> {
        let inserted = lock(&set).insert(worklist_id);
        if !inserted {
            return Err(RpcErrorPayload::new(
                RpcErrorCode::Conflict,
                "Worklist reorder already in progress",
                None,
            ));
        }
        Ok(Self { set, worklist_id })
    }
}

impl Drop for InFlightReorderGuard {
    fn drop(&mut self) {
        lock(&self.set).remove(&self.worklist_id);
    }
}

/// Coordinates revision-ordered library reads and atomic worklist mutations for [`AppService`].
pub struct LibrarySession {
    app: Weak<AppInner>,
    load_seq: AtomicU64,
    write_revision: AtomicU64,
    in_flight_reorders: Arc<Mutex<I64Set>>,
    #[cfg(any(test, feature = "test-support"))]
    load_test_hook: Mutex<Option<LoadTestHook>>,
}

impl std::fmt::Debug for LibrarySession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LibrarySession")
            .field("load_seq", &self.load_seq.load(Ordering::Relaxed))
            .field(
                "write_revision",
                &self.write_revision.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl LibrarySession {
    pub(crate) fn new(app: Weak<AppInner>) -> Self {
        Self {
            app,
            load_seq: AtomicU64::new(0),
            write_revision: AtomicU64::new(0),
            in_flight_reorders: Arc::new(Mutex::new(I64Set::default())),
            #[cfg(any(test, feature = "test-support"))]
            load_test_hook: Mutex::new(None),
        }
    }

    /// Monotonically increasing sequence number of the most recent [`Self::load_page`] request.
    pub fn current_load_sequence(&self) -> u64 {
        self.load_seq.load(Ordering::Acquire)
    }

    /// Revision incremented synchronously whenever a library mutation commits via `library_changed`.
    pub fn current_write_revision(&self) -> u64 {
        self.write_revision.load(Ordering::Acquire)
    }

    /// Whether a checked reorder is currently executing for `worklist_id`.
    pub fn is_reorder_in_flight(&self, worklist_id: i64) -> bool {
        lock(&self.in_flight_reorders).contains(&worklist_id)
    }

    pub(crate) fn bump_write_revision(&self) -> u64 {
        self.write_revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Installs a deterministic hook invoked inside [`Self::load_page`] with the allocated
    /// sequence number before SQLite queries run. Used by tests to verify stale-load cancellation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_load_test_hook(&self, hook: Option<LoadTestHook>) {
        *lock(&self.load_test_hook) = hook;
    }

    /// Loads track rows, worklists, roots, and optionally `ViewCounts`/`Overview` on the blocking
    /// pool while enforcing latest-wins sequence ordering.
    ///
    /// Returns [`RpcErrorCode::Cancelled`] if a newer `load_page` call starts before this one
    /// completes.
    pub async fn load_page(
        &self,
        query: LibraryQuery,
        fetch_counts: bool,
    ) -> Result<LibraryReloadBundle, RpcErrorPayload> {
        validate_table_query(&query)?;
        let app = self.upgrade_app()?;
        let seq = self.load_seq.fetch_add(1, Ordering::AcqRel) + 1;
        app.run_blocking(move |service| {
            service
                .library_session()
                .load_page_with_seq(service, &query, fetch_counts, seq)
        })
        .await
    }

    /// Blocking form of [`Self::load_page`].
    pub fn load_page_blocking(
        &self,
        query: &LibraryQuery,
        fetch_counts: bool,
    ) -> Result<LibraryReloadBundle, RpcErrorPayload> {
        validate_table_query(query)?;
        let app = self.upgrade_app()?;
        let seq = self.load_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.load_page_with_seq(&app, query, fetch_counts, seq)
    }

    /// Summarizes the selection in SQLite on Tokio's blocking pool.
    pub async fn selection_summary(
        &self,
        track_ids: Vec<i64>,
    ) -> Result<SelectionSummary, RpcErrorPayload> {
        let app = self.upgrade_app()?;
        app.run_blocking(move |service| service.selection_summary(&track_ids))
            .await
    }

    /// Blocking selection summary wrapper.
    pub fn selection_summary_blocking(
        &self,
        track_ids: &[i64],
    ) -> Result<SelectionSummary, RpcErrorPayload> {
        self.upgrade_app()?.selection_summary(track_ids)
    }

    /// Atomically pastes tracks in SQLite and returns the committed `write_revision` for echo drain.
    pub async fn paste_tracks(
        &self,
        params: PasteTracksParams,
    ) -> Result<LibraryWriteOutcome<PasteTracksResult>, RpcErrorPayload> {
        validate_paste_params(&params)?;
        let app = self.upgrade_app()?;
        app.run_blocking(move |service| {
            service
                .library_session()
                .paste_tracks_inner(service, &params)
        })
        .await
    }

    /// Blocking form of [`Self::paste_tracks`].
    pub fn paste_tracks_blocking(
        &self,
        params: &PasteTracksParams,
    ) -> Result<LibraryWriteOutcome<PasteTracksResult>, RpcErrorPayload> {
        validate_paste_params(params)?;
        let app = self.upgrade_app()?;
        self.paste_tracks_inner(&app, params)
    }

    /// Atomically validates and applies a manual worklist reorder, returning the committed
    /// `write_revision` for echo drain. Rejects overlapping reorders on the same worklist with
    /// [`RpcErrorCode::Conflict`].
    pub async fn reorder_tracks_checked(
        &self,
        params: ReorderWorklistParams,
    ) -> Result<LibraryWriteOutcome<WorklistOrderResult>, RpcErrorPayload> {
        validate_reorder_params(&params)?;
        let app = self.upgrade_app()?;
        app.run_blocking(move |service| {
            service
                .library_session()
                .reorder_tracks_inner(service, &params)
        })
        .await
    }

    /// Blocking form of [`Self::reorder_tracks_checked`].
    pub fn reorder_tracks_checked_blocking(
        &self,
        params: &ReorderWorklistParams,
    ) -> Result<LibraryWriteOutcome<WorklistOrderResult>, RpcErrorPayload> {
        validate_reorder_params(params)?;
        let app = self.upgrade_app()?;
        self.reorder_tracks_inner(&app, params)
    }

    fn upgrade_app(&self) -> Result<AppService, RpcErrorPayload> {
        self.app
            .upgrade()
            .map(AppService::from_inner)
            .ok_or_else(|| {
                RpcErrorPayload::new(
                    RpcErrorCode::Cancelled,
                    "Application service is closed",
                    None,
                )
            })
    }

    fn ensure_latest(&self, seq: u64) -> Result<(), RpcErrorPayload> {
        if self.load_seq.load(Ordering::Acquire) != seq {
            return Err(RpcErrorPayload::new(
                RpcErrorCode::Cancelled,
                "Stale library load superseded",
                None,
            ));
        }
        Ok(())
    }

    fn load_page_with_seq(
        &self,
        app: &AppService,
        query: &LibraryQuery,
        fetch_counts: bool,
        seq: u64,
    ) -> Result<LibraryReloadBundle, RpcErrorPayload> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let hook = lock(&self.load_test_hook).clone();
            if let Some(hook) = hook {
                hook(seq);
            }
        }
        self.ensure_latest(seq)?;
        let write_revision = self.current_write_revision();
        let page = self.load_table_rows(app, query, seq)?;
        self.ensure_latest(seq)?;
        let worklists = app.list_worklists()?;
        self.ensure_latest(seq)?;
        let roots = app.list_roots()?;
        self.ensure_latest(seq)?;
        let (counts, overview) = if fetch_counts {
            let view_params = rv_core::WorklistIdParams {
                worklist_id: query.worklist_id,
            };
            let counts = app.view_counts(&view_params)?;
            self.ensure_latest(seq)?;
            let overview = app.overview(&view_params)?;
            self.ensure_latest(seq)?;
            (Some(counts), Some(overview))
        } else {
            (None, None)
        };
        Ok(LibraryReloadBundle {
            sequence: seq,
            write_revision,
            query: query.clone(),
            page,
            worklists,
            roots,
            counts,
            overview,
        })
    }

    fn load_table_rows(
        &self,
        app: &AppService,
        query: &LibraryQuery,
        seq: u64,
    ) -> Result<LibraryPage, RpcErrorPayload> {
        if query.limit.is_some() {
            return app.query_tracks_table(query);
        }
        let mut batch_query = query.clone();
        batch_query.limit = Some(MAX_TABLE_QUERY_LIMIT);
        batch_query.offset = Some(query.offset.unwrap_or(0));
        let first = app.query_tracks_table(&batch_query)?;
        self.ensure_latest(seq)?;
        let base_offset = batch_query.offset.unwrap_or(0);
        let first_len = i64::try_from(first.rows.len()).unwrap_or(i64::MAX);
        if first.rows.is_empty()
            || first_len >= first.total.saturating_sub(base_offset)
            || first_len < MAX_TABLE_QUERY_LIMIT
        {
            return Ok(first);
        }
        let mut total = first.total;
        let cap =
            usize::try_from(total.saturating_sub(base_offset).clamp(0, 1_000_000)).unwrap_or(0);
        let mut rows = Vec::with_capacity(cap);
        let mut seen = rv_core::i64_set_with_capacity(cap);
        for row in first.rows {
            if seen.insert(row.id) {
                rows.push(row);
            }
        }
        let mut offset = base_offset.saturating_add(i64::try_from(rows.len()).unwrap_or(i64::MAX));
        while i64::try_from(rows.len()).unwrap_or(i64::MAX) < total.saturating_sub(base_offset) {
            self.ensure_latest(seq)?;
            batch_query.offset = Some(offset);
            let page = app.query_tracks_table(&batch_query)?;
            total = page.total;
            if page.rows.is_empty() {
                break;
            }
            let batch_len = i64::try_from(page.rows.len()).unwrap_or(i64::MAX);
            let mut added = false;
            for row in page.rows {
                if seen.insert(row.id) {
                    rows.push(row);
                    added = true;
                }
            }
            offset = offset.saturating_add(batch_len);
            if !added || batch_len < MAX_TABLE_QUERY_LIMIT {
                break;
            }
        }
        Ok(LibraryPage { rows, total })
    }

    fn paste_tracks_inner(
        &self,
        app: &AppService,
        params: &PasteTracksParams,
    ) -> Result<LibraryWriteOutcome<PasteTracksResult>, RpcErrorPayload> {
        let result = rpc(app.repo().paste_worklist_tracks(params))?;
        let revision = if !result.inserted_track_ids.is_empty() || result.removed_from_source > 0 {
            app.library_changed_with_revision(
                LibraryChangeReason::Worklists,
                params.track_ids.clone(),
            )
        } else {
            self.current_write_revision()
        };
        Ok(LibraryWriteOutcome { result, revision })
    }

    fn reorder_tracks_inner(
        &self,
        app: &AppService,
        params: &ReorderWorklistParams,
    ) -> Result<LibraryWriteOutcome<WorklistOrderResult>, RpcErrorPayload> {
        let _guard = InFlightReorderGuard::acquire(
            Arc::clone(&self.in_flight_reorders),
            params.worklist_id,
        )?;
        let result = rpc(app.repo().reorder_worklist(params))?;
        let revision = if !result.repositioned_track_ids.is_empty() {
            app.library_changed_with_revision(
                LibraryChangeReason::Worklists,
                result.repositioned_track_ids.clone(),
            )
        } else {
            self.current_write_revision()
        };
        Ok(LibraryWriteOutcome { result, revision })
    }
}

fn validate_positive_id(name: &str, value: i64) -> Result<(), RpcErrorPayload> {
    if (1..=MAX_SAFE_INTEGER).contains(&value) {
        Ok(())
    } else {
        Err(invalid_argument(format!(
            "{name}: must be a positive integer"
        )))
    }
}

fn validate_table_query(query: &LibraryQuery) -> Result<(), RpcErrorPayload> {
    if let Some(worklist_id) = query.worklist_id {
        validate_positive_id("worklistId", worklist_id)?;
    }
    if let Some(then_by) = &query.then_by
        && then_by.len() > 3
    {
        return Err(invalid_argument("thenBy: must contain at most 3 sorts"));
    }
    if let Some(offset) = query.offset
        && !(0..=MAX_SAFE_INTEGER).contains(&offset)
    {
        return Err(invalid_argument("offset: must be a non-negative integer"));
    }
    if let Some(limit) = query.limit
        && !(1..=MAX_TABLE_QUERY_LIMIT).contains(&limit)
    {
        return Err(invalid_argument(format!(
            "limit: must be an integer from 1 to {MAX_TABLE_QUERY_LIMIT}"
        )));
    }
    validate::validate_library_query_values(query)
}

fn validate_paste_params(params: &PasteTracksParams) -> Result<(), RpcErrorPayload> {
    validate_positive_id("targetWorklistId", params.target_worklist_id)?;
    validate_positive_id("sourceWorklistId", params.source_worklist_id)?;
    if let Some(anchor) = params.insert_after_track_id {
        validate_positive_id("insertAfterTrackId", anchor)?;
    }
    if params
        .track_ids
        .iter()
        .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
    {
        return Err(invalid_argument(
            "trackIds: all track IDs must be positive integers",
        ));
    }
    Ok(())
}

fn validate_reorder_params(params: &ReorderWorklistParams) -> Result<(), RpcErrorPayload> {
    validate_positive_id("worklistId", params.worklist_id)?;
    match &params.reorder {
        rv_core::WorklistReorder::Exact { ordered_track_ids } => {
            if ordered_track_ids
                .iter()
                .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
            {
                return Err(invalid_argument(
                    "orderedTrackIds: all track IDs must be positive integers",
                ));
            }
        }
        rv_core::WorklistReorder::Visible {
            visible,
            next_visible,
        } => {
            if visible.len() != next_visible.len() {
                return Err(invalid_argument(
                    "nextVisible: must match visible selection length",
                ));
            }
            if visible
                .iter()
                .chain(next_visible.iter())
                .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
            {
                return Err(invalid_argument(
                    "visible/nextVisible: all track IDs must be positive integers",
                ));
            }
        }
        rv_core::WorklistReorder::Restore { snapshot } => {
            if snapshot
                .iter()
                .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
            {
                return Err(invalid_argument(
                    "snapshot: all track IDs must be positive integers",
                ));
            }
        }
    }
    Ok(())
}
