#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc::RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rv_taglib::{
    TaglibAudioSummary, TaglibCallOptions, TaglibError, TaglibErrorKind, TaglibExecutor,
    TaglibMetadata, TaglibPictureInput, TaglibPriority, TaglibWriteResult,
};

use super::WorkerPoolConfig;
use super::process::{WorkerChild, WorkerIo, lock};
use super::protocol::{
    Frame, PictureHeader, TaglibRequest, TaglibResponse, WorkerOutput, invalid_frame,
};
use super::resolve::WorkerExecutable;

const IDLE_REAPER_POLL: Duration = Duration::from_secs(5);
const IDLE_EXIT_GRACE: Duration = Duration::from_millis(150);

type TaglibIo = WorkerIo<TaglibRequest, TaglibResponse>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskClass {
    Read,
    Write,
}

#[derive(Debug)]
struct IdleWorker {
    io: TaglibIo,
    last_used: Instant,
}

#[derive(Debug)]
struct ActiveWorker {
    class: TaskClass,
    priority: TaglibPriority,
    child: Option<Arc<WorkerChild>>,
}

#[derive(Debug, Default)]
struct PoolState {
    idle: Vec<IdleWorker>,
    active: HashMap<u64, ActiveWorker>,
    reaping: usize,
    waiting_interactive: usize,
    next_id: u64,
    closed: bool,
}

impl PoolState {
    fn can_checkout(&self, max: usize, priority: TaglibPriority) -> bool {
        if self.active.len() + self.reaping >= max {
            return false;
        }
        if priority == TaglibPriority::Interactive {
            return true;
        }
        let background = self
            .active
            .values()
            .filter(|worker| worker.priority == TaglibPriority::Background)
            .count();
        self.waiting_interactive == 0 && background < max - usize::from(max >= 2)
    }
}

#[derive(Debug)]
struct PoolInner {
    executable: WorkerExecutable,
    config: WorkerPoolConfig,
    state: Mutex<PoolState>,
    changed: Condvar,
}

impl PoolInner {
    fn wait<'a>(
        &self,
        state: MutexGuard<'a, PoolState>,
        timeout: Duration,
    ) -> MutexGuard<'a, PoolState> {
        self.changed
            .wait_timeout(state, timeout)
            .unwrap_or_else(|error| error.into_inner())
            .0
    }
}

#[derive(Debug)]
pub(super) struct TaglibWorkerPool {
    inner: Arc<PoolInner>,
    reaper: Mutex<Option<JoinHandle<()>>>,
    shutdown_gate: Mutex<()>,
}

impl TaglibWorkerPool {
    pub(super) fn new(executable: WorkerExecutable, config: WorkerPoolConfig) -> io::Result<Self> {
        let inner = Arc::new(PoolInner {
            executable,
            config,
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        let reaper = {
            let inner = Arc::clone(&inner);
            thread::Builder::new()
                .name("rv-taglib-idle-reaper".into())
                .spawn(move || reap_idle(&inner))?
        };
        Ok(Self {
            inner,
            reaper: Mutex::new(Some(reaper)),
            shutdown_gate: Mutex::new(()),
        })
    }

    fn checkout(
        &self,
        class: TaskClass,
        priority: TaglibPriority,
        start: Instant,
        timeout: Duration,
    ) -> Result<Lease<'_>, TaglibError> {
        let mut state = lock(&self.inner.state);
        let interactive = priority == TaglibPriority::Interactive;
        state.waiting_interactive += usize::from(interactive);
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            if state.closed
                || remaining.is_zero()
                || state.can_checkout(self.inner.config.max_workers, priority)
            {
                break;
            }
            state = self.inner.wait(state, remaining);
        }
        state.waiting_interactive -= usize::from(interactive);
        self.inner.changed.notify_all();
        if state.closed {
            return Err(closed_error());
        }
        if start.elapsed() >= timeout {
            return Err(TaglibError::timeout(
                "Timed out waiting for a TagLib worker",
            ));
        }
        let id = state.next_id;
        state.next_id = id.wrapping_add(1);
        let io = state.idle.pop().map(|worker| worker.io);
        state.active.insert(
            id,
            ActiveWorker {
                class,
                priority,
                child: io.as_ref().map(|io| Arc::clone(&io.child)),
            },
        );
        Ok(Lease {
            pool: &self.inner,
            id,
            io,
            returned: false,
        })
    }

    fn call<T>(
        &self,
        class: TaskClass,
        options: TaglibCallOptions,
        frame: Frame<TaglibRequest>,
        decode: impl FnOnce(TaglibResponse, Vec<u8>) -> io::Result<T>,
    ) -> Result<T, TaglibError> {
        self.with_worker(class, options, |io, start, timeout| {
            exchange(io, start, timeout, frame, decode)
        })
    }

    fn with_worker<T>(
        &self,
        class: TaskClass,
        options: TaglibCallOptions,
        run: impl FnOnce(&TaglibIo, Instant, Duration) -> Result<Result<T, TaglibError>, TaglibError>,
    ) -> Result<T, TaglibError> {
        let timeout = options.timeout.unwrap_or(match class {
            TaskClass::Read => self.inner.config.read_timeout,
            TaskClass::Write => self.inner.config.write_timeout,
        });
        let start = Instant::now();
        let mut lease = self.checkout(class, options.priority, start, timeout)?;
        if lease.io.as_ref().is_some_and(|io| !io.child.is_running()) {
            lease.io = None;
        }
        if lease.io.is_none() {
            let io = TaglibIo::spawn(&self.inner.executable, "taglib").map_err(|error| {
                TaglibError::crashed(format!("Cannot start TagLib worker: {error}"))
            })?;
            lease.install(io)?;
            let io = lease.io();
            let startup = self
                .inner
                .config
                .startup_timeout
                .min(timeout.saturating_sub(start.elapsed()));
            let ready = receive(io, startup)?;
            io.validate_ready(ready)
                .map_err(|error| crashed(io, &error))?;
        }

        let outcome = run(lease.io(), start, timeout)?;
        lease.recycle();
        outcome
    }

    pub(super) fn shutdown(&self) {
        let _shutdown = lock(&self.shutdown_gate);
        let (mut idle, readers) = {
            let mut state = lock(&self.inner.state);
            if state.closed {
                return;
            }
            state.closed = true;
            self.inner.changed.notify_all();
            let readers = state
                .active
                .values()
                .filter(|worker| worker.class == TaskClass::Read)
                .filter_map(|worker| worker.child.clone())
                .collect::<Vec<_>>();
            (std::mem::take(&mut state.idle), readers)
        };
        let start = Instant::now();
        for child in readers {
            child.interrupt();
        }
        for worker in &mut idle {
            worker.io.close_input();
        }
        let overdue = {
            let mut state = lock(&self.inner.state);
            while !state.active.is_empty() {
                let remaining = self
                    .inner
                    .config
                    .write_shutdown_grace
                    .saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    break;
                }
                state = self.inner.wait(state, remaining);
            }
            state
                .active
                .values()
                .filter_map(|worker| worker.child.clone())
                .collect::<Vec<_>>()
        };
        for child in overdue {
            child.interrupt();
        }
        for worker in &mut idle {
            let _ = worker
                .io
                .child
                .finish(IDLE_EXIT_GRACE.saturating_sub(start.elapsed()));
        }
        if let Some(reaper) = lock(&self.reaper).take() {
            let _ = reaper.join();
        }

        // A spawn that was already reserved must observe closure and reap its child too.
        let _finished = self
            .inner
            .changed
            .wait_while(lock(&self.inner.state), |state| !state.active.is_empty())
            .unwrap_or_else(|error| error.into_inner());
    }

    pub(super) fn live_count(&self) -> usize {
        let state = lock(&self.inner.state);
        state.idle.len()
            + state.reaping
            + state
                .active
                .values()
                .filter(|worker| worker.child.is_some())
                .count()
    }
}

impl Drop for TaglibWorkerPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Lease<'a> {
    pool: &'a PoolInner,
    id: u64,
    io: Option<TaglibIo>,
    returned: bool,
}

impl Lease<'_> {
    fn install(&mut self, io: TaglibIo) -> Result<(), TaglibError> {
        self.io = Some(io);
        let mut state = lock(&self.pool.state);
        if state.closed {
            return Err(closed_error());
        }
        state
            .active
            .get_mut(&self.id)
            .expect("active worker reservation")
            .child = Some(Arc::clone(&self.io().child));
        Ok(())
    }

    fn io(&self) -> &TaglibIo {
        self.io.as_ref().expect("worker is installed before use")
    }

    fn recycle(mut self) {
        let mut state = lock(&self.pool.state);
        if !state.closed {
            let io = self
                .io
                .take()
                .expect("only an installed worker can be returned");
            state.active.remove(&self.id);
            state.idle.push(IdleWorker {
                io,
                last_used: Instant::now(),
            });
            self.returned = true;
            self.pool.changed.notify_all();
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if !self.returned {
            if let Some(io) = self.io.take() {
                let _ = io.child.kill_and_reap();
            }
            lock(&self.pool.state).active.remove(&self.id);
            self.pool.changed.notify_all();
        }
    }
}

fn reap_idle(pool: &PoolInner) {
    loop {
        let mut state = lock(&pool.state);
        if state.closed {
            return;
        }
        let next = state
            .idle
            .iter()
            .map(|worker| {
                pool.config
                    .idle_timeout
                    .saturating_sub(worker.last_used.elapsed())
            })
            .min()
            .unwrap_or(IDLE_REAPER_POLL);
        if !next.is_zero() {
            drop(pool.wait(state, next.min(IDLE_REAPER_POLL)));
            continue;
        }
        let mut expired = Vec::new();
        let mut index = 0;
        while index < state.idle.len() {
            if state.idle[index].last_used.elapsed() >= pool.config.idle_timeout {
                expired.push(state.idle.swap_remove(index));
            } else {
                index += 1;
            }
        }
        let count = expired.len();
        state.reaping = count;
        drop(state);

        let start = Instant::now();
        for worker in &mut expired {
            worker.io.close_input();
        }
        for worker in expired {
            let _ = worker
                .io
                .child
                .finish(IDLE_EXIT_GRACE.saturating_sub(start.elapsed()));
        }
        lock(&pool.state).reaping = 0;
        pool.changed.notify_all();
    }
}

fn exchange<T>(
    io: &TaglibIo,
    start: Instant,
    timeout: Duration,
    frame: Frame<TaglibRequest>,
    decode: impl FnOnce(TaglibResponse, Vec<u8>) -> io::Result<T>,
) -> Result<Result<T, TaglibError>, TaglibError> {
    if start.elapsed() >= timeout {
        return Err(timed_out(io));
    }
    io.send(frame).map_err(|error| crashed(io, &error))?;
    let received = receive(io, timeout.saturating_sub(start.elapsed()))?;
    let WorkerOutput::Response(response) = received.header else {
        return Err(crashed(
            io,
            &invalid_frame("Unexpected TagLib startup frame"),
        ));
    };
    match response {
        TaglibResponse::Error { kind, message } => Ok(Err(TaglibError { kind, message })),
        response => decode(response, received.blob)
            .map(Ok)
            .map_err(|error| crashed(io, &error)),
    }
}

fn receive(
    io: &TaglibIo,
    timeout: Duration,
) -> Result<Frame<WorkerOutput<TaglibResponse>>, TaglibError> {
    if timeout.is_zero() {
        return Err(timed_out(io));
    }
    match io.recv_timeout(timeout) {
        Ok(result) => result.map_err(|error| crashed(io, &error)),
        Err(RecvTimeoutError::Timeout) => Err(timed_out(io)),
        Err(RecvTimeoutError::Disconnected) => {
            Err(crashed(io, &invalid_frame("TagLib worker disconnected")))
        }
    }
}

fn timed_out(io: &TaglibIo) -> TaglibError {
    let message = "TagLib worker deadline elapsed";
    io.child.warn_failure(message);
    TaglibError::timeout(message)
}

fn crashed(io: &TaglibIo, error: &io::Error) -> TaglibError {
    let message = format!("TagLib worker failed: {error}");
    io.child.warn_failure(&message);
    TaglibError::crashed(message)
}

fn closed_error() -> TaglibError {
    TaglibError {
        kind: TaglibErrorKind::Io,
        message: "TagLib worker pool shut down".into(),
    }
}

#[derive(Debug)]
pub(super) struct SubprocessTaglibExecutor {
    pub(super) pool: Arc<TaglibWorkerPool>,
}

impl SubprocessTaglibExecutor {
    fn read<T>(
        &self,
        request: TaglibRequest,
        options: TaglibCallOptions,
        decode: impl FnOnce(TaglibResponse, Vec<u8>) -> io::Result<T>,
    ) -> Result<T, TaglibError> {
        self.pool.call(
            TaskClass::Read,
            options,
            Frame {
                header: request,
                blob: Vec::new(),
            },
            decode,
        )
    }
}

fn wrong_response() -> io::Error {
    invalid_frame("Unexpected TagLib response for request")
}

fn decode_metadata(response: TaglibResponse, blob: Vec<u8>) -> io::Result<TaglibMetadata> {
    match response {
        TaglibResponse::Metadata(header) => header.unpack(&blob),
        _ => Err(wrong_response()),
    }
}

fn decode_write(response: TaglibResponse, _: Vec<u8>) -> io::Result<TaglibWriteResult> {
    match response {
        TaglibResponse::WriteResult(result) => Ok(result),
        _ => Err(wrong_response()),
    }
}

fn write_request(
    path: &Path,
    properties: Option<&BTreeMap<String, Vec<String>>>,
    pictures: Option<&[TaglibPictureInput]>,
    id3v2_version: Option<i32>,
) -> Result<Frame<TaglibRequest>, TaglibError> {
    let mut blob = Vec::new();
    let picture_metas = pictures
        .map(|pictures| PictureHeader::pack_inputs(pictures, &mut blob))
        .transpose()
        .map_err(|error| TaglibError {
            kind: TaglibErrorKind::InvalidInput,
            message: error.to_string(),
        })?;
    Ok(Frame {
        header: TaglibRequest::WriteMetadata {
            path: path.into(),
            properties: properties.cloned(),
            picture_metas,
            id3v2_version,
        },
        blob,
    })
}

impl TaglibExecutor for SubprocessTaglibExecutor {
    fn read_summary_with_cover_hash(
        &self,
        path: &Path,
        priority: TaglibPriority,
    ) -> Result<(TaglibAudioSummary, Option<String>), TaglibError> {
        self.read(
            TaglibRequest::ReadSummaryWithCoverHash { path: path.into() },
            TaglibCallOptions {
                priority,
                timeout: None,
            },
            |response, _| match response {
                TaglibResponse::SummaryWithCoverHash {
                    summary,
                    cover_hash,
                } => Ok((summary, cover_hash)),
                _ => Err(wrong_response()),
            },
        )
    }

    fn read_primary_cover(
        &self,
        path: &Path,
    ) -> Result<(TaglibAudioSummary, Option<(Vec<u8>, String)>), TaglibError> {
        self.read(
            TaglibRequest::ReadPrimaryCover { path: path.into() },
            TaglibCallOptions::default(),
            |response, blob| match response {
                TaglibResponse::PrimaryCover { summary, mime, .. } => {
                    Ok((summary, mime.map(|mime| (blob, mime))))
                }
                _ => Err(wrong_response()),
            },
        )
    }

    fn read_tags_and_properties(
        &self,
        path: &Path,
        options: TaglibCallOptions,
    ) -> Result<TaglibAudioSummary, TaglibError> {
        self.read(
            TaglibRequest::ReadTagsAndProperties { path: path.into() },
            options,
            |response, _| match response {
                TaglibResponse::TagsAndProperties { summary } => Ok(summary),
                _ => Err(wrong_response()),
            },
        )
    }

    fn read_metadata(&self, path: &Path) -> Result<TaglibMetadata, TaglibError> {
        self.read(
            TaglibRequest::ReadMetadata { path: path.into() },
            TaglibCallOptions::default(),
            decode_metadata,
        )
    }

    fn write_metadata(
        &self,
        path: &Path,
        properties: Option<&BTreeMap<String, Vec<String>>>,
        pictures: Option<&[TaglibPictureInput]>,
        id3v2_version: Option<i32>,
    ) -> Result<TaglibWriteResult, TaglibError> {
        self.pool.call(
            TaskClass::Write,
            TaglibCallOptions::default(),
            write_request(path, properties, pictures, id3v2_version)?,
            decode_write,
        )
    }

    fn write_metadata_and_read(
        &self,
        path: &Path,
        properties: Option<&BTreeMap<String, Vec<String>>>,
        pictures: Option<&[TaglibPictureInput]>,
        id3v2_version: Option<i32>,
    ) -> Result<(TaglibWriteResult, TaglibMetadata), TaglibError> {
        let write = write_request(path, properties, pictures, id3v2_version)?;
        let read = Frame {
            header: TaglibRequest::ReadMetadata { path: path.into() },
            blob: Vec::new(),
        };
        self.pool.with_worker(
            TaskClass::Write,
            TaglibCallOptions::default(),
            |io, start, timeout| {
                // Edit journaling needs this readback even when shutdown has closed the pool.
                let written = match exchange(io, start, timeout, write, decode_write)? {
                    Ok(written) => written,
                    Err(error) => return Ok(Err(error)),
                };
                let metadata = exchange(io, start, timeout, read, decode_metadata)?;
                Ok(metadata.map(|metadata| (written, metadata)))
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_checkout_bypasses_background_capacity_and_waiters() {
        let mut state = PoolState::default();
        assert!(state.can_checkout(1, TaglibPriority::Background));
        state.active.insert(
            0,
            ActiveWorker {
                class: TaskClass::Read,
                priority: TaglibPriority::Background,
                child: None,
            },
        );
        assert!(!state.can_checkout(2, TaglibPriority::Background));
        assert!(state.can_checkout(2, TaglibPriority::Interactive));
        assert!(!state.can_checkout(1, TaglibPriority::Interactive));
        assert!(state.can_checkout(3, TaglibPriority::Background));
        state.waiting_interactive = 1;
        assert!(!state.can_checkout(3, TaglibPriority::Background));
        assert!(state.can_checkout(3, TaglibPriority::Interactive));
    }
}
