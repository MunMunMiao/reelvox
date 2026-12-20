//! App-global sequential batch transcode queue independent of any mounted UI tab.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rv_core::{
    BackendEvent, InvocationMetricsRegistry, MetricOp, RpcErrorCode, RpcErrorPayload,
    TranscodeConflictPolicy, TranscodeDspSelection, TranscodeMasteringOptions,
    TranscodeOutputDirPolicy, TranscodePresetConfig, TranscodePresetId,
    TranscodeQueueChangedPayload, TranscodeTracksResult, dedup_ids,
};
use rv_db::{LibraryDatabase, SettingsService};
use rv_media::{
    ScopeError, TranscodeTracksRequest, load_tracks_by_ids, load_tracks_in_worklist,
    transcode_loaded_tracks_with_progress,
};
use rv_taglib::TaglibExecutor;

use crate::error::invalid_argument;
use crate::shell::QuitGuard;
use crate::validate::MAX_SAFE_INTEGER;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn output_dir_from_policy(policy: &TranscodeOutputDirPolicy) -> Option<PathBuf> {
    match policy {
        TranscodeOutputDirPolicy::SameAsSource => None,
        TranscodeOutputDirPolicy::CustomDir { path } => Some(PathBuf::from(path)),
    }
}

/// Request parameters for queueing a background batch transcode job on [`crate::AppService`].
#[derive(Debug, Clone, PartialEq)]
pub struct EnqueueTranscodeInput {
    pub preset_id: TranscodePresetId,
    pub preset_config: Option<TranscodePresetConfig>,
    pub conflict_policy: TranscodeConflictPolicy,
    pub dest_dir: Option<PathBuf>,
    pub worklist_id: Option<i64>,
    pub track_ids: Vec<i64>,
    pub mastering: TranscodeMasteringOptions,
}

impl Default for EnqueueTranscodeInput {
    fn default() -> Self {
        Self {
            preset_id: TranscodePresetId::Flac,
            preset_config: None,
            conflict_policy: TranscodeConflictPolicy::default(),
            dest_dir: None,
            worklist_id: None,
            track_ids: Vec::new(),
            mastering: TranscodeMasteringOptions::default(),
        }
    }
}

impl EnqueueTranscodeInput {
    /// Builds a queue job driven by a full user-configurable [`TranscodePresetConfig`].
    pub fn from_preset(
        preset: TranscodePresetConfig,
        track_ids: Vec<i64>,
        worklist_id: Option<i64>,
        dest_dir_override: Option<PathBuf>,
        conflict_policy: Option<TranscodeConflictPolicy>,
    ) -> Self {
        let dest_dir = dest_dir_override.or_else(|| output_dir_from_policy(&preset.output_dir));
        let conflict_policy = conflict_policy.unwrap_or(preset.conflict_policy);
        Self {
            preset_id: TranscodePresetId::Flac,
            preset_config: Some(preset),
            conflict_policy,
            dest_dir,
            worklist_id,
            track_ids,
            mastering: TranscodeMasteringOptions::default(),
        }
    }

    /// Builds a queue job using one of the built-in [`TranscodePresetId`] identifiers.
    pub fn from_builtin(
        preset_id: TranscodePresetId,
        dest_dir: Option<PathBuf>,
        worklist_id: Option<i64>,
        track_ids: Vec<i64>,
        mastering: TranscodeMasteringOptions,
    ) -> Self {
        Self {
            preset_id,
            preset_config: None,
            conflict_policy: TranscodeConflictPolicy::default(),
            dest_dir,
            worklist_id,
            track_ids,
            mastering,
        }
    }
}

/// Execution lifecycle state of a queued transcode job.
#[derive(Debug, Clone)]
pub enum TranscodeJobPhase {
    Queued,
    Running {
        processed: usize,
        total: usize,
        current_path: Option<String>,
    },
    Completed(Arc<TranscodeTracksResult>),
    Cancelled,
    Failed(String),
}

impl TranscodeJobPhase {
    fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running { .. })
    }

    fn is_finished(&self) -> bool {
        !self.is_active()
    }
}

/// Immutable snapshot view of a job in the [`crate::AppService`] transcode queue.
#[derive(Debug, Clone)]
pub struct TranscodeJobRecord {
    pub job_id: u64,
    pub preset_id: TranscodePresetId,
    pub preset_config: Option<TranscodePresetConfig>,
    pub conflict_policy: TranscodeConflictPolicy,
    pub dest_dir: Option<PathBuf>,
    pub worklist_id: Option<i64>,
    pub track_ids: Vec<i64>,
    pub mastering: TranscodeMasteringOptions,
    pub phase: TranscodeJobPhase,
}

struct StoredJob {
    record: TranscodeJobRecord,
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

struct QueueInner {
    db: LibraryDatabase,
    telemetry: Arc<InvocationMetricsRegistry>,
    taglib: Option<Arc<dyn TaglibExecutor>>,
    emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
    quit_guard: QuitGuard,
    state: Mutex<QueueState>,
    worker_handle: Mutex<Option<WorkerHandle>>,
}

impl QueueInner {
    fn sync_quit_guard(&self, active_count: usize) {
        self.quit_guard.set_transcode_active_count(active_count);
    }

    fn emit_changed(&self) {
        (self.emit)(BackendEvent::TranscodeQueueChanged(
            TranscodeQueueChangedPayload {},
        ));
    }
}

/// App-global sequential batch transcode queue service.
#[derive(Clone)]
pub(crate) struct TranscodeQueueService {
    inner: Arc<QueueInner>,
}

impl std::fmt::Debug for TranscodeQueueService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TranscodeQueueService")
            .field("jobs", &self.jobs_snapshot().len())
            .finish_non_exhaustive()
    }
}

impl TranscodeQueueService {
    pub(crate) fn new(
        db: LibraryDatabase,
        telemetry: Arc<InvocationMetricsRegistry>,
        taglib: Option<Arc<dyn TaglibExecutor>>,
        emit: Arc<dyn Fn(BackendEvent) + Send + Sync>,
        quit_guard: QuitGuard,
    ) -> Self {
        Self {
            inner: Arc::new(QueueInner {
                db,
                telemetry,
                taglib,
                emit,
                quit_guard,
                state: Mutex::new(QueueState::default()),
                worker_handle: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn enqueue(&self, input: EnqueueTranscodeInput) -> Result<u64, RpcErrorPayload> {
        validate_input(&self.inner.db, &input)?;
        let track_ids = dedup_ids(&input.track_ids);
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
                record: TranscodeJobRecord {
                    job_id,
                    preset_id: input.preset_id,
                    preset_config: input.preset_config,
                    conflict_policy: input.conflict_policy,
                    dest_dir: input.dest_dir,
                    worklist_id: input.worklist_id,
                    track_ids,
                    mastering: input.mastering,
                    phase: TranscodeJobPhase::Queued,
                },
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

    pub(crate) fn jobs_snapshot(&self) -> Vec<TranscodeJobRecord> {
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
                TranscodeJobPhase::Queued => {
                    job.cancel.store(true, Ordering::SeqCst);
                    job.record.phase = TranscodeJobPhase::Cancelled;
                    self.inner.sync_quit_guard(state.active_count());
                    CancelEffect::QueuedCancelled
                }
                TranscodeJobPhase::Running { .. } => {
                    job.cancel.store(true, Ordering::SeqCst);
                    CancelEffect::RunningSignalled
                }
                TranscodeJobPhase::Completed(_)
                | TranscodeJobPhase::Cancelled
                | TranscodeJobPhase::Failed(_) => CancelEffect::None,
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
                    if matches!(job.record.phase, TranscodeJobPhase::Queued) {
                        job.record.phase = TranscodeJobPhase::Cancelled;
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
            .name("rv-transcode-queue".into())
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
                    "Failed to spawn transcode queue worker: {error}"
                ))
            })?;
        *lock(&self.inner.worker_handle) = Some(WorkerHandle::Thread(thread_join));
        Ok(())
    }
}

impl Drop for TranscodeQueueService {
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
    preset_id: TranscodePresetId,
    preset_config: Option<TranscodePresetConfig>,
    conflict_policy: TranscodeConflictPolicy,
    dest_dir: Option<PathBuf>,
    worklist_id: Option<i64>,
    track_ids: Vec<i64>,
    mastering: TranscodeMasteringOptions,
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
            if matches!(job.record.phase, TranscodeJobPhase::Queued) {
                job.record.phase = TranscodeJobPhase::Cancelled;
            }
            continue;
        }
        if !matches!(job.record.phase, TranscodeJobPhase::Queued) {
            continue;
        }
        let total = job.record.track_ids.len();
        job.record.phase = TranscodeJobPhase::Running {
            processed: 0,
            total,
            current_path: None,
        };
        let next = NextJob {
            job_id: job.record.job_id,
            preset_id: job.record.preset_id,
            preset_config: job.record.preset_config.clone(),
            conflict_policy: job.record.conflict_policy,
            dest_dir: job.record.dest_dir.clone(),
            worklist_id: job.record.worklist_id,
            track_ids: job.record.track_ids.clone(),
            mastering: job.record.mastering,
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
    current_path: Option<String>,
) {
    let mut state = lock(&inner.state);
    if let Some(job) = state.find_job_mut(job_id)
        && matches!(
            job.record.phase,
            TranscodeJobPhase::Queued | TranscodeJobPhase::Running { .. }
        )
    {
        job.record.phase = TranscodeJobPhase::Running {
            processed,
            total,
            current_path,
        };
    }
}

async fn execute_job(
    inner: &QueueInner,
    job: &NextJob,
) -> Result<(TranscodeTracksResult, bool), String> {
    if job.cancel.load(Ordering::SeqCst) {
        return Ok((
            TranscodeTracksResult {
                completed: 0,
                failed: 0,
                skipped: 0,
                outcomes: Vec::new(),
            },
            true,
        ));
    }

    let db = inner.db.clone();
    let worklist_id = job.worklist_id;
    let track_ids = job.track_ids.clone();
    let (loaded, playback) = tokio::task::spawn_blocking(move || {
        let loaded = match worklist_id {
            Some(wl) => load_tracks_in_worklist(&db, wl, &track_ids),
            None => load_tracks_by_ids(&db, &track_ids),
        };
        let playback = SettingsService::new(db).get_playback().unwrap_or_default();
        (loaded, playback)
    })
    .await
    .map_err(|error| format!("Transcode track lookup task failed: {error}"))?;
    let loaded = loaded.map_err(format_scope_error)?;

    if job.cancel.load(Ordering::SeqCst) {
        return Ok((
            TranscodeTracksResult {
                completed: 0,
                failed: 0,
                skipped: 0,
                outcomes: Vec::new(),
            },
            true,
        ));
    }

    if let Some(preset) = &job.preset_config
        && let TranscodeDspSelection::Preset { preset_id } = &preset.dsp_selection
        && !playback.dsp.presets.iter().any(|p| &p.id == preset_id)
    {
        return Err(format!("Referenced DSP preset '{preset_id}' was not found"));
    }

    let dsp_nodes = if playback.dsp.enabled {
        playback.dsp.nodes
    } else {
        Vec::new()
    };
    let effective_dest_dir = job.dest_dir.clone().or_else(|| {
        job.preset_config
            .as_ref()
            .and_then(|preset| output_dir_from_policy(&preset.output_dir))
    });

    let request = TranscodeTracksRequest {
        taglib: inner.taglib.clone(),
        worklist_id: job.worklist_id.unwrap_or(0),
        track_ids: job.track_ids.clone(),
        dest_dir: effective_dest_dir,
        preset_id: job.preset_id,
        preset_config: job.preset_config.clone(),
        conflict_policy: job.conflict_policy,
        cancel: Some(Arc::clone(&job.cancel)),
        mastering: job.mastering,
        encoder_preferences: playback.encoder_preferences,
        decoder_preferences: playback.decoder_preferences,
        dsp_nodes,
        dsp_presets: playback.dsp.presets,
        unknown_artist_fallback: None,
        unknown_album_fallback: None,
    };
    let metric = inner.telemetry.begin_op(MetricOp::MediaTranscode);
    let total = job.track_ids.len();
    let result = transcode_loaded_tracks_with_progress(loaded, &request, |update| {
        set_running_phase(
            inner,
            job.job_id,
            update.processed,
            total,
            update.active_path.clone(),
        );
        inner.emit_changed();
    })
    .await;
    metric.finish_result(&result);
    result.map_err(|error| error.to_string())
}

fn finish_job(
    inner: &QueueInner,
    job_id: u64,
    cancel: &AtomicBool,
    outcome: Result<(TranscodeTracksResult, bool), String>,
) {
    let mut state = lock(&inner.state);
    if let Some(job) = state.find_job_mut(job_id) {
        job.record.phase = match outcome {
            Ok((_, true)) => TranscodeJobPhase::Cancelled,
            Ok((result, false)) => {
                if cancel.load(Ordering::SeqCst) {
                    TranscodeJobPhase::Cancelled
                } else {
                    TranscodeJobPhase::Completed(Arc::new(result))
                }
            }
            Err(message) => {
                if cancel.load(Ordering::SeqCst) {
                    TranscodeJobPhase::Cancelled
                } else {
                    TranscodeJobPhase::Failed(message)
                }
            }
        };
    }
    inner.sync_quit_guard(state.active_count());
}

fn validate_input(
    db: &LibraryDatabase,
    input: &EnqueueTranscodeInput,
) -> Result<(), RpcErrorPayload> {
    if input.track_ids.is_empty() {
        return Err(invalid_argument("trackIds: must not be empty"));
    }
    if input
        .track_ids
        .iter()
        .any(|id| !(1..=MAX_SAFE_INTEGER).contains(id))
    {
        return Err(invalid_argument(
            "trackIds: all track IDs must be positive integers",
        ));
    }
    if let Some(worklist_id) = input.worklist_id
        && !(1..=MAX_SAFE_INTEGER).contains(&worklist_id)
    {
        return Err(invalid_argument("worklistId: must be a positive integer"));
    }
    if let Some(dest_dir) = &input.dest_dir
        && dest_dir.as_os_str().is_empty()
    {
        return Err(invalid_argument("destDir: must not be empty"));
    }
    if let Some(preset) = &input.preset_config {
        if preset.name.trim().is_empty() {
            return Err(invalid_argument("presetConfig.name: must not be empty"));
        }
        if preset.naming_template.trim().is_empty() {
            return Err(invalid_argument(
                "presetConfig.namingTemplate: must not be empty",
            ));
        }
        if let TranscodeDspSelection::Preset { preset_id } = &preset.dsp_selection {
            if preset_id.trim().is_empty() {
                return Err(invalid_argument(
                    "presetConfig.dspSelection.presetId: must not be empty",
                ));
            }
            let playback = SettingsService::new(db.clone())
                .get_playback()
                .unwrap_or_default();
            if !playback.dsp.presets.iter().any(|p| &p.id == preset_id) {
                return Err(invalid_argument(format!(
                    "Referenced DSP preset '{preset_id}' was not found"
                )));
            }
        }
    }
    crate::validate::validate_transcode_mastering(&input.mastering)?;
    Ok(())
}

fn format_scope_error(error: ScopeError) -> String {
    match error {
        ScopeError::Empty => "No tracks specified for transcoding".to_owned(),
        ScopeError::MissingTracks => "Some selected tracks are no longer in the library".to_owned(),
        ScopeError::NotMember {
            track_id,
            worklist_id,
        } => format!("Track {track_id} is not a member of worklist {worklist_id}"),
        ScopeError::Database(db_error) => db_error.to_string(),
    }
}
