//! App-global sequential background audio forensics queue independent of any mounted UI tab.
//!
//! Strictly on-demand: folder scans and path imports never auto-enqueue forensics analysis.
//! Sidecar-only formats report clear FFmpeg-required feedback when `ffmpeg` is absent.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rv_audio::AudioPlayer;
use rv_core::{
    BackendEvent, ForensicsQueueChangedPayload, InvocationMetricsRegistry, MetricOp, RpcErrorCode,
    RpcErrorPayload, TrackForensicsReport, dedup_ids,
};
use rv_db::{LibraryDatabase, SettingsService};
use rv_media::{ForensicsBatchRequest, run_forensics_batch};

use crate::error::invalid_argument;
use crate::shell::QuitGuard;
use crate::validate::MAX_SAFE_INTEGER;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Returns `true` when a [`TrackForensicsReport`] failed because an external `ffmpeg` binary is required.
pub fn is_ffmpeg_required_forensics_report(report: &TrackForensicsReport) -> bool {
    report
        .decode_error
        .as_deref()
        .is_some_and(|err| err.to_ascii_lowercase().contains("ffmpeg"))
        || serde_json::to_string(&report.reasons)
            .is_ok_and(|reasons| reasons.to_ascii_lowercase().contains("ffmpeg"))
}

/// Execution lifecycle state of a queued audio forensics job.
#[derive(Debug, Clone)]
pub enum ForensicsJobPhase {
    Queued,
    Running {
        processed: usize,
        total: usize,
        cached_hits: usize,
        failed: usize,
        current_path: Option<String>,
    },
    Completed(Arc<Vec<TrackForensicsReport>>),
    Cancelled,
    Failed(String),
}

impl ForensicsJobPhase {
    fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }

    fn is_finished(&self) -> bool {
        !self.is_active()
    }
}

/// Immutable snapshot view of a job in the [`crate::AppService`] forensics queue.
#[derive(Debug, Clone)]
pub struct ForensicsJobRecord {
    pub job_id: u64,
    pub track_ids: Vec<i64>,
    pub force_reanalyze: bool,
    pub is_auto_import: bool,
    pub phase: ForensicsJobPhase,
}

impl ForensicsJobRecord {
    /// Track IDs in a completed job whose analysis requires an external `ffmpeg` binary.
    pub fn ffmpeg_required_track_ids(&self) -> Vec<i64> {
        match &self.phase {
            ForensicsJobPhase::Completed(reports) => reports
                .iter()
                .filter(|report| is_ffmpeg_required_forensics_report(report))
                .map(|report| report.track_id)
                .collect(),
            _ => Vec::new(),
        }
    }
}

struct StoredJob {
    record: ForensicsJobRecord,
    concurrency: Option<usize>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct QueueState {
    next_job_id: u64,
    jobs: Vec<StoredJob>,
    pending_order: VecDeque<u64>,
    worker_running: bool,
    disposed: bool,
}

impl QueueState {
    fn active_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| job.record.phase.is_active())
            .count()
    }

    fn find_job_mut(&mut self, job_id: u64) -> Option<&mut StoredJob> {
        self.jobs.iter_mut().find(|job| job.record.job_id == job_id)
    }
}

enum WorkerHandle {
    Tokio(tokio::task::JoinHandle<()>),
    Thread(std::thread::JoinHandle<()>),
}

pub(crate) type SidecarOverrides = (Option<Option<PathBuf>>, Option<Option<PathBuf>>);
type SidecarOverridesFn = Arc<dyn Fn() -> SidecarOverrides + Send + Sync>;

struct QueueInner {
    db: LibraryDatabase,
    telemetry: Arc<InvocationMetricsRegistry>,
    emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    quit_guard: QuitGuard,
    player: AudioPlayer,
    sidecar_overrides: SidecarOverridesFn,
    state: Mutex<QueueState>,
    worker_handle: Mutex<Option<WorkerHandle>>,
}

impl QueueInner {
    fn sync_quit_guard(&self, active_count: usize) {
        self.quit_guard.set_forensics_active_count(active_count);
    }

    fn emit_changed(&self) {
        (self.emit)(BackendEvent::ForensicsQueueChanged(
            ForensicsQueueChangedPayload {},
        ));
    }
}

/// App-global sequential background forensics audit queue service.
#[derive(Clone)]
pub(crate) struct ForensicsQueueService {
    inner: Arc<QueueInner>,
}

impl std::fmt::Debug for ForensicsQueueService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ForensicsQueueService")
            .field("jobs", &self.jobs_snapshot().len())
            .finish_non_exhaustive()
    }
}

impl ForensicsQueueService {
    pub(crate) fn new(
        db: LibraryDatabase,
        telemetry: Arc<InvocationMetricsRegistry>,
        emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
        quit_guard: QuitGuard,
        player: AudioPlayer,
        sidecar_overrides: SidecarOverridesFn,
    ) -> Self {
        Self {
            inner: Arc::new(QueueInner {
                db,
                telemetry,
                emit,
                quit_guard,
                player,
                sidecar_overrides,
                state: Mutex::new(QueueState::default()),
                worker_handle: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn enqueue(
        &self,
        track_ids: Vec<i64>,
        force_reanalyze: bool,
        concurrency: Option<usize>,
    ) -> Result<u64, RpcErrorPayload> {
        validate_track_ids(&track_ids)?;
        let track_ids = dedup_ids(&track_ids);
        if track_ids.is_empty() {
            return Err(invalid_argument("trackIds: must not be empty"));
        }

        let job_id = {
            let mut state = lock(&self.inner.state);
            if state.disposed {
                return Err(RpcErrorPayload::new(
                    RpcErrorCode::Cancelled,
                    "Application is shutting down",
                    None,
                ));
            }
            state.next_job_id = state.next_job_id.wrapping_add(1).max(1);
            let job_id = state.next_job_id;
            state.jobs.push(StoredJob {
                record: ForensicsJobRecord {
                    job_id,
                    track_ids,
                    force_reanalyze,
                    is_auto_import: false,
                    phase: ForensicsJobPhase::Queued,
                },
                concurrency,
                cancel: Arc::new(AtomicBool::new(false)),
            });
            state.pending_order.push_back(job_id);
            if !state.worker_running {
                if let Err(err) = self.spawn_worker_locked(&mut state) {
                    if let Some(last) = state.jobs.last()
                        && last.record.job_id == job_id
                    {
                        state.jobs.pop();
                    }
                    state.pending_order.retain(|&id| id != job_id);
                    self.inner.sync_quit_guard(state.active_count());
                    return Err(err);
                }
                state.worker_running = true;
            }
            self.inner.sync_quit_guard(state.active_count());
            job_id
        };

        self.inner.emit_changed();
        Ok(job_id)
    }

    pub(crate) fn jobs_snapshot(&self) -> Vec<ForensicsJobRecord> {
        lock(&self.inner.state)
            .jobs
            .iter()
            .map(|job| job.record.clone())
            .collect()
    }

    pub(crate) fn cancel(&self, job_id: u64) -> bool {
        enum CancelEffect {
            None,
            QueuedCancelled,
            RunningSignalled,
        }

        let effect = {
            let mut state = lock(&self.inner.state);
            let Some(job) = state.find_job_mut(job_id) else {
                return false;
            };
            match &job.record.phase {
                ForensicsJobPhase::Queued => {
                    job.cancel.store(true, Ordering::SeqCst);
                    job.record.phase = ForensicsJobPhase::Cancelled;
                    self.inner.sync_quit_guard(state.active_count());
                    CancelEffect::QueuedCancelled
                }
                ForensicsJobPhase::Running { .. } => {
                    job.cancel.store(true, Ordering::SeqCst);
                    CancelEffect::RunningSignalled
                }
                ForensicsJobPhase::Completed(_)
                | ForensicsJobPhase::Cancelled
                | ForensicsJobPhase::Failed(_) => CancelEffect::None,
            }
        };

        match effect {
            CancelEffect::None => false,
            CancelEffect::QueuedCancelled => {
                self.inner.emit_changed();
                true
            }
            CancelEffect::RunningSignalled => true,
        }
    }

    pub(crate) fn clear_finished(&self) {
        let removed = {
            let mut state = lock(&self.inner.state);
            let before = state.jobs.len();
            state.jobs.retain(|job| !job.record.phase.is_finished());
            before != state.jobs.len()
        };
        if removed {
            self.inner.emit_changed();
        }
    }

    pub(crate) async fn dispose(&self) {
        let (changed, handle) = {
            let mut state = lock(&self.inner.state);
            state.disposed = true;
            state.pending_order.clear();
            let mut changed = false;
            for job in &mut state.jobs {
                if job.record.phase.is_active() {
                    job.cancel.store(true, Ordering::SeqCst);
                    if matches!(job.record.phase, ForensicsJobPhase::Queued) {
                        job.record.phase = ForensicsJobPhase::Cancelled;
                        changed = true;
                    }
                }
            }
            self.inner.sync_quit_guard(state.active_count());
            let handle = lock(&self.inner.worker_handle).take();
            (changed, handle)
        };
        if changed {
            self.inner.emit_changed();
        }

        if let Some(handle) = handle {
            match handle {
                WorkerHandle::Tokio(mut join) => {
                    if tokio::time::timeout(std::time::Duration::from_secs(5), &mut join)
                        .await
                        .is_err()
                    {
                        join.abort();
                    }
                }
                WorkerHandle::Thread(join) => {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = join.join();
                    })
                    .await;
                }
            }
        }
        let mut state = lock(&self.inner.state);
        self.inner.sync_quit_guard(state.active_count());
        state.worker_running = false;
    }

    fn spawn_worker_locked(&self, _state: &mut QueueState) -> Result<(), RpcErrorPayload> {
        let inner = Arc::clone(&self.inner);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let join = runtime.spawn(run_worker_loop(inner));
            *lock(&self.inner.worker_handle) = Some(WorkerHandle::Tokio(join));
            return Ok(());
        }
        let thread_inner = Arc::clone(&self.inner);
        let thread_join = std::thread::Builder::new()
            .name("rv-forensics-queue".into())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(run_worker_loop(thread_inner));
                }
            })
            .map_err(|error| {
                crate::error::internal_error(format!(
                    "Failed to spawn forensics queue worker: {error}"
                ))
            })?;
        *lock(&self.inner.worker_handle) = Some(WorkerHandle::Thread(thread_join));
        Ok(())
    }
}

impl Drop for ForensicsQueueService {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) > 2 {
            return;
        }
        let mut state = lock(&self.inner.state);
        state.disposed = true;
        state.pending_order.clear();
        for job in &mut state.jobs {
            if job.record.phase.is_active() {
                job.cancel.store(true, Ordering::SeqCst);
            }
        }
    }
}

struct NextJob {
    job_id: u64,
    track_ids: Vec<i64>,
    force_reanalyze: bool,
    concurrency: Option<usize>,
    cancel: Arc<AtomicBool>,
}

async fn run_worker_loop(inner: Arc<QueueInner>) {
    loop {
        let next = dequeue_or_finish(&inner);
        let Some(job) = next else {
            break;
        };

        inner.emit_changed();

        let outcome = execute_job(&inner, &job).await;
        if let Ok(reports) = &outcome
            && let Some(active_track_id) = inner.player.state().track_id
            && let Some(active_report) = reports.iter().find(|r| r.track_id == active_track_id)
        {
            inner
                .player
                .set_track_r128_lufs(active_track_id, active_report.integrated_lufs);
        }
        finish_job(&inner, job.job_id, &job.cancel, outcome);
        inner.emit_changed();
    }
}

fn dequeue_or_finish(inner: &QueueInner) -> Option<NextJob> {
    let mut state = lock(&inner.state);
    while let Some(job_id) = state.pending_order.pop_front() {
        let disposed = state.disposed;
        let Some(job) = state.find_job_mut(job_id) else {
            continue;
        };
        if disposed || job.cancel.load(Ordering::SeqCst) {
            if matches!(job.record.phase, ForensicsJobPhase::Queued) {
                job.record.phase = ForensicsJobPhase::Cancelled;
            }
            continue;
        }
        if !matches!(job.record.phase, ForensicsJobPhase::Queued) {
            continue;
        }
        let total = job.record.track_ids.len();
        job.record.phase = ForensicsJobPhase::Running {
            processed: 0,
            total,
            cached_hits: 0,
            failed: 0,
            current_path: None,
        };
        let next = NextJob {
            job_id: job.record.job_id,
            track_ids: job.record.track_ids.clone(),
            force_reanalyze: job.record.force_reanalyze,
            concurrency: job.concurrency,
            cancel: Arc::clone(&job.cancel),
        };
        inner.sync_quit_guard(state.active_count());
        return Some(next);
    }
    state.worker_running = false;
    inner.sync_quit_guard(state.active_count());
    None
}

fn set_running_phase(
    inner: &QueueInner,
    job_id: u64,
    processed: usize,
    total: usize,
    cached_hits: usize,
    failed: usize,
    current_path: Option<String>,
) {
    let mut state = lock(&inner.state);
    if let Some(job) = state.find_job_mut(job_id)
        && matches!(
            job.record.phase,
            ForensicsJobPhase::Queued | ForensicsJobPhase::Running { .. }
        )
    {
        job.record.phase = ForensicsJobPhase::Running {
            processed,
            total,
            cached_hits,
            failed,
            current_path,
        };
    }
}

async fn execute_job(
    inner: &Arc<QueueInner>,
    job: &NextJob,
) -> Result<Vec<TrackForensicsReport>, String> {
    if job.cancel.load(Ordering::SeqCst) {
        return Err("Forensics analysis cancelled".to_owned());
    }

    let db = inner.db.clone();
    let track_ids = job.track_ids.clone();
    let force_reanalyze = job.force_reanalyze;
    let concurrency = job.concurrency;
    let cancel = Arc::clone(&job.cancel);
    let inner_for_progress = Arc::clone(inner);
    let (ffmpeg_path_override, ffprobe_path_override) = (inner.sidecar_overrides)();
    let job_id = job.job_id;
    let metric = inner.telemetry.begin_op(MetricOp::MediaForensics);

    let result = tokio::task::spawn_blocking(move || {
        let decoder_preferences = SettingsService::new(db.clone())
            .get_playback()
            .unwrap_or_default()
            .decoder_preferences;
        let request = ForensicsBatchRequest {
            track_ids,
            force_reanalyze,
            concurrency,
            decoder_preferences,
            ffmpeg_path_override,
            ffprobe_path_override,
            cancel: Some(cancel),
            on_progress: Some(Arc::new(move |progress| {
                set_running_phase(
                    &inner_for_progress,
                    job_id,
                    progress.processed,
                    progress.total,
                    progress.cached_hits,
                    progress.failed,
                    progress.current_path,
                );
                inner_for_progress.emit_changed();
            })),
        };
        run_forensics_batch(&db, &request)
    })
    .await
    .map_err(|error| format!("Forensics worker failed: {error}"))
    .and_then(|res| res);

    metric.finish_result(&result);
    result
}

fn finish_job(
    inner: &QueueInner,
    job_id: u64,
    cancel: &AtomicBool,
    outcome: Result<Vec<TrackForensicsReport>, String>,
) {
    let mut state = lock(&inner.state);
    if let Some(job) = state.find_job_mut(job_id) {
        job.record.phase = match outcome {
            Ok(reports) => {
                if cancel.load(Ordering::SeqCst) {
                    ForensicsJobPhase::Cancelled
                } else {
                    ForensicsJobPhase::Completed(Arc::new(reports))
                }
            }
            Err(message) => {
                if cancel.load(Ordering::SeqCst) {
                    ForensicsJobPhase::Cancelled
                } else {
                    ForensicsJobPhase::Failed(message)
                }
            }
        };
    }
    inner.sync_quit_guard(state.active_count());
}

fn validate_track_ids(track_ids: &[i64]) -> Result<(), RpcErrorPayload> {
    if track_ids.is_empty() {
        return Err(invalid_argument("trackIds: must not be empty"));
    }
    if track_ids
        .iter()
        .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
    {
        return Err(invalid_argument(
            "trackIds: all track IDs must be positive integers",
        ));
    }
    Ok(())
}
