//! Process isolation for TagLib and offline spectrogram analysis.

#![forbid(unsafe_code)]

mod process;
mod protocol;
mod resolve;
mod server;
mod spectrogram_worker;
mod taglib_pool;

use std::sync::Arc;
use std::time::Duration;

use rv_taglib::TaglibExecutor;

pub use resolve::{WorkerExecutable, WorkerMode};
pub use server::{maybe_run_worker_from_args, run_worker_from_args};
// Reused by the standalone worker binary, which owns its own CLI and request handlers.
#[doc(hidden)]
pub use protocol::{Frame, MetadataHeader, PictureHeader, TaglibRequest, TaglibResponse, WirePath};
#[doc(hidden)]
pub use server::{execute_taglib, serve_spectrogram, serve_spectrogram_streaming, serve_taglib};

use resolve::resolve_worker_executable;
use spectrogram_worker::SpectrogramWorkerRunner;
use taglib_pool::{SubprocessTaglibExecutor, TaglibWorkerPool};

const SPECTROGRAM_CANCEL_GRACE: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub struct WorkerPoolConfig {
    pub max_workers: usize,
    pub idle_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub startup_timeout: Duration,
    pub write_shutdown_grace: Duration,
    pub spectrogram_max_concurrent: usize,
    pub spectrogram_no_progress_timeout: Duration,
    pub spectrogram_max_duration: Duration,
}

impl Default for WorkerPoolConfig {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map_or(4, |count| count.get());
        Self {
            max_workers: cpus.clamp(2, 8),
            idle_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(15),
            write_timeout: Duration::from_secs(30),
            startup_timeout: Duration::from_secs(5),
            write_shutdown_grace: Duration::from_secs(3),
            spectrogram_max_concurrent: (cpus / 2).clamp(2, 4),
            spectrogram_no_progress_timeout: Duration::from_secs(60),
            spectrogram_max_duration: Duration::from_secs(10 * 60),
        }
    }
}

#[derive(Debug)]
pub struct WorkerSupervisor {
    subprocess: Option<SubprocessWorkers>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkerCounts {
    pub taglib: usize,
    pub spectrogram: usize,
}

#[derive(Debug)]
struct SubprocessWorkers {
    taglib: Arc<TaglibWorkerPool>,
    spectrogram: Arc<SpectrogramWorkerRunner>,
}

impl WorkerSupervisor {
    pub fn open(
        mode: WorkerMode,
        executable: Option<WorkerExecutable>,
        config: WorkerPoolConfig,
    ) -> Result<Self, crate::AppError> {
        if mode == WorkerMode::InProcess {
            return Ok(Self { subprocess: None });
        }
        if config.max_workers == 0 || config.spectrogram_max_concurrent == 0 {
            return Err(crate::AppError::Rpc(crate::error::internal_error(
                "Worker concurrency limits must be positive",
            )));
        }
        let executable = resolve_worker_executable(executable)
            .map_err(|error| crate::AppError::Rpc(crate::error::internal_error(error)))?;
        let taglib =
            TaglibWorkerPool::new(executable.clone(), config.clone()).map_err(|error| {
                crate::AppError::Rpc(crate::error::internal_error(format!(
                    "Cannot start TagLib idle reaper: {error}"
                )))
            })?;
        Ok(Self {
            subprocess: Some(SubprocessWorkers {
                taglib: Arc::new(taglib),
                spectrogram: Arc::new(SpectrogramWorkerRunner::new(executable, config)),
            }),
        })
    }

    pub fn taglib_executor(&self) -> Option<Arc<dyn TaglibExecutor>> {
        self.subprocess.as_ref().map(|workers| {
            Arc::new(SubprocessTaglibExecutor {
                pool: Arc::clone(&workers.taglib),
            }) as Arc<dyn TaglibExecutor>
        })
    }

    pub(crate) fn spectrogram_runner(&self) -> Option<Arc<SpectrogramWorkerRunner>> {
        self.subprocess
            .as_ref()
            .map(|workers| Arc::clone(&workers.spectrogram))
    }

    pub(crate) fn prewarm_spectrogram(&self) {
        if let Some(workers) = &self.subprocess {
            workers.spectrogram.prewarm();
        }
    }

    pub fn shutdown(&self) {
        if let Some(workers) = &self.subprocess {
            workers.spectrogram.shutdown();
            workers.taglib.shutdown();
        }
    }

    pub fn worker_counts(&self) -> WorkerCounts {
        match &self.subprocess {
            Some(workers) => WorkerCounts {
                taglib: workers.taglib.live_count(),
                spectrogram: workers.spectrogram.live_count(),
            },
            None => WorkerCounts {
                taglib: 0,
                spectrogram: 0,
            },
        }
    }
}

impl Drop for WorkerSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use rv_audio::{AudioDecodeErrorCode, DecodeCancelToken, SpectrogramRequest, WindowKind};

    use super::*;

    #[test]
    fn modes_use_explicit_workers_and_start_without_children() {
        let in_process =
            WorkerSupervisor::open(WorkerMode::InProcess, None, WorkerPoolConfig::default())
                .unwrap();
        assert!(in_process.taglib_executor().is_none());
        assert!(in_process.spectrogram_runner().is_none());

        let executable = WorkerExecutable {
            program: "unused".into(),
            prefix_args: vec![],
        };
        let workers = WorkerSupervisor::open(
            WorkerMode::Subprocess,
            Some(executable),
            WorkerPoolConfig::default(),
        )
        .unwrap();
        assert!(workers.taglib_executor().is_some());
        assert_eq!(
            workers.worker_counts(),
            WorkerCounts {
                taglib: 0,
                spectrogram: 0
            }
        );
        let cancel = DecodeCancelToken::new();
        cancel.cancel();
        let request = SpectrogramRequest {
            file_path: "unused.wav".into(),
            ffmpeg_path: None,
            ffprobe_path: None,
            source_sample_rate: None,
            source_channels: None,
            start_ms: None,
            duration_ms: None,
            expected_duration_ms: None,
            fft_size: 512,
            window: WindowKind::Hann,
            max_columns: 64,
            subtrack: None,
        };
        let error = workers
            .spectrogram_runner()
            .unwrap()
            .analyze(&request, &cancel, &mut |_| {
                panic!("a cancelled analysis must not start");
            })
            .unwrap_err();
        assert_eq!(error.code, AudioDecodeErrorCode::Cancelled);
        workers.shutdown();
        let error = workers
            .taglib_executor()
            .unwrap()
            .read_metadata(&request.file_path)
            .unwrap_err();
        assert_eq!(error.kind(), rv_taglib::TaglibErrorKind::Io);
    }
}
