//! Lock-free / low-contention invocation telemetry, latency histograms, and SQLite/event gauges.
//!
//! Zero background threads or timers: metrics are updated exclusively inline via `AtomicU64`
//! operations when invocations execute, and snapshotted on demand.

use crate::rpc::RPC_METHODS;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Default slow-call warning threshold in microseconds (50 ms).
pub const DEFAULT_SLOW_CALL_THRESHOLD_US: u64 = 50_000;

/// Maximum number of distinct dynamic operation names tracked before routing to `OVERFLOW_OPERATION_NAME`.
pub const MAX_DYNAMIC_OPERATIONS: usize = 256;

/// Aggregated bucket name used when dynamic operation names exceed `MAX_DYNAMIC_OPERATIONS`.
pub const OVERFLOW_OPERATION_NAME: &str = "__other__";

/// Number of log-linear microsecond latency buckets per operation.
pub const LATENCY_BUCKET_COUNT: usize = 32;

/// Upper inclusive microsecond bounds for each histogram bucket.
pub const LATENCY_BUCKET_BOUNDS_US: [u64; LATENCY_BUCKET_COUNT] = [
    5,
    10,
    20,
    35,
    50,
    75,
    100,
    150,
    200,
    300,
    500,
    750,
    1_000,
    1_500,
    2_000,
    3_000,
    5_000,
    7_500,
    10_000,
    15_000,
    25_000,
    50_000,
    100_000,
    250_000,
    500_000,
    1_000_000,
    2_500_000,
    5_000_000,
    10_000_000,
    30_000_000,
    60_000_000,
    u64::MAX,
];

/// Logical subsystem that produced an invocation metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetricCategory {
    Rpc,
    Service,
    Media,
    Selection,
    DbRepo,
    DbSettings,
}

impl MetricCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rpc => "rpc",
            Self::Service => "service",
            Self::Media => "media",
            Self::Selection => "selection",
            Self::DbRepo => "db-repo",
            Self::DbSettings => "db-settings",
        }
    }
}

macro_rules! define_metric_ops {
    ($( $variant:ident => ($name:literal, $cat:ident) ),* $(,)?) => {
        /// Pre-indexed built-in operations for O(1) zero-lock array lookup on hot paths.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(usize)]
        pub enum MetricOp {
            $( $variant, )*
        }

        impl MetricOp {
            pub const COUNT: usize = [ $( Self::$variant, )* ].len();

            pub const ALL: [Self; Self::COUNT] = [ $( Self::$variant, )* ];

            pub const fn name(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )*
                }
            }

            pub const fn category(self) -> MetricCategory {
                match self {
                    $( Self::$variant => MetricCategory::$cat, )*
                }
            }
        }
    };
}

define_metric_ops! {
    DbQueryTracks => ("db.query_tracks", DbRepo),
    DbUpsertTracks => ("db.upsert_tracks", DbRepo),
    DbGetTracks => ("db.get_tracks", DbRepo),
    DbMarkMissingPaths => ("db.mark_missing_paths", DbRepo),
    DbUnmarkMissingPaths => ("db.unmark_missing_paths", DbRepo),
    DbMarkMissingInRoot => ("db.mark_missing_in_root", DbRepo),
    DbRemoveTracks => ("db.remove_tracks", DbRepo),
    DbManagedTrackPaths => ("db.managed_track_paths", DbRepo),
    DbViewCounts => ("db.view_counts", DbRepo),
    DbOverview => ("db.overview", DbRepo),
    DbListFieldValues => ("db.list_field_values", DbRepo),
    DbListAlbums => ("db.list_albums", DbRepo),
    DbAlbumTracks => ("db.album_tracks", DbRepo),
    DbListArtists => ("db.list_artists", DbRepo),
    DbListWorklists => ("db.list_worklists", DbRepo),
    DbListTrackWorklistIds => ("db.list_track_worklist_ids", DbRepo),
    DbCreateWorklist => ("db.create_worklist", DbRepo),
    DbRenameWorklist => ("db.rename_worklist", DbRepo),
    DbReorderWorklists => ("db.reorder_worklists", DbRepo),
    DbDuplicateWorklist => ("db.duplicate_worklist", DbRepo),
    DbClearWorklist => ("db.clear_worklist", DbRepo),
    DbDeleteWorklist => ("db.delete_worklist", DbRepo),
    DbAddTracksToWorklist => ("db.add_tracks_to_worklist", DbRepo),
    DbMoveTracksBetweenWorklists => ("db.move_tracks_between_worklists", DbRepo),
    DbRemoveTracksFromWorklist => ("db.remove_tracks_from_worklist", DbRepo),
    DbReorderWorklistTracks => ("db.reorder_worklist_tracks", DbRepo),
    DbListLibraryRoots => ("db.list_library_roots", DbRepo),
    DbUpsertLibraryRoot => ("db.upsert_library_root", DbRepo),
    DbUpdateRootLastScan => ("db.update_root_last_scan", DbRepo),
    DbRemoveLibraryRoot => ("db.remove_library_root", DbRepo),
    DbGetSetting => ("db.get_setting", DbRepo),
    DbSetSetting => ("db.set_setting", DbRepo),
    DbDeleteSetting => ("db.delete_setting", DbRepo),
    SettingsGet => ("db.settings_get", DbSettings),
    SettingsSet => ("db.settings_set", DbSettings),
    SettingsReset => ("db.settings_reset", DbSettings),
    SelectionSummary => ("selection.summary", Selection),
    WorklistSelectionSummary => ("selection.worklist_summary", Selection),
    MediaScan => ("media_op.scan", Media),
    MediaImport => ("media_op.import", Media),
    MediaTranscode => ("media_op.transcode", Media),
    MediaForensics => ("media_op.forensics", Media),
    MediaEdit => ("media_op.edit", Media),
    MediaCover => ("media_op.cover", Media),
    MediaBatchEdit => ("media_op.batch_edit", Media),
    MediaUndo => ("media_op.undo", Media),
    ServiceScanRoot => ("service.scan_root", Service),
    ServiceStartAgentStream => ("service.start_agent_stream", Service),
    ServicePlayableInfo => ("service.playable_info", Service),
    ServiceResolveCover => ("service.resolve_cover", Service),
    ServiceResolveAudio => ("service.resolve_audio", Service),
    ServicePlaybackCacheStatus => ("service.playback_cache_status", Service),
    ServicePlaybackCacheClear => ("service.playback_cache_clear", Service),
    DbWorklistTrackIds => ("db.worklist_track_ids", DbRepo),
    DbQueryTrackIds => ("db.query_track_ids", DbRepo),
    DbWorklistMembershipCounts => ("db.worklist_membership_counts", DbRepo),
    DbPasteWorklistTracks => ("db.paste_worklist_tracks", DbRepo),
    DbApplyWorklistOrder => ("db.apply_worklist_order", DbRepo),
}

/// Point-in-time snapshot of one operation's latency & call counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationMetricsSnapshot {
    pub operation: String,
    pub category: MetricCategory,
    pub call_count: u64,
    pub error_count: u64,
    pub slow_count: u64,
    pub total_us: u64,
    pub min_us: u64,
    pub max_us: u64,
    pub mean_us: u64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub bucket_counts: Vec<u64>,
}

/// Point-in-time snapshot of SQLite query, row throughput, and lock contention gauges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteTelemetrySnapshot {
    pub query_count: u64,
    pub write_count: u64,
    pub transaction_count: u64,
    pub rows_read: u64,
    pub rows_written: u64,
    pub lock_acquisitions: u64,
    pub lock_wait_total_us: u64,
    pub lock_wait_max_us: u64,
}

/// Point-in-time snapshot of UI backend event emission & batch coalescing counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBridgeTelemetrySnapshot {
    pub emitted_count: u64,
    pub coalesced_count: u64,
    pub batch_flushes: u64,
}

/// Full point-in-time telemetry snapshot across RPC, service, media, selection, and SQLite layers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub slow_call_threshold_us: u64,
    pub total_invocations: u64,
    pub total_errors: u64,
    pub total_slow_calls: u64,
    /// Only operations with `call_count > 0` are materialized in the map.
    pub operations: BTreeMap<String, OperationMetricsSnapshot>,
    pub sqlite: SqliteTelemetrySnapshot,
    pub events: EventBridgeTelemetrySnapshot,
}

impl TelemetrySnapshot {
    /// Look up metrics for an operation by exact name.
    pub fn operation(&self, name: &str) -> Option<&OperationMetricsSnapshot> {
        self.operations.get(name)
    }

    /// Return up to `limit` operations ordered by `p95_us` descending, then `max_us` descending.
    pub fn slowest_operations(&self, limit: usize) -> Vec<&OperationMetricsSnapshot> {
        let mut ops: Vec<&OperationMetricsSnapshot> = self.operations.values().collect();
        ops.sort_by(|left, right| {
            right
                .p95_us
                .cmp(&left.p95_us)
                .then_with(|| right.max_us.cmp(&left.max_us))
                .then_with(|| left.operation.cmp(&right.operation))
        });
        ops.truncate(limit);
        ops
    }

    /// Render a deterministic diagnostic table suitable for logs, CLI output, and diagnostics bundles.
    pub fn format_report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "Telemetry Summary: calls={} errors={} slow={} (threshold={}us)",
            self.total_invocations,
            self.total_errors,
            self.total_slow_calls,
            self.slow_call_threshold_us
        );
        let _ = writeln!(
            out,
            "SQLite: queries={} writes={} txns={} rows_read={} rows_written={} locks={} lock_wait_max={}us",
            self.sqlite.query_count,
            self.sqlite.write_count,
            self.sqlite.transaction_count,
            self.sqlite.rows_read,
            self.sqlite.rows_written,
            self.sqlite.lock_acquisitions,
            self.sqlite.lock_wait_max_us,
        );
        let _ = writeln!(
            out,
            "Events: emitted={} coalesced={} batch_flushes={}",
            self.events.emitted_count, self.events.coalesced_count, self.events.batch_flushes,
        );
        for op in self.operations.values() {
            let _ = writeln!(
                out,
                "  [{cat}] {name}: calls={calls} errs={errs} slow={slow} min={min}us p50={p50}us p95={p95}us p99={p99}us max={max}us total={total}us",
                cat = op.category.as_str(),
                name = op.operation,
                calls = op.call_count,
                errs = op.error_count,
                slow = op.slow_count,
                min = op.min_us,
                p50 = op.p50_us,
                p95 = op.p95_us,
                p99 = op.p99_us,
                max = op.max_us,
                total = op.total_us,
            );
        }
        out
    }
}

/// Callback invoked synchronously when an operation's latency meets or exceeds `slow_call_threshold_us`.
/// Arguments: `(operation_name, category, elapsed_us, threshold_us, is_error)`.
pub type SlowCallHook = dyn Fn(&str, MetricCategory, u64, u64, bool) + Send + Sync;

struct OperationSlot {
    name: String,
    category: MetricCategory,
    call_count: AtomicU64,
    error_count: AtomicU64,
    slow_count: AtomicU64,
    total_us: AtomicU64,
    min_us: AtomicU64,
    max_us: AtomicU64,
    buckets: [AtomicU64; LATENCY_BUCKET_COUNT],
}

impl OperationSlot {
    fn new(name: impl Into<String>, category: MetricCategory) -> Self {
        Self {
            name: name.into(),
            category,
            call_count: AtomicU64::new(0),
            error_count: AtomicU64::new(0),
            slow_count: AtomicU64::new(0),
            total_us: AtomicU64::new(0),
            min_us: AtomicU64::new(u64::MAX),
            max_us: AtomicU64::new(0),
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    #[inline]
    fn record(
        &self,
        elapsed_us: u64,
        is_error: bool,
        slow_threshold_us: u64,
        slow_hook: Option<&SlowCallHook>,
    ) {
        self.call_count.fetch_add(1, Ordering::Relaxed);
        if is_error {
            self.error_count.fetch_add(1, Ordering::Relaxed);
        }
        self.total_us.fetch_add(elapsed_us, Ordering::Relaxed);
        self.min_us.fetch_min(elapsed_us, Ordering::Relaxed);
        self.max_us.fetch_max(elapsed_us, Ordering::Relaxed);
        let bucket_idx = LATENCY_BUCKET_BOUNDS_US
            .partition_point(|&bound| bound < elapsed_us)
            .min(LATENCY_BUCKET_COUNT - 1);
        self.buckets[bucket_idx].fetch_add(1, Ordering::Relaxed);

        if slow_threshold_us > 0 && elapsed_us >= slow_threshold_us {
            self.slow_count.fetch_add(1, Ordering::Relaxed);
            if let Some(hook) = slow_hook {
                hook(
                    &self.name,
                    self.category,
                    elapsed_us,
                    slow_threshold_us,
                    is_error,
                );
            }
        }
    }

    fn reset(&self) {
        self.call_count.store(0, Ordering::Relaxed);
        self.error_count.store(0, Ordering::Relaxed);
        self.slow_count.store(0, Ordering::Relaxed);
        self.total_us.store(0, Ordering::Relaxed);
        self.min_us.store(u64::MAX, Ordering::Relaxed);
        self.max_us.store(0, Ordering::Relaxed);
        for bucket in &self.buckets {
            bucket.store(0, Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> Option<OperationMetricsSnapshot> {
        let call_count = self.call_count.load(Ordering::Relaxed);
        if call_count == 0 {
            return None;
        }
        let error_count = self.error_count.load(Ordering::Relaxed);
        let slow_count = self.slow_count.load(Ordering::Relaxed);
        let total_us = self.total_us.load(Ordering::Relaxed);
        let raw_min = self.min_us.load(Ordering::Relaxed);
        let max_us = self.max_us.load(Ordering::Relaxed);
        let min_us = if raw_min == u64::MAX {
            0
        } else {
            raw_min.min(max_us)
        };
        let mean_us = total_us / call_count;
        let bucket_counts: Vec<u64> = self
            .buckets
            .iter()
            .map(|b| b.load(Ordering::Relaxed))
            .collect();
        let bucket_sum: u64 = bucket_counts.iter().sum();
        let sample_count = bucket_sum.max(1);
        let (p50_us, p95_us, p99_us) = if call_count == 1 {
            let exact = total_us.clamp(min_us, max_us);
            (exact, exact, exact)
        } else {
            let p50 = estimate_percentile_us(&bucket_counts, sample_count, 50, min_us, max_us);
            let p95 =
                estimate_percentile_us(&bucket_counts, sample_count, 95, min_us, max_us).max(p50);
            let p99 =
                estimate_percentile_us(&bucket_counts, sample_count, 99, min_us, max_us).max(p95);
            (p50, p95, p99)
        };

        Some(OperationMetricsSnapshot {
            operation: self.name.clone(),
            category: self.category,
            call_count,
            error_count,
            slow_count,
            total_us,
            min_us,
            max_us,
            mean_us,
            p50_us,
            p95_us,
            p99_us,
            bucket_counts,
        })
    }
}

fn estimate_percentile_us(
    bucket_counts: &[u64],
    total: u64,
    percentile: u64,
    min_us: u64,
    max_us: u64,
) -> u64 {
    let target_rank = total
        .saturating_mul(percentile)
        .div_ceil(100)
        .clamp(1, total);
    let mut cumulative = 0_u64;
    for (idx, &count) in bucket_counts.iter().enumerate() {
        if count == 0 {
            continue;
        }
        let prev_cum = cumulative;
        cumulative = cumulative.saturating_add(count);
        if cumulative >= target_rank {
            let low = if idx == 0 {
                0
            } else {
                LATENCY_BUCKET_BOUNDS_US[idx - 1]
            };
            let high = if idx + 1 == LATENCY_BUCKET_COUNT {
                max_us.max(low)
            } else {
                LATENCY_BUCKET_BOUNDS_US[idx]
            };
            let span = high.saturating_sub(low);
            let offset_in_bucket = target_rank.saturating_sub(prev_cum);
            let interpolated =
                low.saturating_add(span.saturating_mul(offset_in_bucket) / count.max(1));
            return interpolated.clamp(min_us, max_us);
        }
    }
    max_us
}

macro_rules! atomic_gauges {
    ($name:ident => $snap:ident { $($field:ident),+ $(,)? }) => {
        #[derive(Default)]
        struct $name { $($field: AtomicU64,)+ }
        impl $name {
            fn reset(&self) { $(self.$field.store(0, Ordering::Relaxed);)+ }
            fn snapshot(&self) -> $snap {
                $snap { $($field: self.$field.load(Ordering::Relaxed),)+ }
            }
        }
    };
}

atomic_gauges!(SqliteGauges => SqliteTelemetrySnapshot {
    query_count, write_count, transaction_count, rows_read, rows_written,
    lock_acquisitions, lock_wait_total_us, lock_wait_max_us,
});
atomic_gauges!(EventBridgeGauges => EventBridgeTelemetrySnapshot {
    emitted_count, coalesced_count, batch_flushes,
});

/// Shared lock-free / low-contention metrics registry across `rv-db` and `rv-app`.
pub struct InvocationMetricsRegistry {
    slow_call_threshold_us: AtomicU64,
    slow_call_hook: RwLock<Option<std::sync::Arc<SlowCallHook>>>,
    /// `[0..MetricOp::COUNT]` are built-in `MetricOp`s; `[MetricOp::COUNT..]` are all `RPC_METHODS`.
    static_slots: Box<[OperationSlot]>,
    rpc_index: HashMap<&'static str, usize>,
    dynamic_slots: RwLock<HashMap<String, std::sync::Arc<OperationSlot>>>,
    overflow_slot: std::sync::Arc<OperationSlot>,
    sqlite: SqliteGauges,
    events: EventBridgeGauges,
}

impl std::fmt::Debug for InvocationMetricsRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvocationMetricsRegistry")
            .field(
                "slow_call_threshold_us",
                &self.slow_call_threshold_us.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

impl Default for InvocationMetricsRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl InvocationMetricsRegistry {
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(MetricOp::COUNT + RPC_METHODS.len());
        for op in MetricOp::ALL {
            debug_assert_eq!(slots.len(), op as usize);
            slots.push(OperationSlot::new(op.name(), op.category()));
        }
        let mut rpc_index = HashMap::with_capacity(RPC_METHODS.len());
        for &method in RPC_METHODS {
            let idx = slots.len();
            slots.push(OperationSlot::new(method, MetricCategory::Rpc));
            rpc_index.insert(method, idx);
        }
        Self {
            slow_call_threshold_us: AtomicU64::new(DEFAULT_SLOW_CALL_THRESHOLD_US),
            slow_call_hook: RwLock::new(None),
            static_slots: slots.into_boxed_slice(),
            rpc_index,
            dynamic_slots: RwLock::new(HashMap::new()),
            overflow_slot: std::sync::Arc::new(OperationSlot::new(
                OVERFLOW_OPERATION_NAME,
                MetricCategory::Rpc,
            )),
            sqlite: SqliteGauges::default(),
            events: EventBridgeGauges::default(),
        }
    }

    /// Current slow-call warning threshold in microseconds (`0` disables slow-call warnings).
    pub fn slow_call_threshold_us(&self) -> u64 {
        self.slow_call_threshold_us.load(Ordering::Relaxed)
    }

    /// Configure the slow-call warning threshold (`Duration::ZERO` disables warnings).
    pub fn set_slow_call_threshold(&self, threshold: Duration) {
        let us = u64::try_from(threshold.as_micros()).unwrap_or(u64::MAX);
        self.slow_call_threshold_us.store(us, Ordering::Relaxed);
    }

    /// Install or clear a slow-call observer hook (invoked ONLY when `elapsed_us >= threshold_us`).
    pub fn set_slow_call_hook(&self, hook: Option<std::sync::Arc<SlowCallHook>>) {
        let mut slot = self
            .slow_call_hook
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        *slot = hook;
    }

    /// Install a default slow-call observer hook only when none is currently configured.
    pub fn set_default_slow_call_hook(&self, hook: std::sync::Arc<SlowCallHook>) {
        let mut slot = self
            .slow_call_hook
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if slot.is_none() {
            *slot = Some(hook);
        }
    }

    #[inline]
    fn record_slot(&self, slot: &OperationSlot, elapsed_us: u64, is_error: bool) {
        let threshold = self.slow_call_threshold_us.load(Ordering::Relaxed);
        if threshold > 0 && elapsed_us >= threshold {
            let hook = self
                .slow_call_hook
                .read()
                .ok()
                .and_then(|guard| guard.clone());
            slot.record(elapsed_us, is_error, threshold, hook.as_deref());
        } else {
            slot.record(elapsed_us, is_error, 0, None);
        }
    }

    /// Begin timing a known built-in operation (zero locks, zero allocations).
    #[inline]
    pub fn begin_op(&self, op: MetricOp) -> InvocationSpan<'_> {
        InvocationSpan {
            registry: self,
            target: SpanTarget::Static(op as usize),
            started_at: Instant::now(),
            finished: false,
        }
    }

    /// Begin timing an RPC method invocation (zero locks for all known `RPC_METHODS`).
    #[inline]
    pub fn begin_rpc(&self, method: &str) -> InvocationSpan<'_> {
        if let Some(&idx) = self.rpc_index.get(method) {
            InvocationSpan {
                registry: self,
                target: SpanTarget::Static(idx),
                started_at: Instant::now(),
                finished: false,
            }
        } else {
            self.begin_dynamic(method, MetricCategory::Rpc)
        }
    }

    /// Begin timing a custom / dynamic operation name.
    pub fn begin_dynamic(&self, name: &str, category: MetricCategory) -> InvocationSpan<'_> {
        let slot = self.get_or_create_dynamic(name, category);
        InvocationSpan {
            registry: self,
            target: SpanTarget::Dynamic(slot),
            started_at: Instant::now(),
            finished: false,
        }
    }

    /// Observe a synchronous `Result`-returning closure for a built-in `MetricOp`.
    #[inline]
    pub fn observe_op<T, E>(&self, op: MetricOp, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let span = self.begin_op(op);
        let res = f();
        span.finish_result(&res);
        res
    }

    /// Directly record a completed duration for a built-in `MetricOp`.
    #[inline]
    pub fn record_op(&self, op: MetricOp, elapsed: Duration, is_error: bool) {
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.record_slot(&self.static_slots[op as usize], us, is_error);
    }

    /// Directly record a completed duration for a named operation.
    pub fn record_named(
        &self,
        name: &str,
        category: MetricCategory,
        elapsed: Duration,
        is_error: bool,
    ) {
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        if category == MetricCategory::Rpc
            && let Some(&idx) = self.rpc_index.get(name)
        {
            self.record_slot(&self.static_slots[idx], us, is_error);
            return;
        }
        let slot = self.get_or_create_dynamic(name, category);
        self.record_slot(&slot, us, is_error);
    }

    #[inline]
    pub fn record_db_lock(&self, wait_us: u64) {
        self.sqlite
            .lock_acquisitions
            .fetch_add(1, Ordering::Relaxed);
        if wait_us > 0 {
            self.sqlite
                .lock_wait_total_us
                .fetch_add(wait_us, Ordering::Relaxed);
            self.sqlite
                .lock_wait_max_us
                .fetch_max(wait_us, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn record_db_query(&self, rows_read: usize) {
        self.sqlite.query_count.fetch_add(1, Ordering::Relaxed);
        if rows_read > 0 {
            self.sqlite
                .rows_read
                .fetch_add(rows_read as u64, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn record_db_write(&self, rows_written: usize) {
        self.sqlite.write_count.fetch_add(1, Ordering::Relaxed);
        if rows_written > 0 {
            self.sqlite
                .rows_written
                .fetch_add(rows_written as u64, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn record_db_transaction(&self) {
        self.sqlite
            .transaction_count
            .fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_event_emitted(&self, count: u64) {
        self.events
            .emitted_count
            .fetch_add(count, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_event_coalesced(&self, count: u64) {
        self.events
            .coalesced_count
            .fetch_add(count, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_event_batch_flush(&self) {
        self.events.batch_flushes.fetch_add(1, Ordering::Relaxed);
    }

    /// Reset all counters and histograms back to zero and prune dynamic operation entries.
    pub fn reset(&self) {
        for slot in &*self.static_slots {
            slot.reset();
        }
        if let Ok(mut dynamic) = self.dynamic_slots.write() {
            dynamic.clear();
        }
        self.overflow_slot.reset();
        self.sqlite.reset();
        self.events.reset();
    }

    /// Capture an atomic-consistent point-in-time snapshot of all recorded metrics.
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let mut operations = BTreeMap::new();
        let (mut total_invocations, mut total_errors, mut total_slow_calls) = (0_u64, 0_u64, 0_u64);
        let mut collect = |slot: &OperationSlot| {
            if let Some(snap) = slot.snapshot() {
                total_invocations = total_invocations.saturating_add(snap.call_count);
                total_errors = total_errors.saturating_add(snap.error_count);
                total_slow_calls = total_slow_calls.saturating_add(snap.slow_count);
                operations.insert(snap.operation.clone(), snap);
            }
        };
        for slot in &*self.static_slots {
            collect(slot);
        }
        if let Ok(dynamic) = self.dynamic_slots.read() {
            for slot in dynamic.values() {
                collect(slot);
            }
        }
        collect(&self.overflow_slot);

        TelemetrySnapshot {
            slow_call_threshold_us: self.slow_call_threshold_us.load(Ordering::Relaxed),
            total_invocations,
            total_errors,
            total_slow_calls,
            operations,
            sqlite: self.sqlite.snapshot(),
            events: self.events.snapshot(),
        }
    }

    fn get_or_create_dynamic(
        &self,
        name: &str,
        category: MetricCategory,
    ) -> std::sync::Arc<OperationSlot> {
        if name == OVERFLOW_OPERATION_NAME {
            return std::sync::Arc::clone(&self.overflow_slot);
        }
        if let Ok(read) = self.dynamic_slots.read() {
            if let Some(existing) = read.get(name) {
                return std::sync::Arc::clone(existing);
            }
            if read.len() >= MAX_DYNAMIC_OPERATIONS {
                return std::sync::Arc::clone(&self.overflow_slot);
            }
        }
        let mut write = self
            .dynamic_slots
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(existing) = write.get(name) {
            return std::sync::Arc::clone(existing);
        }
        if write.len() >= MAX_DYNAMIC_OPERATIONS {
            return std::sync::Arc::clone(&self.overflow_slot);
        }
        let created = std::sync::Arc::new(OperationSlot::new(name, category));
        write.insert(name.to_owned(), std::sync::Arc::clone(&created));
        created
    }
}

enum SpanTarget {
    Static(usize),
    Dynamic(std::sync::Arc<OperationSlot>),
}

/// RAII invocation timing guard. Records latency on explicit `finish_*` or if dropped mid-flight.
pub struct InvocationSpan<'a> {
    registry: &'a InvocationMetricsRegistry,
    target: SpanTarget,
    started_at: Instant,
    finished: bool,
}

impl std::fmt::Debug for InvocationSpan<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InvocationSpan")
            .field("started_at", &self.started_at)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl InvocationSpan<'_> {
    #[inline]
    pub fn finish_ok(mut self) {
        self.record_inner(false);
        self.finished = true;
    }

    #[inline]
    pub fn finish_err(mut self) {
        self.record_inner(true);
        self.finished = true;
    }

    #[inline]
    pub fn finish_result<T, E>(mut self, result: &Result<T, E>) {
        self.record_inner(result.is_err());
        self.finished = true;
    }

    #[inline]
    fn record_inner(&self, is_error: bool) {
        let elapsed_us = u64::try_from(self.started_at.elapsed().as_micros()).unwrap_or(u64::MAX);
        match &self.target {
            SpanTarget::Static(idx) => {
                self.registry
                    .record_slot(&self.registry.static_slots[*idx], elapsed_us, is_error);
            }
            SpanTarget::Dynamic(slot) => {
                self.registry.record_slot(slot, elapsed_us, is_error);
            }
        }
    }
}

impl Drop for InvocationSpan<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.record_inner(false);
            self.finished = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_ops_exclude_removed_organize_and_rebind_ops() {
        assert_eq!(MetricOp::COUNT, 58);
        let names: Vec<_> = MetricOp::ALL.iter().map(|op| op.name()).collect();
        for gone in [
            "db.find_worklist_duplicates",
            "media_op.organize",
            "db.rebind_track_path",
        ] {
            assert!(!names.contains(&gone), "{gone} must be gone");
        }
    }

    #[test]
    fn histogram_percentiles_errors_and_reset_are_deterministic() {
        let registry = InvocationMetricsRegistry::new();
        registry.set_slow_call_threshold(Duration::from_millis(10));

        // Record 100 samples: 90 fast (25us..40us), 5 medium (1_200us), 5 slow errors (20_000us)
        for _ in 0..90 {
            registry.record_op(MetricOp::DbQueryTracks, Duration::from_micros(30), false);
        }
        for _ in 0..5 {
            registry.record_op(MetricOp::DbQueryTracks, Duration::from_micros(1_200), false);
        }
        for _ in 0..5 {
            registry.record_op(MetricOp::DbQueryTracks, Duration::from_micros(20_000), true);
        }

        registry.record_db_lock(12);
        registry.record_db_query(500);
        registry.record_db_write(100);
        registry.record_db_transaction();
        registry.record_event_emitted(3);
        registry.record_event_coalesced(7);
        registry.record_event_batch_flush();

        {
            let rpc_span = registry.begin_rpc("library.query");
            rpc_span.finish_ok();
        }
        {
            let dyn_span = registry.begin_rpc("unknown.method");
            dyn_span.finish_err();
        }

        let snap = registry.snapshot();
        assert_eq!(snap.total_invocations, 102);
        assert_eq!(snap.total_errors, 6);
        assert_eq!(snap.total_slow_calls, 5);
        assert_eq!(snap.sqlite.query_count, 1);
        assert_eq!(snap.sqlite.rows_read, 500);
        assert_eq!(snap.sqlite.write_count, 1);
        assert_eq!(snap.sqlite.rows_written, 100);
        assert_eq!(snap.sqlite.transaction_count, 1);
        assert_eq!(snap.sqlite.lock_acquisitions, 1);
        assert_eq!(snap.sqlite.lock_wait_max_us, 12);
        assert_eq!(snap.events.emitted_count, 3);
        assert_eq!(snap.events.coalesced_count, 7);
        assert_eq!(snap.events.batch_flushes, 1);

        let db_op = snap.operation("db.query_tracks").expect("db.query_tracks");
        assert_eq!(db_op.call_count, 100);
        assert_eq!(db_op.error_count, 5);
        assert_eq!(db_op.slow_count, 5);
        assert_eq!(db_op.min_us, 30);
        assert_eq!(db_op.max_us, 20_000);
        assert!(
            db_op.p50_us >= 30 && db_op.p50_us <= 35,
            "p50={}",
            db_op.p50_us
        );
        assert!(
            db_op.p95_us >= 1_000 && db_op.p95_us <= 1_500,
            "p95={}",
            db_op.p95_us
        );
        assert!(
            db_op.p99_us >= 15_000 && db_op.p99_us <= 25_000,
            "p99={}",
            db_op.p99_us
        );
        assert!(db_op.min_us <= db_op.p50_us);
        assert!(db_op.p50_us <= db_op.p95_us);
        assert!(db_op.p95_us <= db_op.p99_us);
        assert!(db_op.p99_us <= db_op.max_us);

        let slowest = snap.slowest_operations(2);
        assert_eq!(slowest[0].operation, "db.query_tracks");
        assert!(snap.format_report().contains("db.query_tracks"));

        registry.reset();
        let cleared = registry.snapshot();
        assert_eq!(cleared.total_invocations, 0);
        assert!(cleared.operations.is_empty());
        assert_eq!(cleared.sqlite.query_count, 0);
    }

    #[test]
    fn dynamic_slots_are_bounded_with_overflow_bucket_and_pruned_on_reset() {
        let registry = InvocationMetricsRegistry::new();
        for idx in 0..(MAX_DYNAMIC_OPERATIONS + 100) {
            let name = format!("custom.op.{idx}");
            registry.record_named(&name, MetricCategory::Rpc, Duration::from_micros(25), true);
        }
        let snap = registry.snapshot();
        assert_eq!(
            snap.total_invocations,
            (MAX_DYNAMIC_OPERATIONS + 100) as u64
        );
        assert_eq!(snap.total_errors, (MAX_DYNAMIC_OPERATIONS + 100) as u64);
        // Exactly MAX_DYNAMIC_OPERATIONS distinct dynamic keys + 1 "__other__" overflow bucket
        assert_eq!(snap.operations.len(), MAX_DYNAMIC_OPERATIONS + 1);
        let overflow = snap
            .operation(OVERFLOW_OPERATION_NAME)
            .expect("overflow bucket");
        assert_eq!(overflow.call_count, 100);
        assert_eq!(overflow.error_count, 100);

        // Prune dynamic slots on reset and confirm new dynamic names can register again
        registry.reset();
        assert_eq!(registry.dynamic_slots.read().unwrap().len(), 0);
        registry.record_named(
            "fresh.after.reset",
            MetricCategory::Rpc,
            Duration::from_micros(10),
            false,
        );
        let after = registry.snapshot();
        assert_eq!(after.operations.len(), 1);
        assert!(after.operation("fresh.after.reset").is_some());
        assert!(after.operation(OVERFLOW_OPERATION_NAME).is_none());
    }
}
