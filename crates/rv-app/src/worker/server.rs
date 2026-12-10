#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::io::{self, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use rv_audio::{
    AudioDecodeError, AudioDecodeErrorCode, DecodeCancelToken, SpectrogramColumnBatch,
    SpectrogramData, SpectrogramRequest, compute_spectrogram_streaming,
};
use rv_core::hash::cover_hash;
use rv_taglib::{
    TaglibError, TaglibErrorKind, read_audio_metadata, read_audio_metadata_streaming_cover,
    read_audio_tags_and_properties, write_audio_metadata_parts,
};

use super::SPECTROGRAM_CANCEL_GRACE;
use super::process::lock;
use super::protocol::{
    Frame, MetadataHeader, PROTOCOL_VERSION, PictureHeader, SpectrogramBatchHeader,
    SpectrogramHeader, SpectrogramWorkerEvent, SpectrogramWorkerRequest, TaglibRequest,
    TaglibResponse, WireHeader, WorkerOutput, read_frame, write_frame,
};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);

/// Runs a worker only when the first CLI argument is `--worker`.
pub fn maybe_run_worker_from_args() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--worker")) {
        return None;
    }
    let result = match (
        args.next().as_deref().and_then(std::ffi::OsStr::to_str),
        args.next(),
    ) {
        (Some("taglib"), None) => serve_taglib(execute_taglib),
        (Some("spectrogram"), None) => serve_spectrogram_streaming(
            HEARTBEAT_INTERVAL,
            |request, cancel, mut progress, mut batch, chunks| {
                compute_spectrogram_streaming(
                    request,
                    cancel,
                    &mut progress,
                    &mut batch,
                    Some(chunks),
                )
            },
        ),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected --worker taglib or --worker spectrogram",
        )),
    };
    match result {
        Ok(()) => Some(0),
        Err(error) => {
            log_error(&error);
            Some(1)
        }
    }
}

pub fn run_worker_from_args() -> i32 {
    maybe_run_worker_from_args().unwrap_or_else(|| {
        let _ = writeln!(
            io::stderr().lock(),
            "Expected --worker taglib or --worker spectrogram"
        );
        1
    })
}

fn log_error(error: &io::Error) {
    let _ = writeln!(io::stderr().lock(), "Reelvox worker: {error}");
}

fn ready<H: WireHeader>(output: &mut impl Write) -> io::Result<()> {
    write_frame(
        output,
        &WorkerOutput::<H>::Ready {
            protocol_version: PROTOCOL_VERSION,
            pid: std::process::id(),
        },
        &[],
    )
}

/// Serves TagLib requests over stdio using the given request executor.
pub fn serve_taglib(
    mut execute: impl FnMut(Frame<TaglibRequest>) -> Result<(TaglibResponse, Vec<u8>), TaglibError>,
) -> io::Result<()> {
    let (send, requests) = mpsc::sync_channel(1);
    let busy = Arc::new(AtomicBool::new(false));
    let reader_busy = Arc::clone(&busy);
    thread::Builder::new()
        .name("rv-worker-stdin".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                match read_frame::<TaglibRequest>(&mut input) {
                    Ok(Some(frame)) => {
                        // Never wait on the execution thread. If FFI hangs, this thread still sees EOF.
                        if reader_busy.swap(true, Ordering::AcqRel) || send.try_send(frame).is_err()
                        {
                            std::process::exit(1);
                        }
                    }
                    Ok(None) => std::process::exit(i32::from(reader_busy.load(Ordering::Acquire))),
                    Err(error) => {
                        log_error(&error);
                        std::process::exit(1);
                    }
                }
            }
        })?;

    let mut output = BufWriter::new(io::stdout().lock());
    ready::<TaglibResponse>(&mut output)?;
    while let Ok(frame) = requests.recv() {
        let (response, blob) = execute(frame).unwrap_or_else(|error| {
            (
                TaglibResponse::Error {
                    kind: error.kind,
                    message: error.message,
                },
                Vec::new(),
            )
        });
        // The peer can send another request as soon as it reads the complete response.
        busy.store(false, Ordering::Release);
        write_frame(&mut output, &WorkerOutput::Response(response), &blob)?;
    }
    Ok(())
}

pub fn execute_taglib(
    frame: Frame<TaglibRequest>,
) -> Result<(TaglibResponse, Vec<u8>), TaglibError> {
    let malformed = |error: io::Error| TaglibError {
        kind: TaglibErrorKind::InvalidInput,
        message: error.to_string(),
    };
    let response = match frame.header {
        TaglibRequest::ReadSummaryWithCoverHash { path } => {
            let (summary, cover_hash) =
                read_audio_metadata_streaming_cover(&PathBuf::from(path), |bytes, _| {
                    cover_hash(bytes)
                })?;
            TaglibResponse::SummaryWithCoverHash {
                summary,
                cover_hash,
            }
        }
        TaglibRequest::ReadPrimaryCover { path } => {
            let (summary, cover) =
                read_audio_metadata_streaming_cover(&PathBuf::from(path), |bytes, mime| {
                    (bytes.to_vec(), mime.to_owned())
                })?;
            let (blob, mime) =
                cover.map_or_else(|| (Vec::new(), None), |(bytes, mime)| (bytes, Some(mime)));
            return Ok((
                TaglibResponse::PrimaryCover {
                    summary,
                    mime,
                    byte_len: blob.len(),
                },
                blob,
            ));
        }
        TaglibRequest::ReadTagsAndProperties { path } => {
            let summary = read_audio_tags_and_properties(&PathBuf::from(path))?;
            TaglibResponse::TagsAndProperties { summary }
        }
        TaglibRequest::ReadMetadata { path } => {
            let metadata = read_audio_metadata(&PathBuf::from(path))?;
            let (header, blob) = MetadataHeader::pack(metadata).map_err(malformed)?;
            return Ok((TaglibResponse::Metadata(header), blob));
        }
        TaglibRequest::WriteMetadata {
            path,
            properties,
            picture_metas,
            id3v2_version,
        } => {
            let pictures = picture_metas
                .map(|headers| PictureHeader::unpack_inputs(headers, &frame.blob))
                .transpose()
                .map_err(malformed)?;
            TaglibResponse::WriteResult(write_audio_metadata_parts(
                &PathBuf::from(path),
                properties.as_ref(),
                pictures.as_deref(),
                id3v2_version,
            )?)
        }
    };
    Ok((response, Vec::new()))
}

/// Serves one spectrogram request over stdio with progress and chunk-driven heartbeats.
pub fn serve_spectrogram(
    heartbeat_interval: Duration,
    analyze: impl FnOnce(
        &SpectrogramRequest,
        &DecodeCancelToken,
        &mut dyn FnMut(f32),
        &AtomicU64,
    ) -> Result<SpectrogramData, AudioDecodeError>,
) -> io::Result<()> {
    serve_spectrogram_streaming(
        heartbeat_interval,
        |request, cancel, progress, _on_batch, chunks| analyze(request, cancel, progress, chunks),
    )
}

/// Serves one spectrogram request over stdio with streaming column batches, progress, and
/// chunk-driven heartbeats.
pub fn serve_spectrogram_streaming(
    heartbeat_interval: Duration,
    analyze: impl FnOnce(
        &SpectrogramRequest,
        &DecodeCancelToken,
        &mut dyn FnMut(f32),
        &mut dyn FnMut(SpectrogramColumnBatch),
        &AtomicU64,
    ) -> Result<SpectrogramData, AudioDecodeError>,
) -> io::Result<()> {
    let (send, request) = mpsc::sync_channel(1);
    let cancel = DecodeCancelToken::new();
    let reader_cancel = cancel.clone();
    thread::Builder::new()
        .name("rv-worker-stdin".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            match read_frame::<SpectrogramWorkerRequest>(&mut input) {
                Ok(Some(frame)) => {
                    if send.try_send(frame.header).is_err() {
                        std::process::exit(1);
                    }
                }
                Ok(None) => std::process::exit(0),
                Err(error) => {
                    log_error(&error);
                    std::process::exit(1);
                }
            }
            // A one-shot worker accepts exactly one request. EOF cancels even during a stalled decode.
            let _ = input.read_exact(&mut [0]);
            reader_cancel.cancel();
            thread::sleep(SPECTROGRAM_CANCEL_GRACE);
            std::process::exit(1);
        })?;

    let output = Arc::new(Mutex::new(BufWriter::new(io::stdout())));
    ready::<SpectrogramWorkerEvent>(&mut *lock(&output))?;
    let SpectrogramWorkerRequest::Analyze(request) = request.recv().map_err(io::Error::other)?;

    let chunks = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicBool::new(false));
    let heartbeat = {
        let chunks = Arc::clone(&chunks);
        let done = Arc::clone(&done);
        let output = Arc::clone(&output);
        let cancel = cancel.clone();
        thread::Builder::new()
            .name("rv-worker-heartbeat".into())
            .spawn(move || {
                let mut previous = 0;
                while !done.load(Ordering::Acquire) {
                    thread::park_timeout(heartbeat_interval);
                    let current = chunks.load(Ordering::Relaxed);
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    if current != previous
                        && let Err(error) = emit(&output, SpectrogramWorkerEvent::Heartbeat, &[])
                    {
                        log_error(&error);
                        cancel.cancel();
                        break;
                    }
                    previous = current;
                }
            })?
    };

    let analysis = (|| {
        emit(
            &output,
            SpectrogramWorkerEvent::Progress { fraction: 0.0 },
            &[],
        )?;
        let mut last_progress = 0.0;
        let write_error = RefCell::new(None::<io::Error>);
        let result = analyze(
            &request.into(),
            &cancel,
            &mut |fraction| {
                if (fraction - last_progress >= 0.01 || fraction == 1.0)
                    && write_error.borrow().is_none()
                {
                    last_progress = fraction;
                    if let Err(error) =
                        emit(&output, SpectrogramWorkerEvent::Progress { fraction }, &[])
                    {
                        *write_error.borrow_mut() = Some(error);
                        cancel.cancel();
                    }
                }
            },
            &mut |batch| {
                if write_error.borrow().is_some() {
                    return;
                }
                let frame = SpectrogramBatchHeader::pack(batch).and_then(|(header, blob)| {
                    emit(&output, SpectrogramWorkerEvent::Columns(header), &blob)
                });
                if let Err(error) = frame {
                    *write_error.borrow_mut() = Some(error);
                    cancel.cancel();
                }
            },
            &chunks,
        );
        match write_error.into_inner() {
            Some(error) => Err(error),
            None => Ok(result),
        }
    })();
    done.store(true, Ordering::Release);
    heartbeat.thread().unpark();
    heartbeat
        .join()
        .map_err(|_| io::Error::other("Worker heartbeat thread failed"))?;

    let encoded = analysis?.and_then(|data| {
        if data.columns() == 0 {
            return Err(AudioDecodeError::new(
                AudioDecodeErrorCode::Decode,
                "Audio stream produced no samples for analysis",
            ));
        }
        SpectrogramHeader::pack(data)
            .map_err(|error| AudioDecodeError::new(AudioDecodeErrorCode::Decode, error.to_string()))
    });
    match encoded {
        Ok((header, blob)) => emit(&output, SpectrogramWorkerEvent::Completed(header), &blob),
        Err(error) => emit(
            &output,
            SpectrogramWorkerEvent::Failed {
                code: error.code,
                message: error.message,
            },
            &[],
        ),
    }
}

fn emit(
    output: &Mutex<BufWriter<io::Stdout>>,
    event: SpectrogramWorkerEvent,
    blob: &[u8],
) -> io::Result<()> {
    write_frame(&mut *lock(output), &WorkerOutput::Response(event), blob)
}
