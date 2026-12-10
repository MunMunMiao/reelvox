#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufReader, BufWriter, Read};
use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use super::protocol::{
    Frame, PROTOCOL_VERSION, WireHeader, WorkerOutput, invalid_frame, read_frame, write_frame,
};
use super::resolve::{WorkerExecutable, worker_command};

const STDERR_TAIL_BYTES: usize = 8 * 1024;
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) struct WorkerChild {
    child: Mutex<Child>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    pid: u32,
    interrupted: AtomicBool,
    wake_after_kill: Box<dyn Fn() + Send + Sync>,
}

impl fmt::Debug for WorkerChild {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkerChild")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl WorkerChild {
    pub(super) fn is_running(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }

    pub(super) fn kill_and_reap(&self) -> io::Result<ExitStatus> {
        let mut child = lock(&self.child);
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        // An exit between try_wait and kill is harmless; wait still collects the status.
        child.kill().or_else(|error| match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            _ => Err(error),
        })?;
        child.wait()
    }

    pub(super) fn finish(&self, grace: Duration) -> io::Result<ExitStatus> {
        let start = Instant::now();
        loop {
            if let Some(status) = lock(&self.child).try_wait()? {
                return Ok(status);
            }
            let remaining = grace.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return self.kill_and_reap();
            }
            thread::sleep(remaining.min(EXIT_POLL_INTERVAL));
        }
    }

    pub(super) fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
        let _ = self.kill_and_reap();
        (self.wake_after_kill)();
    }

    pub(super) fn warn_failure(&self, message: &str) {
        let exit = self.kill_and_reap();
        let stderr: Vec<_> = lock(&self.stderr).iter().copied().collect();
        tracing::warn!(
            pid = self.pid,
            ?exit,
            stderr = %String::from_utf8_lossy(&stderr),
            "{message}"
        );
    }
}

impl Drop for WorkerChild {
    fn drop(&mut self) {
        let _ = self.kill_and_reap();
    }
}

type WorkerEvent<H> = io::Result<Frame<WorkerOutput<H>>>;

#[derive(Debug)]
pub(super) struct WorkerIo<Q, H> {
    pub(super) child: Arc<WorkerChild>,
    input: Option<mpsc::SyncSender<Frame<Q>>>,
    events: mpsc::Receiver<WorkerEvent<H>>,
}

impl<Q: WireHeader + Send + 'static, H: WireHeader + Send + 'static> WorkerIo<Q, H> {
    pub(super) fn spawn(executable: &WorkerExecutable, mode: &str) -> io::Result<Self> {
        let (send_event, events) = mpsc::sync_channel(1);
        let on_kill = send_event.clone();
        let child = worker_command(executable, mode).spawn()?;
        let child = Arc::new(WorkerChild {
            pid: child.id(),
            child: Mutex::new(child),
            stderr: Arc::default(),
            interrupted: AtomicBool::new(false),
            wake_after_kill: Box::new(move || {
                let _ = on_kill.try_send(Err(interrupted()));
            }),
        });
        let (stdin, stdout, stderr) = {
            let mut process = lock(&child.child);
            (
                process
                    .stdin
                    .take()
                    .ok_or_else(|| invalid_frame("Worker stdin is missing"))?,
                process
                    .stdout
                    .take()
                    .ok_or_else(|| invalid_frame("Worker stdout is missing"))?,
                process
                    .stderr
                    .take()
                    .ok_or_else(|| invalid_frame("Worker stderr is missing"))?,
            )
        };
        let stderr_tail = Arc::clone(&child.stderr);
        thread::Builder::new()
            .name("rv-worker-stderr".into())
            .spawn(move || {
                let mut stderr = BufReader::new(stderr);
                let mut buffer = [0; STDERR_TAIL_BYTES];
                loop {
                    match stderr.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(len) => {
                            let mut tail = lock(&stderr_tail);
                            let excess = (tail.len() + len).saturating_sub(STDERR_TAIL_BYTES);
                            tail.drain(..excess);
                            tail.extend(&buffer[..len]);
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;

        let (input, requests) = mpsc::sync_channel::<Frame<Q>>(1);
        let write_errors = send_event.clone();
        // A blocked pipe write must never extend the caller's deadline.
        thread::Builder::new()
            .name("rv-worker-input".into())
            .spawn(move || {
                let mut stdin = BufWriter::new(stdin);
                while let Ok(frame) = requests.recv() {
                    if let Err(error) = write_frame(&mut stdin, &frame.header, &frame.blob) {
                        let _ = write_errors.send(Err(error));
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("rv-worker-output".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                loop {
                    let event = match read_frame(&mut stdout) {
                        Ok(Some(event)) => event,
                        Ok(None) => {
                            let _ = send_event.send(Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "Worker closed stdout",
                            )));
                            break;
                        }
                        Err(error) => {
                            let _ = send_event.send(Err(error));
                            break;
                        }
                    };
                    if send_event.send(Ok(event)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            child,
            input: Some(input),
            events,
        })
    }

    pub(super) fn send(&self, frame: Frame<Q>) -> io::Result<()> {
        if self.child.interrupted.load(Ordering::Acquire) {
            return Err(interrupted());
        }
        self.input
            .as_ref()
            .ok_or_else(|| invalid_frame("Worker input is closed"))?
            .try_send(frame)
            .map_err(|error| invalid_frame(error.to_string()))
    }

    pub(super) fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<WorkerEvent<H>, mpsc::RecvTimeoutError> {
        if self.child.interrupted.load(Ordering::Acquire) {
            return Ok(Err(interrupted()));
        }
        self.events.recv_timeout(timeout)
    }

    pub(super) fn validate_ready(&self, frame: Frame<WorkerOutput<H>>) -> io::Result<()> {
        match frame.header {
            WorkerOutput::Ready {
                protocol_version: PROTOCOL_VERSION,
                pid,
            } if pid == self.child.pid => Ok(()),
            _ => Err(invalid_frame("Invalid worker startup handshake")),
        }
    }

    pub(super) fn close_input(&mut self) {
        self.input = None;
    }

    pub(super) fn finish(&mut self, grace: Duration) -> io::Result<ExitStatus> {
        self.close_input();
        self.child.finish(grace)
    }
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Worker was shut down")
}
