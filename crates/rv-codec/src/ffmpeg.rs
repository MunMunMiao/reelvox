//! FFmpeg sidecar decoder outputting native bit depth (`s16le`/`s24le`/`s32le`/`f32le`/`f64le`)
//! without altering sample rate (`-ar` is never passed).
//!
//! `rv-codec` never searches `PATH` or environment variables for `ffmpeg` or `ffprobe`; callers
//! inject paths explicitly via [`CodecOpenOptions`](crate::CodecOpenOptions).

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, UNIX_EPOCH};

use rv_core::{AudioSampleFormat, AudioStreamSpec, DecoderBackendId};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, oneshot};
use tokio::time::{Instant, timeout_at};

use crate::buffer::{AudioDecoder, LogicalTrackSource, SampleBuffer, resolve_cue_bounds};
use crate::cancel::DecodeCancelToken;
use crate::dts_guard::WavBitstreamKind;
use crate::error::CodecError;

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PROBE_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PROBE_CACHE_ENTRIES: usize = 256;

const POST_EXIT_STDOUT_DRAIN_GRACE: Duration = Duration::from_secs(2);
const PIPE_READ_CHUNK_BYTES: usize = 64 * 1024;
const PCM_CHANNEL_CAPACITY: usize = 16;
const HYBRID_SEEK_PREROLL_SECS: u64 = 2;

static GLOBAL_FFMPEG_SPAWNED: AtomicU64 = AtomicU64::new(0);
static GLOBAL_FFMPEG_REAPED: AtomicU64 = AtomicU64::new(0);
static GLOBAL_FFMPEG_ACTIVE: AtomicU64 = AtomicU64::new(0);
static GLOBAL_FFMPEG_FRAMES_DECODED: AtomicU64 = AtomicU64::new(0);

/// Process-wide FFmpeg decoder subprocess and frame counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderTelemetry {
    pub ffmpeg_processes_spawned: u64,
    pub ffmpeg_processes_reaped: u64,
    pub ffmpeg_processes_active: u64,
    pub ffmpeg_frames_decoded: u64,
}

pub fn decoder_telemetry() -> DecoderTelemetry {
    DecoderTelemetry {
        ffmpeg_processes_spawned: GLOBAL_FFMPEG_SPAWNED.load(Ordering::Relaxed),
        ffmpeg_processes_reaped: GLOBAL_FFMPEG_REAPED.load(Ordering::Relaxed),
        ffmpeg_processes_active: GLOBAL_FFMPEG_ACTIVE.load(Ordering::Relaxed),
        ffmpeg_frames_decoded: GLOBAL_FFMPEG_FRAMES_DECODED.load(Ordering::Relaxed),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileStamp {
    len: u64,
    modified_ns: Option<i128>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .map(|t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i128::try_from(d.as_nanos()).unwrap_or(i128::MAX),
            Err(e) => -i128::try_from(e.duration().as_nanos()).unwrap_or(i128::MAX),
        });
    Some(FileStamp {
        len: meta.len(),
        modified_ns,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeCacheKey {
    binary: PathBuf,
    binary_stamp: FileStamp,
    file: PathBuf,
    file_stamp: FileStamp,
    demuxer: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct ProbedStreamInfo {
    spec: AudioStreamSpec,
    source_channels: u16,
    raw_total_frames: Option<u64>,
}

#[derive(Debug, Clone)]
struct SidecarCaps {
    muxers: HashSet<String>,
    demuxers: HashSet<String>,
}

type SidecarCapsMap = HashMap<(PathBuf, Option<FileStamp>), SidecarCaps>;
static SIDECAR_CAPS_CACHE: OnceLock<Mutex<SidecarCapsMap>> = OnceLock::new();

static PROBE_CACHE: LazyLock<Mutex<Vec<(ProbeCacheKey, ProbedStreamInfo)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn cache_get(key: &ProbeCacheKey) -> Option<ProbedStreamInfo> {
    let mut cache = PROBE_CACHE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let pos = cache.iter().position(|(k, _)| k == key)?;
    let entry = cache.remove(pos);
    let info = entry.1.clone();
    cache.push(entry);
    Some(info)
}

fn cache_insert(key: ProbeCacheKey, info: ProbedStreamInfo) {
    let mut cache = PROBE_CACHE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(pos) = cache.iter().position(|(k, _)| k == &key) {
        cache.remove(pos);
    } else if cache.len() >= MAX_PROBE_CACHE_ENTRIES {
        cache.remove(0);
    }
    cache.push((key, info));
}

/// FFmpeg child-process decoder implementing [`AudioDecoder`].
#[derive(Debug)]
pub struct FfmpegSidecarDecoder {
    path: PathBuf,
    ffmpeg_path: PathBuf,
    ffprobe_path: Option<PathBuf>,
    spec: AudioStreamSpec,
    source_channels: u16,
    wav_bitstream: Option<WavBitstreamKind>,
    cue_start_frame: u64,
    cue_end_frame: Option<u64>,
    logical_total_frames: Option<u64>,
    current_rel_frame: u64,
    cancel: Option<DecodeCancelToken>,
    stream: Option<FfmpegStreamHandle>,
    carry: Vec<u8>,
    pending: Option<(SampleBuffer, usize)>,
    skip_frames_remaining: u64,
    remaining_frames_cap: Option<u64>,
    eof: bool,
}

struct FfmpegStreamHandle {
    rx: mpsc::Receiver<Vec<u8>>,
    recycle_tx: mpsc::SyncSender<Vec<u8>>,
    slot_freed: Arc<Notify>,
    stop_tx: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<Result<(), CodecError>>>,
}

impl std::fmt::Debug for FfmpegStreamHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfmpegStreamHandle")
            .field("active", &self.worker.is_some())
            .finish()
    }
}

impl FfmpegStreamHandle {
    fn shutdown(&mut self) -> Result<(), CodecError> {
        self.stop_tx.take();
        if let Some(worker) = self.worker.take() {
            return worker
                .join()
                .map_err(|_| CodecError::io("FFmpeg worker thread panicked"))?;
        }
        Ok(())
    }
}

impl Drop for FfmpegStreamHandle {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl FfmpegSidecarDecoder {
    /// Opens an audio track via the injected FFmpeg (and optional FFprobe) sidecar.
    pub fn open(
        source: &LogicalTrackSource,
        ffmpeg_path: Option<&Path>,
        ffprobe_path: Option<&Path>,
        known_spec: Option<&AudioStreamSpec>,
        wav_bitstream: Option<WavBitstreamKind>,
        cancel: Option<DecodeCancelToken>,
    ) -> Result<Self, CodecError> {
        if cancel.as_ref().is_some_and(DecodeCancelToken::is_cancelled) {
            return Err(CodecError::cancelled("FFmpeg decode cancelled before open"));
        }
        let Some(ffmpeg_path) = ffmpeg_path else {
            return Err(CodecError::sidecar_unavailable(
                "FFmpeg sidecar path is not configured",
            ));
        };
        let abs_path = std::path::absolute(&source.path).unwrap_or_else(|_| source.path.clone());
        let meta = std::fs::metadata(&abs_path).map_err(|err| {
            CodecError::io(format!(
                "Cannot access audio file {}: {err}",
                abs_path.display()
            ))
        })?;
        if !meta.is_file() {
            return Err(CodecError::io("Audio source must be a regular file"));
        }

        let caps = probe_sidecar_caps(ffmpeg_path)?;
        if let Some(kind) = wav_bitstream {
            let demuxer = kind.ffmpeg_demuxer();
            if !caps.demuxers.contains(demuxer) {
                return Err(CodecError::unsupported_bitstream_in_wav(format!(
                    "FFmpeg sidecar lacks '{demuxer}' demuxer required for wrapped bitstream in WAV"
                )));
            }
        }

        let mut probed = if wav_bitstream.is_none()
            && let Some(known) = known_spec
        {
            let channels = known.channels.max(1);
            let out_ch = channels.min(8);
            ProbedStreamInfo {
                spec: AudioStreamSpec {
                    sample_rate: known.sample_rate.max(1),
                    channels: out_ch,
                    sample_format: known.sample_format,
                    bits_per_sample: known.bits_per_sample,
                },
                source_channels: channels,
                raw_total_frames: None,
            }
        } else {
            probe_stream_blocking(
                &abs_path,
                ffmpeg_path,
                ffprobe_path,
                wav_bitstream.map(WavBitstreamKind::ffmpeg_demuxer),
            )?
        };

        probed.spec.sample_format = resolve_output_sample_format(probed.spec.sample_format, &caps)?;

        let (cue_start_frame, cue_end_frame) =
            resolve_cue_bounds(source, probed.spec.sample_rate, probed.raw_total_frames);
        let logical_total_frames = cue_end_frame.map(|end| end.saturating_sub(cue_start_frame));

        let mut dec = Self {
            path: abs_path,
            ffmpeg_path: ffmpeg_path.to_path_buf(),
            ffprobe_path: ffprobe_path.map(Path::to_path_buf),
            spec: probed.spec,
            source_channels: probed.source_channels,
            wav_bitstream,
            cue_start_frame,
            cue_end_frame,
            logical_total_frames,
            current_rel_frame: 0,
            cancel,
            stream: None,
            carry: Vec::new(),
            pending: None,
            skip_frames_remaining: 0,
            remaining_frames_cap: None,
            eof: false,
        };

        dec.start_stream_at(0)?;

        // Eagerly prefetch the first decoded chunk so muxer/corrupt-stream errors fail inside
        // `open()` (enabling `DecoderRegistry` auto-fallback) rather than mid-stream.
        let mut first_buf = SampleBuffer::with_format(dec.spec.sample_format);
        let first_frames = dec.read_chunk_internal(&mut first_buf)?;
        if first_frames > 0 {
            dec.pending = Some((first_buf, first_frames));
        }

        Ok(dec)
    }

    fn start_stream_at(&mut self, rel_frame: u64) -> Result<(), CodecError> {
        if let Some(mut old) = self.stream.take() {
            // Reap previous child deterministically before spawning a new one.
            let _ = old.shutdown();
        }
        self.pending = None;
        self.carry.clear();
        self.current_rel_frame = rel_frame;

        if self
            .cancel
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return Err(CodecError::cancelled("FFmpeg decode cancelled"));
        }

        let abs_start = self.cue_start_frame.saturating_add(rel_frame);
        if self.cue_end_frame.is_some_and(|end| abs_start >= end) {
            self.skip_frames_remaining = 0;
            self.remaining_frames_cap = Some(0);
            self.eof = true;
            return Ok(());
        }

        self.eof = false;
        self.remaining_frames_cap = self.cue_end_frame.map(|end| end.saturating_sub(abs_start));

        let sr = u64::from(self.spec.sample_rate.max(1));
        let preroll_frames = HYBRID_SEEK_PREROLL_SECS * sr;
        let (pre_seek_secs, post_seek_secs, skip_frames) = if abs_start <= preroll_frames {
            (None, None, abs_start)
        } else if self.wav_bitstream.is_some() {
            (None, Some(abs_start as f64 / sr as f64), 0)
        } else {
            let pre_frames = abs_start - preroll_frames;
            (
                Some(pre_frames as f64 / sr as f64),
                Some(HYBRID_SEEK_PREROLL_SECS as f64),
                0,
            )
        };
        self.skip_frames_remaining = skip_frames;

        #[cfg(any(target_os = "linux", target_os = "android"))]
        let opened_input = Some("file:/proc/self/fd/0");
        #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
        let opened_input = Some("file:/dev/fd/0");
        #[cfg(not(unix))]
        let opened_input = None;

        let args = build_ffmpeg_args(
            &self.path,
            opened_input,
            self.wav_bitstream,
            self.source_channels,
            self.spec.sample_format,
            pre_seek_secs,
            post_seek_secs,
        );

        let file = open_audio_file(&self.path).map_err(|err| {
            CodecError::io(format!(
                "Cannot open audio file {} for FFmpeg: {err}",
                self.path.display()
            ))
        })?;

        let mut command = Command::new(&self.ffmpeg_path);
        command.args(&args).stdin(Stdio::from(file));
        #[cfg(not(windows))]
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(PCM_CHANNEL_CAPACITY);
        let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(PCM_CHANNEL_CAPACITY);
        let slot_freed = Arc::new(Notify::new());
        let worker_slot_freed = Arc::clone(&slot_freed);
        let (stop_tx, consumer_done) = oneshot::channel();
        let cancel = self.cancel.clone();

        let worker = thread::Builder::new()
            .name("rv-codec-ffmpeg".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                    .map_err(|err| {
                        CodecError::io(format!("Failed to start FFmpeg tokio runtime: {err}"))
                    })?;
                runtime.block_on(run_decoder(
                    command,
                    tx,
                    recycle_rx,
                    worker_slot_freed,
                    cancel.as_ref(),
                    consumer_done,
                ))
            })
            .map_err(|err| {
                CodecError::io(format!("Failed to spawn FFmpeg worker thread: {err}"))
            })?;

        self.stream = Some(FfmpegStreamHandle {
            rx,
            recycle_tx,
            slot_freed,
            stop_tx: Some(stop_tx),
            worker: Some(worker),
        });
        Ok(())
    }
}

impl AudioDecoder for FfmpegSidecarDecoder {
    fn spec(&self) -> &AudioStreamSpec {
        &self.spec
    }

    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::FfmpegSidecar
    }

    fn total_frames(&self) -> Option<u64> {
        self.logical_total_frames
    }

    fn is_dts_in_wav(&self) -> bool {
        self.wav_bitstream.is_some()
    }

    fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        if self
            .cancel
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            self.pending = None;
            if let Some(mut stream) = self.stream.take() {
                let _ = stream.shutdown();
            }
            return Err(CodecError::cancelled("FFmpeg decode cancelled"));
        }
        if let Some((pending_buf, pending_frames)) = self.pending.take() {
            *out = pending_buf;
            return Ok(pending_frames);
        }
        self.read_chunk_internal(out)
    }

    fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
        if self.logical_total_frames.is_none()
            && target_frame > 0
            && let Ok(probed) = probe_stream_blocking(
                &self.path,
                &self.ffmpeg_path,
                self.ffprobe_path.as_deref(),
                self.wav_bitstream.map(WavBitstreamKind::ffmpeg_demuxer),
            )
            && let Some(raw_total) = probed.raw_total_frames
        {
            let clamped_end = self
                .cue_end_frame
                .map_or(raw_total, |end| end.min(raw_total))
                .max(self.cue_start_frame);
            self.cue_end_frame = Some(clamped_end);
            self.logical_total_frames = Some(clamped_end.saturating_sub(self.cue_start_frame));
        }

        let clamped = match self.logical_total_frames {
            Some(total) => target_frame.min(total),
            None => {
                let max_reasonable =
                    u64::from(self.spec.sample_rate.max(1)).saturating_mul(86_400 * 365);
                if target_frame > max_reasonable {
                    self.pending = None;
                    if let Some(mut old) = self.stream.take() {
                        let _ = old.shutdown();
                    }
                    self.eof = true;
                    self.current_rel_frame = target_frame;
                    return Ok(target_frame);
                }
                target_frame
            }
        };
        self.start_stream_at(clamped)?;
        Ok(clamped)
    }
}

impl FfmpegSidecarDecoder {
    fn read_chunk_internal(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
        out.reset_for(self.spec.sample_format);
        if self
            .cancel
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            if let Some(mut stream) = self.stream.take() {
                let _ = stream.shutdown();
            }
            return Err(CodecError::cancelled("FFmpeg decode cancelled"));
        }
        if self.eof || self.remaining_frames_cap == Some(0) {
            self.eof = true;
            if let Some(mut stream) = self.stream.take() {
                let _ = stream.shutdown();
            }
            return Ok(0);
        }

        let channels = usize::from(self.spec.channels.max(1));
        let bytes_per_sample = sample_format_bytes(self.spec.sample_format);
        let frame_bytes = bytes_per_sample * channels;
        if self.carry.capacity() < frame_bytes {
            self.carry.reserve(frame_bytes - self.carry.capacity());
        }

        loop {
            let chunk_opt = {
                let Some(stream) = self.stream.as_ref() else {
                    self.eof = true;
                    return Ok(0);
                };
                match stream.rx.recv() {
                    Ok(chunk) => {
                        stream.slot_freed.notify_one();
                        Some(chunk)
                    }
                    Err(_) => None,
                }
            };

            let Some(chunk) = chunk_opt else {
                self.eof = true;
                if let Some(mut stream) = self.stream.take() {
                    stream.shutdown()?;
                }
                return Ok(0);
            };

            if self
                .cancel
                .as_ref()
                .is_some_and(DecodeCancelToken::is_cancelled)
            {
                if let Some(stream) = self.stream.as_ref() {
                    let _ = stream.recycle_tx.try_send(chunk);
                }
                if let Some(mut stream) = self.stream.take() {
                    let _ = stream.shutdown();
                }
                return Err(CodecError::cancelled("FFmpeg decode cancelled"));
            }

            let mut slice = chunk.as_slice();
            let mut frames_emitted = 0_usize;

            if !self.carry.is_empty() {
                let needed = frame_bytes - self.carry.len();
                if slice.len() < needed {
                    self.carry.extend_from_slice(slice);
                    if let Some(stream) = self.stream.as_ref() {
                        let _ = stream.recycle_tx.try_send(chunk);
                    }
                    continue;
                }
                self.carry.extend_from_slice(&slice[..needed]);
                slice = &slice[needed..];
                if self.skip_frames_remaining > 0 {
                    self.skip_frames_remaining -= 1;
                } else if self.remaining_frames_cap.is_none_or(|cap| cap > 0) {
                    append_pcm_bytes(self.spec.sample_format, &self.carry, out);
                    frames_emitted += 1;
                    if let Some(cap) = &mut self.remaining_frames_cap {
                        *cap -= 1;
                    }
                }
                self.carry.clear();
            }

            let aligned_len = (slice.len() / frame_bytes) * frame_bytes;
            let mut aligned = &slice[..aligned_len];
            let tail = &slice[aligned_len..];
            if !tail.is_empty() {
                self.carry.extend_from_slice(tail);
            }

            if self.skip_frames_remaining > 0 && !aligned.is_empty() {
                let avail_frames = (aligned.len() / frame_bytes) as u64;
                let to_skip = avail_frames.min(self.skip_frames_remaining);
                self.skip_frames_remaining -= to_skip;
                aligned = &aligned[(to_skip as usize * frame_bytes)..];
            }

            if !aligned.is_empty() {
                let avail_frames = (aligned.len() / frame_bytes) as u64;
                let take_frames = match self.remaining_frames_cap {
                    Some(cap) => avail_frames.min(cap) as usize,
                    None => avail_frames as usize,
                };
                if take_frames > 0 {
                    append_pcm_bytes(
                        self.spec.sample_format,
                        &aligned[..take_frames * frame_bytes],
                        out,
                    );
                    frames_emitted += take_frames;
                    if let Some(cap) = &mut self.remaining_frames_cap {
                        *cap -= take_frames as u64;
                    }
                }
            }

            if let Some(stream) = self.stream.as_ref() {
                let _ = stream.recycle_tx.try_send(chunk);
            }

            if self.remaining_frames_cap == Some(0) {
                self.eof = true;
                if let Some(mut stream) = self.stream.take() {
                    let _ = stream.shutdown();
                }
            }

            if frames_emitted > 0 {
                self.current_rel_frame += frames_emitted as u64;
                GLOBAL_FFMPEG_FRAMES_DECODED.fetch_add(frames_emitted as u64, Ordering::Relaxed);
                return Ok(frames_emitted);
            }

            if self.eof {
                return Ok(0);
            }
        }
    }
}

const fn sample_format_bytes(fmt: AudioSampleFormat) -> usize {
    match fmt {
        AudioSampleFormat::S16 => 2,
        AudioSampleFormat::S24 => 3,
        AudioSampleFormat::S32 | AudioSampleFormat::F32 => 4,
        AudioSampleFormat::F64 => 8,
        AudioSampleFormat::Dsd1 => 1,
    }
}

fn append_pcm_bytes(fmt: AudioSampleFormat, bytes: &[u8], out: &mut SampleBuffer) {
    match (fmt, out) {
        (AudioSampleFormat::S16, SampleBuffer::S16(dst)) => {
            let (chunks, _) = bytes.as_chunks::<2>();
            dst.reserve(chunks.len());
            dst.extend(chunks.iter().map(|&c| i16::from_le_bytes(c)));
        }
        (AudioSampleFormat::S24, SampleBuffer::S24(dst)) => {
            let (chunks, _) = bytes.as_chunks::<3>();
            dst.reserve(chunks.len());
            dst.extend(chunks.iter().map(|&[b0, b1, b2]| {
                (i32::from(b2 as i8) << 16) | (i32::from(b1) << 8) | i32::from(b0)
            }));
        }
        (AudioSampleFormat::S32, SampleBuffer::S32(dst)) => {
            let (chunks, _) = bytes.as_chunks::<4>();
            dst.reserve(chunks.len());
            dst.extend(chunks.iter().map(|&c| i32::from_le_bytes(c)));
        }
        (AudioSampleFormat::F32, SampleBuffer::F32(dst)) => {
            let (chunks, _) = bytes.as_chunks::<4>();
            dst.reserve(chunks.len());
            dst.extend(chunks.iter().map(|&c| f32::from_le_bytes(c)));
        }
        (AudioSampleFormat::F64, SampleBuffer::F64(dst)) => {
            let (chunks, _) = bytes.as_chunks::<8>();
            dst.reserve(chunks.len());
            dst.extend(chunks.iter().map(|&c| f64::from_le_bytes(c)));
        }
        _ => unreachable!("SampleBuffer variant always matches AudioSampleFormat"),
    }
}

fn build_ffmpeg_args(
    file_path: &Path,
    opened_input: Option<&str>,
    wav_bitstream: Option<WavBitstreamKind>,
    source_channels: u16,
    sample_format: AudioSampleFormat,
    pre_seek_secs: Option<f64>,
    post_seek_secs: Option<f64>,
) -> Vec<String> {
    let mut args = Vec::with_capacity(20);
    args.push("-hide_banner".to_owned());
    args.push("-nostdin".to_owned());
    args.push("-v".to_owned());
    args.push("error".to_owned());

    if let Some(pre) = pre_seek_secs
        && pre > 0.0
    {
        args.push("-ss".to_owned());
        args.push(format!("{pre:.6}"));
    }
    if let Some(kind) = wav_bitstream {
        args.push("-f".to_owned());
        args.push(kind.ffmpeg_demuxer().to_owned());
    }
    args.push("-i".to_owned());
    args.push(opened_input.map_or_else(|| format!("file:{}", file_path.display()), str::to_owned));
    if let Some(post) = post_seek_secs
        && post > 0.0
    {
        args.push("-ss".to_owned());
        args.push(format!("{post:.6}"));
    }

    // Never pass `-ar` (preserve native sample rate); only cap channels at 8 if > 8.
    if source_channels > 8 {
        args.push("-ac".to_owned());
        args.push("8".to_owned());
    }

    let (codec, muxer) = match sample_format {
        AudioSampleFormat::S16 => ("pcm_s16le", "s16le"),
        AudioSampleFormat::S24 => ("pcm_s24le", "s24le"),
        AudioSampleFormat::S32 => ("pcm_s32le", "s32le"),
        AudioSampleFormat::F32 => ("pcm_f32le", "f32le"),
        AudioSampleFormat::F64 => ("pcm_f64le", "f64le"),
        AudioSampleFormat::Dsd1 => ("pcm_f32le", "f32le"),
    };
    args.push("-c:a".to_owned());
    args.push(codec.to_owned());
    args.push("-f".to_owned());
    args.push(muxer.to_owned());
    args.push("pipe:1".to_owned());
    args
}

const fn muxer_for_format(fmt: AudioSampleFormat) -> &'static str {
    match fmt {
        AudioSampleFormat::S16 => "s16le",
        AudioSampleFormat::S24 => "s24le",
        AudioSampleFormat::S32 => "s32le",
        AudioSampleFormat::F32 => "f32le",
        AudioSampleFormat::F64 => "f64le",
        AudioSampleFormat::Dsd1 => "f32le",
    }
}

fn resolve_output_sample_format(
    desired: AudioSampleFormat,
    caps: &SidecarCaps,
) -> Result<AudioSampleFormat, CodecError> {
    if desired.is_dsd() {
        return Err(CodecError::unsupported(
            "DSD1 not supported in FFmpeg PCM path",
        ));
    }
    if caps.muxers.contains(muxer_for_format(desired)) {
        return Ok(desired);
    }
    if caps.muxers.contains("f32le") {
        return Ok(AudioSampleFormat::F32);
    }
    Err(CodecError::unsupported(format!(
        "FFmpeg sidecar supports neither '{}' nor 'f32le' raw PCM muxer",
        muxer_for_format(desired)
    )))
}

fn probe_sidecar_caps(ffmpeg_path: &Path) -> Result<SidecarCaps, CodecError> {
    let key = (ffmpeg_path.to_path_buf(), file_stamp(ffmpeg_path));
    let cache = SIDECAR_CAPS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(cached);
    }

    let binary = ffmpeg_path.to_path_buf();
    let caps = thread::Builder::new()
        .name("rv-codec-caps".to_owned())
        .spawn(move || -> Result<SidecarCaps, CodecError> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .map_err(|err| CodecError::io(format!("Failed to start caps runtime: {err}")))?;
            runtime.block_on(async move {
                let (muxers_out, demuxers_out) = tokio::try_join!(
                    run_ffmpeg_list(&binary, "-muxers"),
                    run_ffmpeg_list(&binary, "-demuxers"),
                )?;
                Ok(SidecarCaps {
                    muxers: parse_ffmpeg_format_list(&muxers_out, 'E'),
                    demuxers: parse_ffmpeg_format_list(&demuxers_out, 'D'),
                })
            })
        })
        .map_err(|err| CodecError::io(format!("Failed to spawn caps thread: {err}")))?
        .join()
        .map_err(|_| CodecError::io("FFmpeg caps thread panicked"))??;

    cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(key, caps.clone());
    Ok(caps)
}

async fn run_ffmpeg_list(ffmpeg_path: &Path, flag: &str) -> Result<Vec<u8>, CodecError> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", flag])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| CodecError::io(format!("Failed to spawn ffmpeg {flag}: {err}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CodecError::io("ffmpeg stdout pipe missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CodecError::io("ffmpeg stderr pipe missing"))?;

    let outcome = tokio::time::timeout(PROBE_TIMEOUT, async {
        tokio::try_join!(
            child.wait(),
            read_bounded_pipe(stdout),
            read_bounded_pipe(stderr)
        )
    })
    .await;

    let (status, stdout_bytes, stderr_bytes) = match outcome {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(err)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::io(format!("ffmpeg {flag} read failed: {err}")));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::io(format!("ffmpeg {flag} timed out")));
        }
    };

    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr_bytes);
        return Err(CodecError::io(format!(
            "ffmpeg {flag} failed ({}): {}",
            status.code().unwrap_or(-1),
            detail.trim()
        )));
    }
    Ok(stdout_bytes)
}

fn parse_ffmpeg_format_list(bytes: &[u8], required_flag: char) -> HashSet<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut in_table = false;
    let mut set = HashSet::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !in_table {
            if trimmed == "---" {
                in_table = true;
            }
            continue;
        }
        let mut fields = trimmed.split_whitespace();
        let Some(flags) = fields.next() else {
            continue;
        };
        let Some(names) = fields.next() else {
            continue;
        };
        if flags.contains(required_flag) {
            for name in names.split(',') {
                let n = name.trim().to_ascii_lowercase();
                if !n.is_empty() {
                    set.insert(n);
                }
            }
        }
    }
    set
}

fn probe_stream_blocking(
    file_path: &Path,
    ffmpeg_path: &Path,
    ffprobe_path: Option<&Path>,
    demuxer: Option<&'static str>,
) -> Result<ProbedStreamInfo, CodecError> {
    let cache_binary = ffprobe_path.unwrap_or(ffmpeg_path);
    let cache_key =
        file_stamp(cache_binary)
            .zip(file_stamp(file_path))
            .map(|(binary_stamp, file_stamp)| ProbeCacheKey {
                binary: cache_binary.to_path_buf(),
                binary_stamp,
                file: file_path.to_path_buf(),
                file_stamp,
                demuxer,
            });
    if let Some(key) = &cache_key
        && let Some(cached) = cache_get(key)
    {
        return Ok(cached);
    }

    let file_owned = file_path.to_path_buf();
    let ffmpeg_owned = ffmpeg_path.to_path_buf();
    let ffprobe_owned = ffprobe_path.map(Path::to_path_buf);

    let probed = thread::Builder::new()
        .name("rv-codec-probe".to_owned())
        .spawn(move || -> Result<ProbedStreamInfo, CodecError> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .map_err(|err| CodecError::io(format!("Failed to start probe runtime: {err}")))?;
            runtime.block_on(async move {
                if let Some(ffprobe) = ffprobe_owned.as_deref() {
                    probe_via_ffprobe(&file_owned, ffprobe, demuxer).await
                } else {
                    probe_via_ffmpeg_header(&file_owned, &ffmpeg_owned, demuxer).await
                }
            })
        })
        .map_err(|err| CodecError::io(format!("Failed to spawn probe thread: {err}")))?
        .join()
        .map_err(|_| CodecError::io("Probe thread panicked"))??;

    if let Some(key) = cache_key {
        cache_insert(key, probed.clone());
    }
    Ok(probed)
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    format: FfprobeFormat,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Default, Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    codec_name: Option<String>,
    #[serde(default)]
    sample_fmt: Option<String>,
    #[serde(default)]
    sample_rate: Option<String>,
    #[serde(default)]
    channels: Option<i64>,
    #[serde(default)]
    bits_per_sample: Option<i64>,
    #[serde(default)]
    bits_per_raw_sample: Option<String>,
    #[serde(default)]
    duration: Option<String>,
}

async fn probe_via_ffprobe(
    file_path: &Path,
    ffprobe_path: &Path,
    demuxer: Option<&'static str>,
) -> Result<ProbedStreamInfo, CodecError> {
    let target = format!("file:{}", file_path.display());
    let mut cmd = Command::new(ffprobe_path);
    cmd.args(["-v", "error"]);
    if let Some(fmt) = demuxer {
        cmd.args(["-f", fmt]);
    }
    cmd.args([
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        &target,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| CodecError::io(format!("Failed to spawn ffprobe: {err}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CodecError::io("ffprobe stdout pipe missing"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CodecError::io("ffprobe stderr pipe missing"))?;

    let outcome = tokio::time::timeout(PROBE_TIMEOUT, async {
        tokio::try_join!(
            child.wait(),
            read_bounded_pipe(stdout),
            read_bounded_pipe(stderr)
        )
    })
    .await;

    let (status, stdout_bytes, stderr_bytes) = match outcome {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(err)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::corrupt(format!("ffprobe read failed: {err}")));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::corrupt("ffprobe timed out"));
        }
    };

    if !status.success() {
        let msg = String::from_utf8_lossy(&stderr_bytes);
        let detail = msg.trim();
        return Err(CodecError::corrupt(if detail.is_empty() {
            format!("ffprobe exited with code {}", status.code().unwrap_or(-1))
        } else {
            format!("ffprobe failed: {detail}")
        }));
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&stdout_bytes)
        .map_err(|err| CodecError::corrupt(format!("Invalid ffprobe JSON: {err}")))?;

    let audio = parsed
        .streams
        .into_iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"))
        .ok_or_else(|| CodecError::unsupported("No audio stream reported by ffprobe"))?;

    let sample_rate = audio
        .sample_rate
        .as_deref()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&sr| sr > 0)
        .ok_or_else(|| CodecError::corrupt("ffprobe reported invalid sample rate"))?;
    let source_channels = audio
        .channels
        .and_then(|c| u16::try_from(c).ok())
        .filter(|&c| c > 0)
        .ok_or_else(|| CodecError::corrupt("ffprobe reported invalid channel count"))?;

    let codec_name = audio
        .codec_name
        .as_deref()
        .unwrap_or("unknown")
        .to_ascii_lowercase();
    let sample_fmt = audio
        .sample_fmt
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let bits_raw = audio
        .bits_per_raw_sample
        .as_deref()
        .and_then(|s| s.trim().parse::<u8>().ok())
        .filter(|&b| b > 0)
        .or_else(|| {
            audio
                .bits_per_sample
                .and_then(|b| u8::try_from(b).ok())
                .filter(|&b| b > 0)
        });

    let sample_format = choose_native_sample_format(&codec_name, &sample_fmt, bits_raw);
    let bits_per_sample = bits_raw.or(Some(sample_format.bits()));
    let duration_secs = audio
        .duration
        .as_deref()
        .or(parsed.format.duration.as_deref())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0);
    let raw_total_frames =
        duration_secs.map(|d| (d * f64::from(sample_rate)).round().max(0.0) as u64);

    Ok(ProbedStreamInfo {
        spec: AudioStreamSpec {
            sample_rate,
            channels: source_channels.min(8),
            sample_format,
            bits_per_sample,
        },
        source_channels,
        raw_total_frames,
    })
}

async fn probe_via_ffmpeg_header(
    file_path: &Path,
    ffmpeg_path: &Path,
    demuxer: Option<&'static str>,
) -> Result<ProbedStreamInfo, CodecError> {
    let target = format!("file:{}", file_path.display());
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "info"]);
    if let Some(fmt) = demuxer {
        cmd.args(["-f", fmt]);
    }
    cmd.args(["-i", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|err| CodecError::io(format!("Failed to spawn ffmpeg probe: {err}")))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| CodecError::io("ffmpeg probe stderr missing"))?;

    let outcome = tokio::time::timeout(PROBE_TIMEOUT, async {
        tokio::try_join!(child.wait(), read_bounded_pipe(stderr))
    })
    .await;

    let (_status, stderr_bytes) = match outcome {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(err)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::corrupt(format!("ffmpeg probe failed: {err}")));
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(CodecError::corrupt("ffmpeg probe timed out"));
        }
    };

    let text = String::from_utf8_lossy(&stderr_bytes);
    parse_ffmpeg_header_stderr(&text)
}

fn parse_ffmpeg_header_stderr(stderr: &str) -> Result<ProbedStreamInfo, CodecError> {
    let duration_secs = stderr.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("Duration:")?;
        let ts = rest.split(',').next()?.trim();
        if ts == "N/A" {
            return None;
        }
        let mut parts = ts.split(':');
        let h: f64 = parts.next()?.parse().ok()?;
        let m: f64 = parts.next()?.parse().ok()?;
        let s: f64 = parts.next()?.parse().ok()?;
        let secs = h * 3600.0 + m * 60.0 + s;
        (secs.is_finite() && secs > 0.0).then_some(secs)
    });

    let audio_line = stderr
        .lines()
        .find(|line| line.contains("Audio:"))
        .ok_or_else(|| {
            let trimmed = stderr.trim();
            CodecError::corrupt(if trimmed.is_empty() {
                "FFmpeg header probe found no audio stream".to_owned()
            } else {
                format!("FFmpeg header probe found no audio stream: {trimmed}")
            })
        })?;

    let (_, after_audio) = audio_line
        .split_once("Audio:")
        .ok_or_else(|| CodecError::corrupt("Malformed FFmpeg Audio line"))?;
    let parts: Vec<&str> = after_audio.split(',').map(str::trim).collect();
    if parts.is_empty() {
        return Err(CodecError::corrupt("Empty FFmpeg Audio stream description"));
    }

    let codec_name = parts[0]
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or("unknown")
        .to_ascii_lowercase();

    let mut sample_rate = None;
    let mut source_channels = None;
    let mut sample_fmt = String::new();
    let mut bits_raw = None;

    for part in parts.iter().skip(1) {
        if let Some(hz_str) = part.strip_suffix("Hz") {
            sample_rate = hz_str.trim().parse::<u32>().ok().filter(|&sr| sr > 0);
        } else if sample_rate.is_some() && source_channels.is_none() {
            source_channels = parse_ffmpeg_channels(part);
        } else if source_channels.is_some() && sample_fmt.is_empty() {
            if let Some((fmt, rest)) = part.split_once('(') {
                sample_fmt = fmt.trim().to_ascii_lowercase();
                if let Some(bits_str) = rest.strip_suffix("bit)") {
                    bits_raw = bits_str.trim().parse::<u8>().ok().filter(|&b| b > 0);
                }
            } else {
                sample_fmt = part.to_ascii_lowercase();
            }
        }
    }

    let sample_rate = sample_rate.ok_or_else(|| {
        CodecError::corrupt(format!("FFmpeg header missing sample rate: {audio_line}"))
    })?;
    let source_channels = source_channels.unwrap_or(2);
    let sample_format = choose_native_sample_format(&codec_name, &sample_fmt, bits_raw);
    let raw_total_frames =
        duration_secs.map(|d| (d * f64::from(sample_rate)).round().max(0.0) as u64);

    Ok(ProbedStreamInfo {
        spec: AudioStreamSpec {
            sample_rate,
            channels: source_channels.min(8),
            sample_format,
            bits_per_sample: bits_raw.or(Some(sample_format.bits())),
        },
        source_channels,
        raw_total_frames,
    })
}

fn parse_ffmpeg_channels(token: &str) -> Option<u16> {
    let t = token.trim().to_ascii_lowercase();
    if let Some(num) = t
        .strip_suffix("channels")
        .or_else(|| t.strip_suffix("channel"))
    {
        return num.trim().parse::<u16>().ok().filter(|&c| c > 0);
    }
    let base = t.split('(').next().unwrap_or(&t).trim();
    match base {
        "mono" => Some(1),
        "stereo" | "downmix" => Some(2),
        "2.1" | "3.0" => Some(3),
        "3.1" | "4.0" | "quad" => Some(4),
        "4.1" | "5.0" => Some(5),
        "5.1" | "6.0" => Some(6),
        "6.1" | "7.0" => Some(7),
        "7.1" => Some(8),
        _ => None,
    }
}

fn choose_native_sample_format(
    codec_name: &str,
    sample_fmt: &str,
    bits_raw: Option<u8>,
) -> AudioSampleFormat {
    if codec_name.starts_with("pcm_f64") || matches!(sample_fmt, "dbl" | "dblp") {
        return AudioSampleFormat::F64;
    }
    if codec_name.starts_with("pcm_f32")
        || codec_name.starts_with("dsd_")
        || codec_name == "dst"
        || matches!(
            codec_name,
            "mp3"
                | "mp2"
                | "mp1"
                | "aac"
                | "vorbis"
                | "opus"
                | "dca"
                | "ac3"
                | "eac3"
                | "wmav1"
                | "wmav2"
                | "wmapro"
                | "wmavoice"
        )
        || codec_name.starts_with("mpc")
    {
        return AudioSampleFormat::F32;
    }
    if bits_raw == Some(24)
        || codec_name.starts_with("pcm_s24")
        || codec_name.starts_with("pcm_u24")
    {
        return AudioSampleFormat::S24;
    }
    if matches!(sample_fmt, "u8" | "u8p" | "s16" | "s16p")
        || bits_raw.is_some_and(|b| b <= 16)
        || codec_name.starts_with("pcm_s16")
        || codec_name.starts_with("pcm_u16")
        || codec_name.starts_with("pcm_u8")
        || codec_name.starts_with("pcm_s8")
    {
        return AudioSampleFormat::S16;
    }
    if matches!(sample_fmt, "s32" | "s32p")
        || bits_raw == Some(32)
        || codec_name.starts_with("pcm_s32")
        || codec_name.starts_with("pcm_u32")
    {
        return AudioSampleFormat::S32;
    }
    if matches!(sample_fmt, "flt" | "fltp") {
        return AudioSampleFormat::F32;
    }
    AudioSampleFormat::F32
}

async fn read_bounded_pipe(pipe: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take((MAX_PROBE_OUTPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_PROBE_OUTPUT_BYTES {
        return Err(io::Error::other("probe output exceeded 4 MiB"));
    }
    Ok(bytes)
}

fn open_audio_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        #[cfg(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        const O_NONBLOCK: i32 = 0x4;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const O_NONBLOCK: i32 = 0x800;
        options.custom_flags(O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_SHARE_READ_WRITE: u32 = 0x3;
        options.share_mode(FILE_SHARE_READ_WRITE);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Audio source must be a regular file",
        ));
    }
    Ok(file)
}

#[cfg(windows)]
async fn decoder_pipe() -> io::Result<(tokio::net::windows::named_pipe::NamedPipeServer, File)> {
    use tokio::net::windows::named_pipe::ServerOptions;

    static NEXT_PIPE: AtomicU64 = AtomicU64::new(0);
    let id = NEXT_PIPE.fetch_add(1, Ordering::Relaxed);
    let name = format!(r"\\.\pipe\reelvox-codec-ffmpeg-{}-{id}", std::process::id());
    let reader = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .access_outbound(false)
        .create(&name)?;
    let writer = OpenOptions::new().write(true).open(&name)?;
    reader.connect().await?;
    Ok((reader, writer))
}

async fn run_decoder(
    mut command: Command,
    tx: mpsc::SyncSender<Vec<u8>>,
    recycle_rx: mpsc::Receiver<Vec<u8>>,
    slot_freed: Arc<Notify>,
    cancel: Option<&DecodeCancelToken>,
    consumer_done: oneshot::Receiver<()>,
) -> Result<(), CodecError> {
    #[cfg(windows)]
    let (stdout, stderr) = {
        let pipe_error = |err| CodecError::io(format!("Failed to open ffmpeg output pipe: {err}"));
        let (stdout, stdout_writer) = decoder_pipe().await.map_err(pipe_error)?;
        let (stderr, stderr_writer) = decoder_pipe().await.map_err(pipe_error)?;
        command.stdout(stdout_writer).stderr(stderr_writer);
        (stdout, stderr)
    };

    let mut child = command
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| CodecError::io(format!("Failed to spawn ffmpeg decoder: {err}")))?;
    drop(command);
    GLOBAL_FFMPEG_SPAWNED.fetch_add(1, Ordering::Relaxed);
    GLOBAL_FFMPEG_ACTIVE.fetch_add(1, Ordering::Relaxed);
    let mut reaped = false;

    let cancelled = async {
        if let Some(cancel) = cancel {
            cancel.wait_cancelled().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    let result = tokio::select! {
        biased;
        _ = consumer_done => Err(CodecError::cancelled("FFmpeg consumer closed")),
        _ = cancelled => Err(CodecError::cancelled("FFmpeg decode cancelled")),
        result = async {
            #[cfg(not(windows))]
            let (stdout, stderr) = (
                child
                    .stdout
                    .take()
                    .ok_or_else(|| CodecError::io("ffmpeg stdout pipe missing"))?,
                child
                    .stderr
                    .take()
                    .ok_or_else(|| CodecError::io("ffmpeg stderr pipe missing"))?,
            );
            drain_decoder_pooled(
                &mut child,
                &mut reaped,
                &tx,
                Some(&recycle_rx),
                &slot_freed,
                stdout,
                stderr,
            )
            .await
        } => result,
    };

    if !reaped {
        if child.id().is_some() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
        }
        GLOBAL_FFMPEG_REAPED.fetch_add(1, Ordering::Relaxed);
        GLOBAL_FFMPEG_ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
    result
}

async fn drain_decoder_pooled(
    child: &mut Child,
    reaped: &mut bool,
    tx: &mpsc::SyncSender<Vec<u8>>,
    recycle_rx: Option<&mpsc::Receiver<Vec<u8>>>,
    slot_freed: &Notify,
    mut stdout: impl AsyncRead + Unpin,
    mut stderr: impl AsyncRead + Unpin,
) -> Result<(), CodecError> {
    enum Event {
        Exit(io::Result<ExitStatus>),
        Stdout(io::Result<usize>),
        Stderr(io::Result<usize>),
    }

    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut pcm = vec![0_u8; PIPE_READ_CHUNK_BYTES];
    let mut stderr_buf = [0_u8; 1024];
    let mut detail = Vec::new();
    let mut exited = None;

    let status = loop {
        let poll_stderr =
            stderr_open && exited.is_none_or(|(_, deadline)| Instant::now() < deadline);
        if let Some((status, _)) = exited
            && !stdout_open
            && !poll_stderr
        {
            break status;
        }
        let ready = async {
            tokio::select! {
                status = child.wait(), if exited.is_none() => Event::Exit(status),
                result = stdout.read(&mut pcm), if stdout_open => Event::Stdout(result),
                result = stderr.read(&mut stderr_buf), if poll_stderr => Event::Stderr(result),
            }
        };
        let event = if let Some((status, deadline)) = exited {
            match timeout_at(deadline, ready).await {
                Ok(event) => event,
                Err(_) => break status,
            }
        } else {
            ready.await
        };

        match event {
            Event::Exit(status) => {
                let status = status
                    .map_err(|err| CodecError::io(format!("Failed to wait for ffmpeg: {err}")))?;
                if !*reaped {
                    *reaped = true;
                    GLOBAL_FFMPEG_REAPED.fetch_add(1, Ordering::Relaxed);
                    GLOBAL_FFMPEG_ACTIVE.fetch_sub(1, Ordering::Relaxed);
                }
                exited = Some((status, Instant::now() + POST_EXIT_STDOUT_DRAIN_GRACE));
            }
            Event::Stdout(Ok(0)) => stdout_open = false,
            Event::Stdout(Ok(size)) => {
                let mut chunk = recycle_rx
                    .and_then(|rx| rx.try_recv().ok())
                    .unwrap_or_else(|| Vec::with_capacity(PIPE_READ_CHUNK_BYTES));
                chunk.clear();
                chunk.extend_from_slice(&pcm[..size]);
                loop {
                    let notified = slot_freed.notified();
                    match tx.try_send(chunk) {
                        Ok(()) => break,
                        Err(mpsc::TrySendError::Full(bytes)) => chunk = bytes,
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            return Err(CodecError::cancelled("FFmpeg PCM receiver closed"));
                        }
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(5), notified).await;
                }
                if let Some((_, deadline)) = &mut exited {
                    *deadline = Instant::now() + POST_EXIT_STDOUT_DRAIN_GRACE;
                }
            }
            Event::Stdout(Err(err)) => {
                return Err(CodecError::io(format!(
                    "Failed to read ffmpeg stdout: {err}"
                )));
            }
            Event::Stderr(Ok(0) | Err(_)) => stderr_open = false,
            Event::Stderr(Ok(size)) => {
                let room = 8192_usize.saturating_sub(detail.len());
                detail.extend_from_slice(&stderr_buf[..size.min(room)]);
            }
        }
    };

    if status.success() {
        return Ok(());
    }
    let detail_str = String::from_utf8_lossy(&detail);
    let detail_str = detail_str.trim();
    Err(CodecError::corrupt(if detail_str.is_empty() {
        format!("ffmpeg exited with code {}", status.code().unwrap_or(-1))
    } else {
        detail_str.to_owned()
    }))
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    pub(crate) fn find_tool(env_key: &str, name: &str) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
        let exe = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let candidate = dir.join(&exe);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let candidate = PathBuf::from(dir).join(&exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    pub(crate) fn ffmpeg() -> PathBuf {
        static BIN: OnceLock<Option<PathBuf>> = OnceLock::new();
        BIN.get_or_init(|| find_tool("RV_FFMPEG_PATH", "ffmpeg"))
            .clone()
            .expect("ffmpeg binary required for rv-codec FFmpeg tests")
    }

    pub(crate) fn ffprobe() -> PathBuf {
        static BIN: OnceLock<Option<PathBuf>> = OnceLock::new();
        BIN.get_or_init(|| find_tool("RV_FFPROBE_PATH", "ffprobe"))
            .clone()
            .expect("ffprobe binary required for rv-codec FFmpeg tests")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{CodecOpenOptions, DecoderRegistry};
    use rv_core::{DecoderEnginePreference, DecoderPreferences};
    use std::fs;
    use std::process::Command as StdCommand;
    use std::sync::{LazyLock, Mutex};
    use tempfile::TempDir;

    static TEST_FFMPEG_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

    fn drain_all(dec: &mut dyn AudioDecoder) -> (AudioSampleFormat, Vec<i32>, usize) {
        let fmt = dec.spec().sample_format;
        let ch = dec.spec().channels;
        let mut out = SampleBuffer::with_format(fmt);
        let mut samples = Vec::new();
        let mut total_frames = 0_usize;
        loop {
            let n = dec.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            total_frames += n;
            assert_eq!(out.format(), fmt);
            assert_eq!(out.frames(ch), n);
            match &out {
                SampleBuffer::S16(v) => samples.extend(v.iter().map(|&s| i32::from(s))),
                SampleBuffer::S24(v) | SampleBuffer::S32(v) => samples.extend_from_slice(v),
                SampleBuffer::F32(_) | SampleBuffer::F64(_) | SampleBuffer::Dsd(_) => {
                    panic!("expected integer sample format")
                }
            }
        }
        (fmt, samples, total_frames)
    }

    fn write_wav(path: &Path, sample_rate: u32, bits: u16, frames: usize) {
        let channels = 2_u16;
        let bytes_per_sample = usize::from(bits / 8);
        let block_align = channels * (bits / 8);
        let mut data = Vec::with_capacity(frames * usize::from(block_align));
        for f in 0..frames {
            let phase = (f as f64 / f64::from(sample_rate)) * 440.0 * std::f64::consts::TAU;
            let norm = phase.sin();
            for ch in 0..2 {
                let signed = if ch == 0 { norm } else { -norm };
                match bits {
                    16 => {
                        let s = (signed * 14_000.0).round() as i16;
                        data.extend_from_slice(&s.to_le_bytes());
                    }
                    24 => {
                        let s = (signed * 5_000_000.0).round() as i32;
                        let le = s.to_le_bytes();
                        data.extend_from_slice(&le[0..bytes_per_sample]);
                    }
                    _ => panic!("unsupported test bit depth"),
                }
            }
        }
        let data_len = u32::try_from(data.len()).unwrap();
        let mut wav = Vec::with_capacity(44 + data.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&data);
        fs::write(path, wav).unwrap();
    }

    #[test]
    fn parity_symphonia_and_ffmpeg_produce_bit_identical_pcm_for_16_and_24_bit_lossless() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();

        let wav16 = dir.path().join("test16.wav");
        let wav24 = dir.path().join("test24.wav");
        let flac16 = dir.path().join("test16.flac");
        let flac24 = dir.path().join("test24.flac");
        write_wav(&wav16, 44_100, 16, 44_100);
        write_wav(&wav24, 48_000, 24, 48_000);

        let status16 = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav16)
            .args(["-c:a", "flac"])
            .arg(&flac16)
            .status()
            .unwrap();
        assert!(status16.success());

        let status24 = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav24)
            .args([
                "-c:a",
                "flac",
                "-sample_fmt",
                "s32",
                "-bits_per_raw_sample",
                "24",
            ])
            .arg(&flac24)
            .status()
            .unwrap();
        assert!(status24.success());

        let cases = [
            (wav16, AudioSampleFormat::S16, None, None),
            (wav24.clone(), AudioSampleFormat::S24, None, None),
            (flac16, AudioSampleFormat::S16, Some(100), Some(450)),
            (flac24, AudioSampleFormat::S24, Some(100), Some(450)),
        ];

        for (path, expected_fmt, cue_start_ms, cue_end_ms) in cases {
            let source = LogicalTrackSource {
                path: path.clone(),
                container_hint: None,
                codec_hint: None,
                cue_start_ms,
                cue_end_ms,
                subtrack: None,
            };

            let sym_opts = CodecOpenOptions {
                preferences: DecoderPreferences {
                    lossless_pcm: DecoderEnginePreference::Symphonia,
                    uncompressed_pcm: DecoderEnginePreference::Symphonia,
                    lossy_audio: DecoderEnginePreference::Symphonia,
                    auto_fallback: false,
                    ..DecoderPreferences::default()
                },
                ffmpeg_path: Some(ffmpeg.clone()),
                ffprobe_path: Some(ffprobe.clone()),
                ..CodecOpenOptions::default()
            };
            let ff_opts = CodecOpenOptions {
                preferences: DecoderPreferences {
                    lossless_pcm: DecoderEnginePreference::FfmpegSidecar,
                    uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                    lossy_audio: DecoderEnginePreference::FfmpegSidecar,
                    auto_fallback: false,
                    ..DecoderPreferences::default()
                },
                ffmpeg_path: Some(ffmpeg.clone()),
                ffprobe_path: Some(ffprobe.clone()),
                ..CodecOpenOptions::default()
            };

            let mut sym = DecoderRegistry::open(&source, &sym_opts).unwrap();
            let mut ffm = DecoderRegistry::open(&source, &ff_opts).unwrap();

            assert_eq!(sym.decoder.backend_id(), DecoderBackendId::Symphonia);
            assert_eq!(ffm.decoder.backend_id(), DecoderBackendId::FfmpegSidecar);

            let (sym_fmt, sym_samples, sym_frames) = drain_all(sym.decoder.as_mut());
            let (ff_fmt, ff_samples, ff_frames) = drain_all(ffm.decoder.as_mut());

            assert_eq!(sym_fmt, expected_fmt, "{path:?}");
            assert_eq!(ff_fmt, expected_fmt, "{path:?}");
            assert_eq!(sym_frames, ff_frames, "frame count mismatch on {path:?}");
            assert_eq!(sym_samples, ff_samples, "PCM mismatch on {path:?}");
        }
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn corrupt_header_engages_auto_fallback_when_enabled() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();

        // Create a real Ogg Opus stream disguised with a `.flac` extension: Symphonia's FLAC
        // demuxer rejects it and Symphonia lacks Opus decoding, while FFmpeg decodes it cleanly.
        let wav = dir.path().join("seed.wav");
        let disguised = dir.path().join("disguised.flac");
        write_wav(&wav, 48_000, 16, 24_000);
        let status = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav)
            .args(["-c:a", "libopus", "-f", "ogg"])
            .arg(&disguised)
            .status()
            .unwrap();
        assert!(status.success());

        let source = LogicalTrackSource::from_path(&disguised);
        let no_fallback = CodecOpenOptions {
            preferences: DecoderPreferences {
                lossless_pcm: DecoderEnginePreference::Symphonia,
                auto_fallback: false,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: Some(ffmpeg.clone()),
            ffprobe_path: Some(ffprobe.clone()),
            ..CodecOpenOptions::default()
        };
        assert!(DecoderRegistry::open(&source, &no_fallback).is_err());

        let with_fallback = CodecOpenOptions {
            preferences: DecoderPreferences {
                lossless_pcm: DecoderEnginePreference::Symphonia,
                auto_fallback: true,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: Some(ffprobe),
            ..CodecOpenOptions::default()
        };
        let mut opened = DecoderRegistry::open(&source, &with_fallback).unwrap();
        assert!(opened.fallback_engaged);
        assert_eq!(opened.decoder.backend_id(), DecoderBackendId::FfmpegSidecar);

        let mut out = SampleBuffer::with_format(opened.decoder.spec().sample_format);
        let mut frames = 0;
        loop {
            let n = opened.decoder.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            frames += n;
        }
        assert!(frames > 0);
        drop(opened);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn rapid_drop_and_seek_reap_every_child_process() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("long.wav");
        write_wav(&wav, 44_100, 16, 44_100 * 3);

        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: Some(ffprobe),
            ..CodecOpenOptions::default()
        };
        let source = LogicalTrackSource::from_path(&wav);

        for i in 0_u64..5 {
            let mut opened = DecoderRegistry::open(&source, &opts).unwrap();
            let mut buf = SampleBuffer::with_format(AudioSampleFormat::S16);
            let _ = opened.decoder.read_chunk(&mut buf).unwrap();
            let _ = opened.decoder.seek_to_frame(i * 10_000).unwrap();
            let _ = opened.decoder.read_chunk(&mut buf).unwrap();
            drop(opened);
            assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
        }
    }

    #[test]
    fn builds_args_without_ar_and_caps_channels_only_above_8() {
        let path = Path::new("/tmp/test.dsf");
        let args_6ch = build_ffmpeg_args(
            path,
            Some("file:/dev/fd/0"),
            None,
            6,
            AudioSampleFormat::F32,
            None,
            None,
        );
        assert!(!args_6ch.iter().any(|a| a == "-ar"));
        assert!(!args_6ch.iter().any(|a| a == "-ac"));
        assert!(args_6ch.windows(2).any(|w| w == ["-f", "f32le"]));

        let args_10ch = build_ffmpeg_args(
            path,
            Some("file:/dev/fd/0"),
            Some(WavBitstreamKind::DtsRaw),
            10,
            AudioSampleFormat::S24,
            None,
            None,
        );
        assert!(!args_10ch.iter().any(|a| a == "-ar"));
        assert!(args_10ch.windows(2).any(|w| w == ["-ac", "8"]));
        assert!(args_10ch.windows(2).any(|w| w == ["-f", "dts"]));
        assert!(args_10ch.windows(2).any(|w| w == ["-f", "s24le"]));
    }

    #[test]
    fn parses_ffmpeg_header_stderr_without_ffprobe() {
        let stderr = "Input #0, flac, from 'test.flac':\n  Duration: 00:01:30.50, bitrate: 900 kb/s\n  Stream #0:0: Audio: flac, 96000 Hz, stereo, s32 (24 bit)\n";
        let info = parse_ffmpeg_header_stderr(stderr).unwrap();
        assert_eq!(info.spec.sample_rate, 96_000);
        assert_eq!(info.spec.channels, 2);
        assert_eq!(info.spec.sample_format, AudioSampleFormat::S24);
        assert_eq!(info.spec.bits_per_sample, Some(24));
        assert_eq!(info.raw_total_frames, Some(96_000 * 90 + 48_000));
    }

    #[test]
    fn opens_without_ffprobe_using_ffmpeg_header_probe() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("seed.wav");
        let opus = dir.path().join("track.opus");
        write_wav(&wav, 48_000, 16, 24_000);
        let status = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav)
            .args(["-c:a", "libopus"])
            .arg(&opus)
            .status()
            .unwrap();
        assert!(status.success());

        let opts = CodecOpenOptions {
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: None,
            known_spec: None,
            ..CodecOpenOptions::default()
        };
        let mut opened =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&opus), &opts).unwrap();
        assert_eq!(opened.decoder.backend_id(), DecoderBackendId::FfmpegSidecar);
        assert_eq!(opened.decoder.spec().sample_rate, 48_000);
        let mut out = SampleBuffer::with_format(opened.decoder.spec().sample_format);
        let mut frames = 0;
        loop {
            let n = opened.decoder.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            frames += n;
        }
        assert!(frames > 0);
        drop(opened);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn hybrid_seek_beyond_two_seconds_matches_symphonia_bit_for_bit() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("long_3s.wav");
        write_wav(&wav, 44_100, 16, 44_100 * 3);

        let source = LogicalTrackSource::from_path(&wav);
        let sym_opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::Symphonia,
                ..DecoderPreferences::default()
            },
            ..CodecOpenOptions::default()
        };
        let ff_opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: Some(ffprobe),
            ..CodecOpenOptions::default()
        };

        let mut sym = DecoderRegistry::open(&source, &sym_opts).unwrap();
        let mut ffm = DecoderRegistry::open(&source, &ff_opts).unwrap();

        let target = 44_100 * 2 + 12_345;
        assert_eq!(sym.decoder.seek_to_frame(target).unwrap(), target);
        assert_eq!(ffm.decoder.seek_to_frame(target).unwrap(), target);

        let (_, sym_samples, sym_frames) = drain_all(sym.decoder.as_mut());
        let (_, ff_samples, ff_frames) = drain_all(ffm.decoder.as_mut());
        assert_eq!(sym_frames, 44_100 - 12_345);
        assert_eq!(sym_frames, ff_frames);
        assert_eq!(sym_samples, ff_samples);
        drop(ffm);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn dts_in_wav_routes_through_ffmpeg_with_spdif_or_dts_demuxer() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();
        let wav_seed = dir.path().join("seed.wav");
        let raw_spdif = dir.path().join("payload.spdif");
        let wrapped_wav = dir.path().join("ac3_spdif.wav");
        write_wav(&wav_seed, 48_000, 16, 24_000);

        let status = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav_seed)
            .args(["-c:a", "ac3", "-f", "spdif"])
            .arg(&raw_spdif)
            .status()
            .unwrap();
        if !status.success() {
            return;
        }
        let spdif_bytes = fs::read(&raw_spdif).unwrap();
        let mut payload = vec![0_u8; 16 * 1024];
        payload.extend_from_slice(&spdif_bytes);
        let data_len = u32::try_from(payload.len()).unwrap();
        let mut wav = Vec::with_capacity(44 + payload.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&2_u16.to_le_bytes());
        wav.extend_from_slice(&48_000_u32.to_le_bytes());
        wav.extend_from_slice(&(48_000_u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4_u16.to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&payload);
        fs::write(&wrapped_wav, wav).unwrap();

        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::Symphonia,
                auto_fallback: false,
                ..DecoderPreferences::default()
            },
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: Some(ffprobe),
            ..CodecOpenOptions::default()
        };
        let mut opened =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&wrapped_wav), &opts).unwrap();
        assert!(opened.dts_in_wav_detected);
        assert!(opened.decoder.is_dts_in_wav());
        assert_eq!(opened.decoder.backend_id(), DecoderBackendId::FfmpegSidecar);
        let mut out = SampleBuffer::with_format(opened.decoder.spec().sample_format);
        let mut frames = 0;
        loop {
            let n = opened.decoder.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            frames += n;
        }
        assert!(frames > 0);
        drop(opened);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn known_spec_seek_to_u64_max_clamps_to_eof_without_error() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("short.wav");
        write_wav(&wav, 44_100, 16, 22_050); // 0.5 s

        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                ..DecoderPreferences::default()
            },
            known_spec: Some(AudioStreamSpec {
                sample_rate: 44_100,
                channels: 2,
                sample_format: AudioSampleFormat::S16,
                bits_per_sample: Some(16),
            }),
            ffmpeg_path: Some(ffmpeg),
            ffprobe_path: Some(ffprobe),
            ..CodecOpenOptions::default()
        };
        let mut opened =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&wav), &opts).unwrap();
        let clamped = opened.decoder.seek_to_frame(u64::MAX).unwrap();
        assert_eq!(clamped, 22_050);
        let mut out = SampleBuffer::with_format(AudioSampleFormat::S16);
        assert_eq!(opened.decoder.read_chunk(&mut out).unwrap(), 0);
        drop(opened);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[cfg(unix)]
    #[test]
    fn muxer_restricted_sidecar_degrades_to_f32le_and_rejects_missing_dts_demuxer() {
        use crate::error::CodecErrorCode;
        use std::os::unix::fs::PermissionsExt;

        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let real_ffmpeg = test_helpers::ffmpeg();
        let dir = TempDir::new().unwrap();

        // Simulate the bundled minimal sidecar: only `f32le` muxer (no s24le) and no `dts` demuxer.
        let mock_ffmpeg = dir.path().join("mock-ffmpeg");
        fs::write(
            &mock_ffmpeg,
            format!(
                "#!/bin/sh\nif [ \"$3\" = \"-muxers\" ]; then\n  printf 'Formats:\\n ---\\n  E  f32le\\n'\n  exit 0\nfi\nif [ \"$3\" = \"-demuxers\" ]; then\n  printf 'Formats:\\n ---\\n  D  wav\\n'\n  exit 0\nfi\nexec '{}' \"$@\"\n",
                real_ffmpeg.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&mock_ffmpeg, fs::Permissions::from_mode(0o700)).unwrap();

        // 1. 24-bit WAV degrades cleanly to F32 via `f32le` instead of failing on missing `s24le`.
        let wav24 = dir.path().join("master24.wav");
        write_wav(&wav24, 48_000, 24, 4800);
        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                auto_fallback: false,
                ..DecoderPreferences::default()
            },
            known_spec: Some(AudioStreamSpec {
                sample_rate: 48_000,
                channels: 2,
                sample_format: AudioSampleFormat::S24,
                bits_per_sample: Some(24),
            }),
            ffmpeg_path: Some(mock_ffmpeg.clone()),
            ..CodecOpenOptions::default()
        };
        let mut opened =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&wav24), &opts).unwrap();
        assert_eq!(opened.decoder.spec().sample_format, AudioSampleFormat::F32);
        let mut buf = SampleBuffer::with_format(AudioSampleFormat::F32);
        let mut frames = 0;
        loop {
            let n = opened.decoder.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            frames += n;
        }
        assert_eq!(frames, 4800);
        drop(opened);

        // 2. DTS-in-WAV fails cleanly at `open()` with `UnsupportedBitstreamInWav` (no raw PCM fallback).
        let dts_wav = dir.path().join("dts_cd.wav");
        let frame_stride = 4096_usize;
        let fsize = 3583_u16;
        let nblks = 31_u16;
        let mut data = vec![0_u8; 2 * frame_stride];
        for i in 0..2 {
            let off = i * frame_stride;
            data[off..off + 2].copy_from_slice(&0x1FFF_u16.to_le_bytes());
            data[off + 2..off + 4].copy_from_slice(&0xE800_u16.to_le_bytes());
            data[off + 4..off + 6].copy_from_slice(&(0x07F0 | ((nblks >> 4) & 0x7)).to_le_bytes());
            data[off + 6..off + 8]
                .copy_from_slice(&(((nblks & 0xF) << 10) | ((fsize >> 4) & 0x3FF)).to_le_bytes());
            data[off + 8..off + 10]
                .copy_from_slice(&(((fsize & 0xF) << 10) | (2 << 4) | 3).to_le_bytes());
        }
        let data_len = u32::try_from(data.len()).unwrap();
        let mut raw_wav = Vec::with_capacity(44 + data.len());
        raw_wav.extend_from_slice(b"RIFF");
        raw_wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        raw_wav.extend_from_slice(b"WAVEfmt ");
        raw_wav.extend_from_slice(&16_u32.to_le_bytes());
        raw_wav.extend_from_slice(&1_u16.to_le_bytes());
        raw_wav.extend_from_slice(&2_u16.to_le_bytes());
        raw_wav.extend_from_slice(&44_100_u32.to_le_bytes());
        raw_wav.extend_from_slice(&(44_100_u32 * 4).to_le_bytes());
        raw_wav.extend_from_slice(&4_u16.to_le_bytes());
        raw_wav.extend_from_slice(&16_u16.to_le_bytes());
        raw_wav.extend_from_slice(b"data");
        raw_wav.extend_from_slice(&data_len.to_le_bytes());
        raw_wav.extend_from_slice(&data);
        fs::write(&dts_wav, raw_wav).unwrap();

        let dts_err = DecoderRegistry::open(
            &LogicalTrackSource::from_path(&dts_wav),
            &CodecOpenOptions {
                preferences: DecoderPreferences {
                    uncompressed_pcm: DecoderEnginePreference::Symphonia,
                    auto_fallback: true,
                    ..DecoderPreferences::default()
                },
                ffmpeg_path: Some(mock_ffmpeg),
                ..CodecOpenOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(dts_err.code, CodecErrorCode::UnsupportedBitstreamInWav);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[cfg(unix)]
    #[test]
    fn failing_ffmpeg_stream_surfaces_at_open_and_engages_auto_fallback_to_symphonia() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("clean.wav");
        write_wav(&wav, 44_100, 16, 4410);

        // Mock ffmpeg that lists `s16le`/`f32le` muxers but fails immediately when asked to decode.
        let failing_ffmpeg = dir.path().join("failing-ffmpeg");
        fs::write(
            &failing_ffmpeg,
            "#!/bin/sh\nif [ \"$3\" = \"-muxers\" ]; then\n  printf 'Formats:\\n ---\\n  E  s16le\\n  E  f32le\\n'\n  exit 0\nfi\nif [ \"$3\" = \"-demuxers\" ]; then\n  printf 'Formats:\\n ---\\n  D  wav\\n'\n  exit 0\nfi\nprintf 'simulated decoder crash\\n' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&failing_ffmpeg, fs::Permissions::from_mode(0o700)).unwrap();

        let opts = CodecOpenOptions {
            preferences: DecoderPreferences {
                uncompressed_pcm: DecoderEnginePreference::FfmpegSidecar,
                auto_fallback: true,
                ..DecoderPreferences::default()
            },
            known_spec: Some(AudioStreamSpec {
                sample_rate: 44_100,
                channels: 2,
                sample_format: AudioSampleFormat::S16,
                bits_per_sample: Some(16),
            }),
            ffmpeg_path: Some(failing_ffmpeg),
            ..CodecOpenOptions::default()
        };
        let mut opened =
            DecoderRegistry::open(&LogicalTrackSource::from_path(&wav), &opts).unwrap();
        assert!(opened.fallback_engaged);
        assert_eq!(opened.decoder.backend_id(), DecoderBackendId::Symphonia);
        let mut buf = SampleBuffer::with_format(AudioSampleFormat::S16);
        let mut total = 0;
        loop {
            let n = opened.decoder.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            total += n;
        }
        assert_eq!(total, 4410);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }

    #[test]
    fn symphonia_vbr_mp3_without_xing_seeks_with_mdct_preroll_and_handles_beyond_eof() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let dir = TempDir::new().unwrap();
        let wav = dir.path().join("seed.wav");
        let mp3 = dir.path().join("vbr_no_xing.mp3");
        write_wav(&wav, 44_100, 16, 44_100 * 2);

        let status = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav)
            .args(["-c:a", "libmp3lame", "-q:a", "4", "-write_xing", "0"])
            .arg(&mp3)
            .status()
            .unwrap();
        assert!(status.success());

        let source = LogicalTrackSource::from_path(&mp3);
        let mut full_dec = crate::symphonia_dec::open_symphonia(&source).unwrap();
        let mut out = SampleBuffer::with_format(AudioSampleFormat::F32);
        let mut full_pcm = Vec::new();
        loop {
            let n = full_dec.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            let SampleBuffer::F32(samples) = &out else {
                panic!("expected F32 MP3 output");
            };
            full_pcm.extend_from_slice(samples);
        }
        let total_frames = full_pcm.len() / 2;
        assert!(total_frames > 44_100);

        // Seek into the middle of the VBR stream and verify MDCT overlap-add head continuity.
        let seek_frame = 22_050_u64;
        let mut seek_dec = crate::symphonia_dec::open_symphonia(&source).unwrap();
        assert_eq!(seek_dec.seek_to_frame(seek_frame).unwrap(), seek_frame);
        let mut seek_pcm = Vec::new();
        loop {
            let n = seek_dec.read_chunk(&mut out).unwrap();
            if n == 0 {
                break;
            }
            let SampleBuffer::F32(samples) = &out else {
                panic!("expected F32 MP3 output");
            };
            seek_pcm.extend_from_slice(samples);
        }
        let expected_tail = &full_pcm[(seek_frame as usize * 2)..];
        let cmp_len = seek_pcm.len().min(expected_tail.len());
        assert!(cmp_len > 2000);
        let max_head_diff = seek_pcm[..256]
            .iter()
            .zip(expected_tail[..256].iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_head_diff < 1e-4,
            "MDCT pre-roll head discontinuity too large: {max_head_diff}"
        );

        // Seeking beyond EOF on a Xing-less VBR MP3 must not error and must yield 0 frames.
        let _ = seek_dec.seek_to_frame(u64::MAX).unwrap();
        assert_eq!(seek_dec.read_chunk(&mut out).unwrap(), 0);
    }

    #[test]
    fn symphonia_and_ffmpeg_24bit_alac_parity_and_cue_slicing() {
        let _guard = TEST_FFMPEG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ffmpeg = test_helpers::ffmpeg();
        let ffprobe = test_helpers::ffprobe();
        let dir = TempDir::new().unwrap();
        let wav24 = dir.path().join("seed24.wav");
        let alac24 = dir.path().join("track24.m4a");
        write_wav(&wav24, 48_000, 24, 48_000);

        let status = StdCommand::new(&ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&wav24)
            .args(["-c:a", "alac", "-sample_fmt", "s32p"])
            .arg(&alac24)
            .status()
            .unwrap();
        assert!(status.success());

        let source = LogicalTrackSource {
            path: alac24,
            container_hint: None,
            codec_hint: Some("alac".to_owned()),
            cue_start_ms: Some(150),
            cue_end_ms: Some(650),
            subtrack: None,
        };

        let mut sym = DecoderRegistry::open(
            &source,
            &CodecOpenOptions {
                preferences: DecoderPreferences {
                    lossless_pcm: DecoderEnginePreference::Symphonia,
                    auto_fallback: false,
                    ..DecoderPreferences::default()
                },
                ..CodecOpenOptions::default()
            },
        )
        .unwrap();
        let mut ffm = DecoderRegistry::open(
            &source,
            &CodecOpenOptions {
                preferences: DecoderPreferences {
                    lossless_pcm: DecoderEnginePreference::FfmpegSidecar,
                    auto_fallback: false,
                    ..DecoderPreferences::default()
                },
                ffmpeg_path: Some(ffmpeg),
                ffprobe_path: Some(ffprobe),
                ..CodecOpenOptions::default()
            },
        )
        .unwrap();

        let (sym_fmt, sym_samples, sym_frames) = drain_all(sym.decoder.as_mut());
        let (ff_fmt, ff_samples, ff_frames) = drain_all(ffm.decoder.as_mut());
        assert_eq!(sym_fmt, AudioSampleFormat::S24);
        assert_eq!(ff_fmt, AudioSampleFormat::S24);
        assert_eq!(sym_frames, 24_000);
        assert_eq!(sym_frames, ff_frames);
        assert_eq!(sym_samples, ff_samples);
        drop(ffm);
        assert_eq!(decoder_telemetry().ffmpeg_processes_active, 0);
    }
}
