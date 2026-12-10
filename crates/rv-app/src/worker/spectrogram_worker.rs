#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, mpsc::RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rv_audio::{
    AudioDecodeError, AudioDecodeErrorCode, DecodeCancelToken, ProgressiveSpectrogramBuilder,
    SpectrogramData, SpectrogramRequest,
};

use super::process::{WorkerChild, WorkerIo, lock};
use super::protocol::{Frame, SpectrogramWorkerEvent, SpectrogramWorkerRequest, WorkerOutput};
use super::resolve::WorkerExecutable;
use super::{SPECTROGRAM_CANCEL_GRACE, WorkerPoolConfig};

const EVENT_POLL: Duration = Duration::from_millis(50);
const COMPLETION_EXIT_GRACE: Duration = Duration::from_millis(150);
const IDLE_EXIT_GRACE: Duration = Duration::from_millis(150);

type SpectrogramIo = WorkerIo<SpectrogramWorkerRequest, SpectrogramWorkerEvent>;
type Analysis = Result<SpectrogramData, AudioDecodeError>;

#[derive(Debug)]
struct StandbyWorker {
    id: u64,
    io: SpectrogramIo,
    ready_at: Instant,
}

#[derive(Debug, Default)]
struct RunnerState {
    closed: bool,
    next_id: u64,
    active: HashMap<u64, Option<Arc<WorkerChild>>>,
    standby: Option<StandbyWorker>,
    warming: bool,
    warming_child: Option<Arc<WorkerChild>>,
    reaping_standby: usize,
}

struct PreparedWorker {
    io: SpectrogramIo,
    already_ready: bool,
}

#[derive(Debug)]
pub(crate) struct SpectrogramWorkerRunner {
    executable: WorkerExecutable,
    config: WorkerPoolConfig,
    state: Mutex<RunnerState>,
    changed: Condvar,
    shutdown_gate: Mutex<()>,
}

impl SpectrogramWorkerRunner {
    pub(super) fn new(executable: WorkerExecutable, config: WorkerPoolConfig) -> Self {
        Self {
            executable,
            config,
            state: Mutex::default(),
            changed: Condvar::new(),
            shutdown_gate: Mutex::new(()),
        }
    }

    pub(crate) fn prewarm(self: &Arc<Self>) {
        let mut state = lock(&self.state);
        if state.closed
            || state.warming
            || state.standby.is_some()
            || state.active.len() >= self.config.spectrogram_max_concurrent
        {
            return;
        }
        state.warming = true;
        drop(state);

        let runner = Arc::clone(self);
        if thread::Builder::new()
            .name("rv-spectrogram-prewarm".into())
            .spawn(move || runner.run_prewarm())
            .is_err()
        {
            let mut state = lock(&self.state);
            state.warming = false;
            self.changed.notify_all();
        }
    }

    fn run_prewarm(&self) {
        let mut guard = WarmingGuard {
            runner: self,
            active: true,
        };
        if lock(&self.state).closed {
            return;
        }
        let Ok(io) = SpectrogramIo::spawn(&self.executable, "spectrogram") else {
            return;
        };
        {
            let mut state = lock(&self.state);
            if state.closed {
                drop(state);
                let _ = io.child.kill_and_reap();
                return;
            }
            state.warming_child = Some(Arc::clone(&io.child));
        }
        if !self.wait_ready_for_prewarm(&io) {
            let _ = io.child.kill_and_reap();
            return;
        }

        let standby_id = {
            let mut state = lock(&self.state);
            guard.active = false;
            state.warming = false;
            state.warming_child = None;
            if state.closed || state.standby.is_some() {
                self.changed.notify_all();
                drop(state);
                let _ = io.child.kill_and_reap();
                return;
            }
            let id = state.next_id;
            state.next_id = id.wrapping_add(1);
            state.standby = Some(StandbyWorker {
                id,
                io,
                ready_at: Instant::now(),
            });
            self.changed.notify_all();
            id
        };

        let mut expired_standby = None;
        {
            let mut state = lock(&self.state);
            loop {
                if state.closed {
                    expired_standby = state.standby.take_if(|standby| standby.id == standby_id);
                    state.reaping_standby += usize::from(expired_standby.is_some());
                    self.changed.notify_all();
                    break;
                }
                let Some(standby) = state.standby.as_ref() else {
                    break;
                };
                if standby.id != standby_id {
                    break;
                }
                let remaining = self
                    .config
                    .idle_timeout
                    .saturating_sub(standby.ready_at.elapsed());
                if remaining.is_zero() {
                    expired_standby = state.standby.take();
                    state.reaping_standby += usize::from(expired_standby.is_some());
                    self.changed.notify_all();
                    break;
                }
                state = self
                    .changed
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(|error| error.into_inner())
                    .0;
            }
        }
        if let Some(mut standby) = expired_standby {
            standby.io.close_input();
            let _ = standby.io.child.finish(IDLE_EXIT_GRACE);
            let mut state = lock(&self.state);
            state.reaping_standby = state.reaping_standby.saturating_sub(1);
            self.changed.notify_all();
        }
    }

    fn wait_ready_for_prewarm(&self, io: &SpectrogramIo) -> bool {
        let started = Instant::now();
        loop {
            if lock(&self.state).closed {
                return false;
            }
            let remaining = self
                .config
                .startup_timeout
                .saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return false;
            }
            match io.recv_timeout(remaining.min(EVENT_POLL)) {
                Ok(Ok(frame)) => return io.validate_ready(frame).is_ok(),
                Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn take_healthy_standby(&self) -> Option<SpectrogramIo> {
        let standby = {
            let mut state = lock(&self.state);
            let standby = state.standby.take()?;
            self.changed.notify_all();
            standby
        };
        if standby.io.child.is_running()
            && matches!(
                standby.io.recv_timeout(Duration::ZERO),
                Err(RecvTimeoutError::Timeout)
            )
        {
            Some(standby.io)
        } else {
            let _ = standby.io.child.kill_and_reap();
            None
        }
    }

    fn checkout(&self, cancel: &DecodeCancelToken) -> Result<Reservation<'_>, AudioDecodeError> {
        let mut state = lock(&self.state);
        while !state.closed
            && !cancel.is_cancelled()
            && state.active.len() >= self.config.spectrogram_max_concurrent
        {
            state = self
                .changed
                .wait_timeout(state, EVENT_POLL)
                .unwrap_or_else(|error| error.into_inner())
                .0;
        }
        if state.closed || cancel.is_cancelled() {
            return Err(cancelled());
        }
        let id = state.next_id;
        state.next_id = id.wrapping_add(1);
        state.active.insert(id, None);
        Ok(Reservation { runner: self, id })
    }

    pub(crate) fn analyze(
        &self,
        request: &SpectrogramRequest,
        cancel: &DecodeCancelToken,
        on_progress: &mut dyn FnMut(f32),
    ) -> Analysis {
        self.analyze_inner(request, cancel, on_progress, None)
    }

    pub(crate) fn analyze_streaming(
        &self,
        request: &SpectrogramRequest,
        cancel: &DecodeCancelToken,
        on_progress: &mut dyn FnMut(f32),
        on_snapshot: &mut dyn FnMut(SpectrogramData),
    ) -> Analysis {
        self.analyze_inner(request, cancel, on_progress, Some(on_snapshot))
    }

    fn analyze_inner(
        &self,
        request: &SpectrogramRequest,
        cancel: &DecodeCancelToken,
        on_progress: &mut dyn FnMut(f32),
        on_snapshot: Option<&mut dyn FnMut(SpectrogramData)>,
    ) -> Analysis {
        let reservation = self.checkout(cancel)?;
        if [request.start_ms, request.duration_ms]
            .into_iter()
            .flatten()
            .any(|ms| !ms.is_finite())
        {
            return Err(AudioDecodeError::new(
                AudioDecodeErrorCode::InvalidInput,
                "Invalid spectrogram time range",
            ));
        }
        let started = Instant::now();
        let mut worker = match self.take_healthy_standby() {
            Some(io) => PreparedWorker {
                io,
                already_ready: true,
            },
            None => PreparedWorker {
                io: SpectrogramIo::spawn(&self.executable, "spectrogram").map_err(crashed)?,
                already_ready: false,
            },
        };
        if !reservation.register(&worker.io.child) {
            let _ = worker.io.child.kill_and_reap();
            return Err(cancelled());
        }
        let result = self.run(&worker, request, cancel, started, on_progress, on_snapshot);
        match result {
            Ok(analysis) => {
                let remaining = self
                    .config
                    .spectrogram_max_duration
                    .saturating_sub(started.elapsed());
                let status = worker
                    .io
                    .child
                    .finish(remaining.min(COMPLETION_EXIT_GRACE))
                    .map_err(crashed)?;
                if !status.success() {
                    let error =
                        crashed(format!("Worker exited with {status} after the final event"));
                    worker.io.child.warn_failure(&error.message);
                    return Err(error);
                }
                analysis
            }
            Err(error) => {
                if matches!(
                    error.code,
                    AudioDecodeErrorCode::Cancelled | AudioDecodeErrorCode::Timeout
                ) {
                    // Give the worker's stdin watcher time to cancel and reap the FFmpeg sidecar.
                    let _ = worker.io.finish(SPECTROGRAM_CANCEL_GRACE);
                }
                if error.code != AudioDecodeErrorCode::Cancelled {
                    worker.io.child.warn_failure(&error.message);
                }
                Err(error)
            }
        }
    }

    fn run(
        &self,
        worker: &PreparedWorker,
        request: &SpectrogramRequest,
        cancel: &DecodeCancelToken,
        started: Instant,
        on_progress: &mut dyn FnMut(f32),
        mut on_snapshot: Option<&mut dyn FnMut(SpectrogramData)>,
    ) -> Result<Analysis, AudioDecodeError> {
        if cancel.is_cancelled() || lock(&self.state).closed {
            return Err(cancelled());
        }
        let io = &worker.io;
        if !worker.already_ready {
            let ready =
                self.recv_event(io, cancel, started, started, self.config.startup_timeout)?;
            io.validate_ready(ready).map_err(crashed)?;
        }
        io.send(Frame {
            header: SpectrogramWorkerRequest::Analyze(request.into()),
            blob: Vec::new(),
        })
        .map_err(crashed)?;

        let mut last_activity = Instant::now();
        let mut last_progress = -1.0_f32;
        let mut builder = on_snapshot
            .as_ref()
            .map(|_| ProgressiveSpectrogramBuilder::new());
        loop {
            let frame = self.recv_event(
                io,
                cancel,
                started,
                last_activity,
                self.config.spectrogram_no_progress_timeout,
            )?;
            last_activity = Instant::now();
            match frame.header {
                WorkerOutput::Response(SpectrogramWorkerEvent::Progress { fraction }) => {
                    if fraction > last_progress {
                        last_progress = fraction;
                        on_progress(fraction);
                    }
                }
                WorkerOutput::Response(SpectrogramWorkerEvent::Heartbeat) => {}
                WorkerOutput::Response(SpectrogramWorkerEvent::Columns(header)) => {
                    let progress = header.progress();
                    if let (Some(builder), Some(cb)) =
                        (builder.as_mut(), on_snapshot.as_deref_mut())
                    {
                        let batch = header.unpack(&frame.blob).map_err(crashed)?;
                        builder.apply_batch(batch).map_err(crashed)?;
                        if !cancel.is_cancelled()
                            && let Some(snapshot) = builder.snapshot()
                        {
                            cb(snapshot);
                        }
                    }
                    if progress > last_progress {
                        last_progress = progress;
                        on_progress(progress);
                    }
                }
                WorkerOutput::Response(SpectrogramWorkerEvent::Completed(header)) => {
                    return Ok(Ok(header.unpack(&frame.blob).map_err(crashed)?));
                }
                WorkerOutput::Response(SpectrogramWorkerEvent::Failed { code, message }) => {
                    return Ok(Err(AudioDecodeError::new(code, message)));
                }
                WorkerOutput::Ready { .. } => {
                    return Err(crashed("Unexpected worker startup frame"));
                }
            }
        }
    }

    fn recv_event(
        &self,
        io: &SpectrogramIo,
        cancel: &DecodeCancelToken,
        started: Instant,
        last_activity: Instant,
        activity_timeout: Duration,
    ) -> Result<Frame<WorkerOutput<SpectrogramWorkerEvent>>, AudioDecodeError> {
        loop {
            if cancel.is_cancelled() || lock(&self.state).closed {
                return Err(cancelled());
            }
            let remaining = self
                .config
                .spectrogram_max_duration
                .saturating_sub(started.elapsed())
                .min(activity_timeout.saturating_sub(last_activity.elapsed()));
            if remaining.is_zero() {
                return Err(AudioDecodeError::new(
                    AudioDecodeErrorCode::Timeout,
                    "Spectrogram worker deadline elapsed",
                ));
            }
            match io.recv_timeout(remaining.min(EVENT_POLL)) {
                Ok(event) => {
                    if cancel.is_cancelled() || lock(&self.state).closed {
                        return Err(cancelled());
                    }
                    return event.map_err(crashed);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(crashed("Worker disconnected")),
            }
        }
    }

    pub(super) fn shutdown(&self) {
        let _shutdown = lock(&self.shutdown_gate);
        let (children, mut standby) = {
            let mut state = lock(&self.state);
            state.closed = true;
            let standby = state.standby.take();
            let mut children = state.active.values().flatten().cloned().collect::<Vec<_>>();
            if let Some(warming) = state.warming_child.take() {
                children.push(warming);
            }
            self.changed.notify_all();
            (children, standby)
        };
        for child in children {
            child.interrupt();
        }
        if let Some(standby) = standby.as_mut() {
            standby.io.close_input();
            let _ = standby.io.child.finish(IDLE_EXIT_GRACE);
        }
        let _finished = self
            .changed
            .wait_while(lock(&self.state), |state| {
                !state.active.is_empty()
                    || state.warming
                    || state.standby.is_some()
                    || state.reaping_standby > 0
            })
            .unwrap_or_else(|error| error.into_inner());
    }

    pub(super) fn live_count(&self) -> usize {
        let state = lock(&self.state);
        let active = state
            .active
            .values()
            .flatten()
            .filter(|child| child.is_running())
            .count();
        let standby = usize::from(
            state
                .standby
                .as_ref()
                .is_some_and(|standby| standby.io.child.is_running()),
        );
        active + standby + state.reaping_standby
    }
}

impl Drop for SpectrogramWorkerRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct WarmingGuard<'a> {
    runner: &'a SpectrogramWorkerRunner,
    active: bool,
}

impl Drop for WarmingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut state = lock(&self.runner.state);
            state.warming = false;
            state.warming_child = None;
            self.runner.changed.notify_all();
        }
    }
}

struct Reservation<'a> {
    runner: &'a SpectrogramWorkerRunner,
    id: u64,
}

impl Reservation<'_> {
    fn register(&self, child: &Arc<WorkerChild>) -> bool {
        let mut state = lock(&self.runner.state);
        if state.closed {
            return false;
        }
        state.active.insert(self.id, Some(Arc::clone(child)));
        true
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        // Reap before making the concurrency slot available, including during unwinding.
        let child = lock(&self.runner.state)
            .active
            .get(&self.id)
            .and_then(Clone::clone);
        if let Some(child) = child {
            let _ = child.kill_and_reap();
        }
        lock(&self.runner.state).active.remove(&self.id);
        self.runner.changed.notify_all();
    }
}

fn cancelled() -> AudioDecodeError {
    AudioDecodeError::new(
        AudioDecodeErrorCode::Cancelled,
        "Spectrogram analysis cancelled",
    )
}

fn crashed(error: impl std::fmt::Display) -> AudioDecodeError {
    AudioDecodeError::new(
        AudioDecodeErrorCode::Crashed,
        format!("Spectrogram worker failed: {error}"),
    )
}
