#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use rv_app::worker::{TaglibRequest, execute_taglib, serve_spectrogram_streaming, serve_taglib};
use rv_audio::{AudioDecodeError, AudioDecodeErrorCode, compute_spectrogram_streaming};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct FaultConfig {
    markers: PathBuf,
    rules: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
struct Rule {
    operation: String,
    file: String,
    effect: Effect,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Effect {
    Crash,
    Hang,
    OversizedFrame,
    DelayMs(u64),
    WaitFor(PathBuf),
    SlowChunks,
}

impl FaultConfig {
    fn record(
        &self,
        sequence: &mut u64,
        operation: &str,
        path: &Path,
    ) -> io::Result<Option<&Effect>> {
        let file = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
        let pid = std::process::id();
        fs::create_dir(
            self.markers
                .join(format!("{pid}-{sequence}-{operation}-{file}")),
        )?;
        *sequence += 1;
        Ok(self.rules.iter().find_map(|rule| {
            let matches = rule
                .file
                .strip_suffix('*')
                .map_or(rule.file == file, |prefix| file.starts_with(prefix));
            (rule.operation == operation && matches).then_some(&rule.effect)
        }))
    }
}

fn apply_effect(
    effect: Option<&Effect>,
    path: &Path,
    chunks: Option<&AtomicU64>,
) -> io::Result<()> {
    match effect {
        Some(Effect::Crash) => {
            // Model a native write crashing after corrupting its staging file.
            if path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with(".rv-edit-") || name.contains(".rv-tmp-"))
            {
                fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(path)?;
            }
            std::process::exit(134);
        }
        Some(Effect::Hang) => hang(),
        Some(Effect::OversizedFrame) => {
            let mut output = io::stdout().lock();
            output.write_all(&u32::MAX.to_le_bytes())?;
            output.flush()?;
            hang();
        }
        Some(Effect::DelayMs(ms)) => thread::sleep(Duration::from_millis(*ms)),
        Some(Effect::WaitFor(release)) => {
            while !release.try_exists()? {
                thread::sleep(Duration::from_millis(10));
            }
        }
        Some(Effect::SlowChunks) => {
            let chunks =
                chunks.ok_or_else(|| io::Error::other("Expected a spectrogram request"))?;
            for _ in 0..12 {
                chunks.fetch_add(1, Ordering::Relaxed);
                thread::sleep(Duration::from_millis(60));
            }
        }
        None => {}
    }
    Ok(())
}

fn hang() -> ! {
    loop {
        thread::park();
    }
}

fn run_fault_worker(config_path: &Path, mode: &OsStr) -> io::Result<()> {
    let config: FaultConfig = serde_json::from_slice(&fs::read(config_path)?)?;
    let mut sequence = 0;
    match mode.to_str() {
        Some("taglib") => serve_taglib(|frame| {
            let (operation, path) = match &frame.header {
                TaglibRequest::ReadSummaryWithCoverHash { path } => ("summary", path),
                TaglibRequest::ReadPrimaryCover { path } => ("cover", path),
                TaglibRequest::ReadTagsAndProperties { path } => ("tags", path),
                TaglibRequest::ReadMetadata { path } => ("metadata", path),
                TaglibRequest::WriteMetadata { path, .. } => ("write", path),
            };
            let path = PathBuf::from(path.clone());
            config
                .record(&mut sequence, operation, &path)
                .and_then(|effect| apply_effect(effect, &path, None))
                .map_err(|error| rv_taglib::TaglibError {
                    kind: rv_taglib::TaglibErrorKind::Io,
                    message: error.to_string(),
                })?;
            execute_taglib(frame)
        }),
        Some("spectrogram") => {
            fs::create_dir(
                config
                    .markers
                    .join(format!("{}-0-spawn-spectrogram", std::process::id())),
            )?;
            serve_spectrogram_streaming(
                Duration::from_millis(50),
                |request, cancel, mut progress, mut batch, chunks| {
                    let path = &request.file_path;
                    config
                        .record(&mut sequence, "spectrogram", path)
                        .and_then(|effect| {
                            if matches!(effect, Some(Effect::SlowChunks))
                                && request.expected_duration_ms.is_some()
                            {
                                return Err(io::Error::other(
                                    "Expected unknown spectrogram duration",
                                ));
                            }
                            apply_effect(effect, path, Some(chunks))
                        })
                        .map_err(|error| {
                            AudioDecodeError::new(AudioDecodeErrorCode::Io, error.to_string())
                        })?;
                    compute_spectrogram_streaming(
                        request,
                        cancel,
                        &mut progress,
                        &mut batch,
                        Some(chunks),
                    )
                },
            )
        }
        _ => Err(io::Error::other(
            "Expected --worker taglib or --worker spectrogram",
        )),
    }
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new("--test-fault-config")) {
        std::process::exit(rv_app::worker::run_worker_from_args());
    }
    let result = match (args.next(), args.next(), args.next(), args.next()) {
        (Some(path), Some(flag), Some(mode), None) if flag == "--worker" => {
            run_fault_worker(Path::new(&path), &mode)
        }
        _ => Err(io::Error::other(
            "Expected --test-fault-config <path> --worker <mode>",
        )),
    };
    if let Err(error) = result {
        let _ = writeln!(io::stderr().lock(), "Reelvox worker: {error}");
        std::process::exit(1);
    }
}
