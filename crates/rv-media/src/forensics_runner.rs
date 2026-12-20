//! Batch single-pass audio forensics runner with SQLite cache reuse and whole-disc CUE MD5
//! verification.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rv_codec::{
    CodecError, CodecErrorCode, CodecOpenOptions, DecodeCancelToken, DecoderRegistry,
    LogicalTrackSource, RawAudioMd5Hasher, SampleBuffer, read_expected_container_md5,
};
use rv_core::{
    AudioSampleFormat, DecoderPreferences, TrackDetail, TrackForensicsReport,
    VirtualSubtrackLocator, now_iso,
};
use rv_db::{LibraryDatabase, LibraryRepository};
use rv_dsp::{AudioForensicsAccumulator, DsdFirDecimator, SampleSlice};

use crate::binaries::{resolve_ffmpeg_binary, resolve_ffprobe_binary};
use crate::support::dedup_ids;

/// Incremental progress snapshot emitted by [`run_forensics_batch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForensicsProgress {
    pub processed: usize,
    pub total: usize,
    pub cached_hits: usize,
    pub failed: usize,
    pub current_path: Option<String>,
}

/// Canonical prefix recorded in [`TrackForensicsReport::decode_error`] when a sidecar-only
/// audio format is analyzed while `ffmpeg` is absent.
pub const FFMPEG_REQUIRED_PREFIX: &str = "FFmpeg required:";

/// Returns `true` when `report` failed because `ffmpeg` is required to decode the track's
/// sidecar-only container or codec.
pub fn is_ffmpeg_required_report(report: &TrackForensicsReport) -> bool {
    report
        .decode_error
        .as_deref()
        .is_some_and(|msg| msg.starts_with(FFMPEG_REQUIRED_PREFIX))
}

/// Request parameters for [`run_forensics_batch`].
#[derive(Clone, Default)]
pub struct ForensicsBatchRequest {
    pub track_ids: Vec<i64>,
    pub force_reanalyze: bool,
    pub concurrency: Option<usize>,
    pub decoder_preferences: DecoderPreferences,
    pub cancel: Option<Arc<AtomicBool>>,
    pub on_progress: Option<Arc<dyn Fn(ForensicsProgress) + Send + Sync>>,
    /// Optional explicit override for the `ffmpeg` sidecar binary (`None` = auto-resolve;
    /// `Some(None)` = simulate/force absent `ffmpeg`).
    pub ffmpeg_path_override: Option<Option<PathBuf>>,
    /// Optional explicit override for the `ffprobe` sidecar binary (`None` = auto-resolve;
    /// `Some(None)` = simulate/force absent `ffprobe`).
    pub ffprobe_path_override: Option<Option<PathBuf>>,
}

impl fmt::Debug for ForensicsBatchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForensicsBatchRequest")
            .field("track_ids", &self.track_ids)
            .field("force_reanalyze", &self.force_reanalyze)
            .field("concurrency", &self.concurrency)
            .field("decoder_preferences", &self.decoder_preferences)
            .field("has_cancel", &self.cancel.is_some())
            .field("has_on_progress", &self.on_progress.is_some())
            .field("ffmpeg_path_override", &self.ffmpeg_path_override)
            .field("ffprobe_path_override", &self.ffprobe_path_override)
            .finish()
    }
}

#[derive(Debug)]
enum ForensicsJob {
    SingleTrack {
        track: Box<TrackDetail>,
        is_cue_slice: bool,
    },
    WholeDiscCueGroup {
        backing_path: String,
        tracks: Vec<TrackDetail>,
    },
}

#[derive(Debug, Default)]
struct RunnerProgressState {
    results: HashMap<i64, TrackForensicsReport>,
    processed: usize,
    cached_hits: usize,
    failed: usize,
}

fn is_cancelled(cancel: Option<&Arc<AtomicBool>>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn is_cue_track(track: &TrackDetail) -> bool {
    VirtualSubtrackLocator::from_track_key(&track.track_key).is_none()
        && (track.row.cue_path.is_some()
            || track.row.cue_track_no.is_some()
            || track.row.cue_start_ms.is_some()
            || track.row.cue_end_ms.is_some())
}

fn ms_to_frame(ms: i64, sample_rate: u32) -> u64 {
    if ms <= 0 || sample_rate == 0 {
        return 0;
    }
    let scaled = u128::from(ms as u64) * u128::from(sample_rate);
    u64::try_from((scaled + 500) / 1000).unwrap_or(u64::MAX)
}

fn choose_dsd_forensics_rate(dsd_bit_rate_hz: u32) -> u32 {
    for candidate in [88_200_u32, 96_000, 176_400, 192_000, 352_800, 384_000] {
        if candidate > 0
            && dsd_bit_rate_hz.is_multiple_of(candidate)
            && matches!(dsd_bit_rate_hz / candidate, 8 | 16 | 32 | 64 | 128)
        {
            return candidate;
        }
    }
    (dsd_bit_rate_hz / 8).max(1)
}

fn make_dsd_decimator(
    channels: u16,
    dsd_rate: u32,
    pcm_rate: u32,
) -> Result<DsdFirDecimator, String> {
    DsdFirDecimator::new(channels, dsd_rate, pcm_rate, 6).map_err(|e| e.to_string())
}

fn feed_buffer_into_accumulator(
    acc: &mut AudioForensicsAccumulator,
    buf: &SampleBuffer,
    decimator: Option<&mut DsdFirDecimator>,
) {
    match buf {
        SampleBuffer::S16(s) => acc.feed_native_samples(SampleSlice::S16(s)),
        SampleBuffer::S24(s) => acc.feed_native_samples(SampleSlice::S24(s)),
        SampleBuffer::S32(s) => acc.feed_native_samples(SampleSlice::S32(s)),
        SampleBuffer::F32(s) => acc.feed_native_samples(SampleSlice::F32(s)),
        SampleBuffer::F64(s) => acc.feed_native_samples(SampleSlice::F64(s)),
        SampleBuffer::Dsd(bytes) => {
            if let Some(dec) = decimator {
                acc.feed_dsd_bytes(bytes, dec);
            }
        }
    }
}

fn feed_buffer_slice_into_accumulator(
    acc: &mut AudioForensicsAccumulator,
    buf: &SampleBuffer,
    channels: u16,
    rel_start_frame: usize,
    rel_end_frame: usize,
    decimator: Option<&mut DsdFirDecimator>,
) {
    if rel_end_frame <= rel_start_frame {
        return;
    }
    let ch = usize::from(channels.max(1));
    match buf {
        SampleBuffer::S16(s) => {
            let lo = (rel_start_frame * ch).min(s.len());
            let hi = (rel_end_frame * ch).min(s.len());
            if hi > lo {
                acc.feed_native_samples(SampleSlice::S16(&s[lo..hi]));
            }
        }
        SampleBuffer::S24(s) => {
            let lo = (rel_start_frame * ch).min(s.len());
            let hi = (rel_end_frame * ch).min(s.len());
            if hi > lo {
                acc.feed_native_samples(SampleSlice::S24(&s[lo..hi]));
            }
        }
        SampleBuffer::S32(s) => {
            let lo = (rel_start_frame * ch).min(s.len());
            let hi = (rel_end_frame * ch).min(s.len());
            if hi > lo {
                acc.feed_native_samples(SampleSlice::S32(&s[lo..hi]));
            }
        }
        SampleBuffer::F32(s) => {
            let lo = (rel_start_frame * ch).min(s.len());
            let hi = (rel_end_frame * ch).min(s.len());
            if hi > lo {
                acc.feed_native_samples(SampleSlice::F32(&s[lo..hi]));
            }
        }
        SampleBuffer::F64(s) => {
            let lo = (rel_start_frame * ch).min(s.len());
            let hi = (rel_end_frame * ch).min(s.len());
            if hi > lo {
                acc.feed_native_samples(SampleSlice::F64(&s[lo..hi]));
            }
        }
        SampleBuffer::Dsd(bytes) => {
            if let Some(dec) = decimator {
                let lo = ((rel_start_frame / 8) * ch).min(bytes.len());
                let hi = (rel_end_frame.div_ceil(8) * ch).min(bytes.len());
                if hi > lo {
                    acc.feed_dsd_bytes(&bytes[lo..hi], dec);
                }
            }
        }
    }
}

fn format_codec_open_error(err: &CodecError) -> (String, bool) {
    if err.code == CodecErrorCode::SidecarUnavailable {
        let msg = if err.message.starts_with(FFMPEG_REQUIRED_PREFIX) {
            err.message.clone()
        } else {
            format!("{FFMPEG_REQUIRED_PREFIX} {}", err.message)
        };
        (msg, true)
    } else {
        (err.to_string(), false)
    }
}

fn build_open_failure_report(
    track: &TrackDetail,
    expected_md5: Option<[u8; 16]>,
    error_message: String,
    is_ffmpeg_required: bool,
) -> TrackForensicsReport {
    let sample_rate = track
        .row
        .sample_rate
        .and_then(|sr| u32::try_from(sr).ok())
        .filter(|&sr| sr > 0)
        .unwrap_or(44_100);
    let channels = track
        .row
        .channels
        .and_then(|ch| u16::try_from(ch).ok())
        .filter(|&ch| ch > 0)
        .unwrap_or(2);
    let container_bits = track
        .row
        .bit_depth
        .and_then(|bits| u8::try_from(bits).ok())
        .filter(|&bits| bits > 0);
    let sample_format = match container_bits {
        Some(1) => AudioSampleFormat::Dsd1,
        Some(1..=16) => AudioSampleFormat::S16,
        Some(17..=24) => AudioSampleFormat::S24,
        _ => AudioSampleFormat::S32,
    };
    let acc = AudioForensicsAccumulator::new(sample_rate, channels, sample_format, container_bits);
    let expected_hex = expected_md5.map(|d| RawAudioMd5Hasher::format_hex(&d));
    let mut report = acc.finish(
        track.row.id,
        track.row.size_bytes,
        track.row.mtime,
        now_iso(),
        expected_hex.map(|hex| (Some(hex), None, None)),
        Some(error_message),
    );
    if is_ffmpeg_required {
        report.confidence_percent = 0;
    }
    report
}

fn build_codec_options(
    preferences: DecoderPreferences,
    ffmpeg_path: Option<&PathBuf>,
    ffprobe_path: Option<&PathBuf>,
    cancel: Option<&Arc<AtomicBool>>,
) -> CodecOpenOptions {
    let cancel_token = if cancel.is_some() {
        let token = DecodeCancelToken::new();
        if is_cancelled(cancel) {
            token.cancel();
        }
        Some(token)
    } else {
        None
    };
    CodecOpenOptions {
        preferences,
        known_spec: None,
        ffmpeg_path: ffmpeg_path.cloned(),
        ffprobe_path: ffprobe_path.cloned(),
        cancel: cancel_token,
    }
}

fn analyze_single_track(
    track: &TrackDetail,
    is_cue_slice: bool,
    preferences: DecoderPreferences,
    ffmpeg_path: Option<&PathBuf>,
    ffprobe_path: Option<&PathBuf>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<TrackForensicsReport, String> {
    if is_cancelled(cancel) {
        return Err("Forensics analysis cancelled".to_owned());
    }

    let subtrack = VirtualSubtrackLocator::from_track_key(&track.track_key).map(|(_, loc)| loc);
    let source = LogicalTrackSource {
        path: PathBuf::from(&track.row.path),
        container_hint: (!track.row.container.trim().is_empty())
            .then(|| track.row.container.clone()),
        codec_hint: (!track.row.codec.trim().is_empty()).then(|| track.row.codec.clone()),
        cue_start_ms: if is_cue_slice {
            track.row.cue_start_ms
        } else {
            None
        },
        cue_end_ms: if is_cue_slice {
            track.row.cue_end_ms
        } else {
            None
        },
        subtrack,
    };

    let verify_md5 = !is_cue_slice && subtrack.is_none();
    let expected_md5 = if verify_md5 {
        read_expected_container_md5(&source.path)
    } else {
        None
    };

    let opts = build_codec_options(preferences, ffmpeg_path, ffprobe_path, cancel);
    let mut opened = match DecoderRegistry::open(&source, &opts) {
        Ok(opened) => opened,
        Err(err) => {
            if is_cancelled(cancel) {
                return Err("Forensics analysis cancelled".to_owned());
            }
            let (msg, ffmpeg_required) = format_codec_open_error(&err);
            return Ok(build_open_failure_report(
                track,
                expected_md5,
                msg,
                ffmpeg_required,
            ));
        }
    };

    let spec = opened.decoder.spec().clone();
    let is_dsd = spec.sample_format.is_dsd();
    let analysis_sr = if is_dsd {
        choose_dsd_forensics_rate(spec.sample_rate)
    } else {
        spec.sample_rate
    };
    let mut decimator = if is_dsd {
        Some(make_dsd_decimator(
            spec.channels,
            spec.sample_rate,
            analysis_sr,
        )?)
    } else {
        None
    };

    let container_bits = spec.bits_per_sample.or_else(|| {
        track
            .row
            .bit_depth
            .and_then(|bits| u8::try_from(bits).ok())
            .filter(|&bits| bits > 0)
    });
    let mut acc = AudioForensicsAccumulator::new(
        analysis_sr,
        spec.channels,
        spec.sample_format,
        container_bits,
    );
    let mut md5_hasher =
        verify_md5.then(|| RawAudioMd5Hasher::new(spec.sample_format, spec.bits_per_sample));

    let mut buf = SampleBuffer::with_format(spec.sample_format);
    let mut decode_error: Option<String> = None;

    loop {
        if is_cancelled(cancel) {
            return Err("Forensics analysis cancelled".to_owned());
        }
        match opened.decoder.read_chunk(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if let Some(hasher) = &mut md5_hasher {
                    hasher.update_sample_buffer(&buf);
                }
                feed_buffer_into_accumulator(&mut acc, &buf, decimator.as_mut());
            }
            Err(err) => {
                decode_error = Some(err.to_string());
                break;
            }
        }
    }

    let md5_check = md5_hasher.map(|hasher| {
        let actual = hasher.finalize();
        let actual_hex = RawAudioMd5Hasher::format_hex(&actual);
        let expected_hex = expected_md5.map(|d| RawAudioMd5Hasher::format_hex(&d));
        let md5_valid = if decode_error.is_none() {
            expected_md5.map(|expected| actual == expected)
        } else {
            None
        };
        (expected_hex, Some(actual_hex), md5_valid)
    });

    Ok(acc.finish(
        track.row.id,
        track.row.size_bytes,
        track.row.mtime,
        now_iso(),
        md5_check,
        decode_error,
    ))
}

fn analyze_whole_disc_cue_group(
    backing_path: &str,
    tracks: &[TrackDetail],
    preferences: DecoderPreferences,
    ffmpeg_path: Option<&PathBuf>,
    ffprobe_path: Option<&PathBuf>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<TrackForensicsReport>, String> {
    if is_cancelled(cancel) {
        return Err("Forensics analysis cancelled".to_owned());
    }

    let first = &tracks[0];
    let source = LogicalTrackSource {
        path: PathBuf::from(backing_path),
        container_hint: (!first.row.container.trim().is_empty())
            .then(|| first.row.container.clone()),
        codec_hint: (!first.row.codec.trim().is_empty()).then(|| first.row.codec.clone()),
        cue_start_ms: None,
        cue_end_ms: None,
        subtrack: None,
    };

    let expected_md5 = read_expected_container_md5(&source.path);
    let opts = build_codec_options(preferences, ffmpeg_path, ffprobe_path, cancel);
    let mut opened = match DecoderRegistry::open(&source, &opts) {
        Ok(opened) => opened,
        Err(err) => {
            if is_cancelled(cancel) {
                return Err("Forensics analysis cancelled".to_owned());
            }
            let (msg, ffmpeg_required) = format_codec_open_error(&err);
            return Ok(tracks
                .iter()
                .map(|track| {
                    build_open_failure_report(track, expected_md5, msg.clone(), ffmpeg_required)
                })
                .collect());
        }
    };

    let spec = opened.decoder.spec().clone();
    let is_dsd = spec.sample_format.is_dsd();
    let analysis_sr = if is_dsd {
        choose_dsd_forensics_rate(spec.sample_rate)
    } else {
        spec.sample_rate
    };
    let container_bits = spec.bits_per_sample.or_else(|| {
        first
            .row
            .bit_depth
            .and_then(|bits| u8::try_from(bits).ok())
            .filter(|&bits| bits > 0)
    });

    struct SubtrackAccumulator<'a> {
        track: &'a TrackDetail,
        start_frame: u64,
        end_frame: u64,
        acc: AudioForensicsAccumulator,
        decimator: Option<DsdFirDecimator>,
    }

    let mut subtracks = Vec::with_capacity(tracks.len());
    for track in tracks {
        let start_frame = ms_to_frame(track.row.cue_start_ms.unwrap_or(0), spec.sample_rate);
        let end_frame = track.row.cue_end_ms.map_or(u64::MAX, |ms| {
            ms_to_frame(ms, spec.sample_rate).max(start_frame)
        });
        let decimator = if is_dsd {
            Some(make_dsd_decimator(
                spec.channels,
                spec.sample_rate,
                analysis_sr,
            )?)
        } else {
            None
        };
        subtracks.push(SubtrackAccumulator {
            track,
            start_frame,
            end_frame,
            acc: AudioForensicsAccumulator::new(
                analysis_sr,
                spec.channels,
                spec.sample_format,
                container_bits,
            ),
            decimator,
        });
    }

    let mut md5_hasher = RawAudioMd5Hasher::new(spec.sample_format, spec.bits_per_sample);
    let mut buf = SampleBuffer::with_format(spec.sample_format);
    let mut abs_frame = 0_u64;
    let mut decode_error: Option<String> = None;

    loop {
        if is_cancelled(cancel) {
            return Err("Forensics analysis cancelled".to_owned());
        }
        match opened.decoder.read_chunk(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let chunk_frames = buf.frames(spec.channels) as u64;
                if chunk_frames == 0 {
                    continue;
                }
                md5_hasher.update_sample_buffer(&buf);
                let chunk_start = abs_frame;
                let chunk_end = abs_frame.saturating_add(chunk_frames);
                for st in &mut subtracks {
                    let ov_start = chunk_start.max(st.start_frame);
                    let ov_end = chunk_end.min(st.end_frame);
                    if ov_start < ov_end {
                        let rel_start = (ov_start - chunk_start) as usize;
                        let rel_end = (ov_end - chunk_start) as usize;
                        feed_buffer_slice_into_accumulator(
                            &mut st.acc,
                            &buf,
                            spec.channels,
                            rel_start,
                            rel_end,
                            st.decimator.as_mut(),
                        );
                    }
                }
                abs_frame = chunk_end;
            }
            Err(err) => {
                decode_error = Some(err.to_string());
                break;
            }
        }
    }

    let actual = md5_hasher.finalize();
    let actual_hex = RawAudioMd5Hasher::format_hex(&actual);
    let expected_hex = expected_md5.map(|d| RawAudioMd5Hasher::format_hex(&d));
    let md5_valid = if decode_error.is_none() {
        expected_md5.map(|expected| actual == expected)
    } else {
        None
    };
    let analyzed_at = now_iso();

    Ok(subtracks
        .into_iter()
        .map(|st| {
            st.acc.finish(
                st.track.row.id,
                st.track.row.size_bytes,
                st.track.row.mtime,
                analyzed_at.clone(),
                Some((expected_hex.clone(), Some(actual_hex.clone()), md5_valid)),
                decode_error.clone(),
            )
        })
        .collect())
}

/// Runs single-pass audio forensics analysis across `request.track_ids`, reusing fresh cached
/// `(file_size, file_mtime)` entries unless `force_reanalyze` is `true`.
///
/// When `>= 2` CUE subtracks sharing the same backing file require analysis in the same batch,
/// decodes the backing file once sequentially from frame 0 to EOF, verifies container MD5 once,
/// and routes overlapping `[cue_start_frame, cue_end_frame)` slices to each subtrack's
/// accumulator.
pub fn run_forensics_batch(
    db: &LibraryDatabase,
    request: &ForensicsBatchRequest,
) -> Result<Vec<TrackForensicsReport>, String> {
    if request.track_ids.is_empty() {
        return Ok(Vec::new());
    }
    if is_cancelled(request.cancel.as_ref()) {
        return Err("Forensics analysis cancelled".to_owned());
    }

    let unique_ids = dedup_ids(&request.track_ids);
    let repo = LibraryRepository::new(db.clone());
    let loaded = repo.get_tracks(&unique_ids).map_err(|e| e.message)?;
    if loaded.len() != unique_ids.len() {
        let found: HashSet<i64> = loaded.iter().map(|t| t.row.id).collect();
        let missing: Vec<i64> = unique_ids
            .iter()
            .copied()
            .filter(|id| !found.contains(id))
            .collect();
        return Err(format!(
            "Requested track IDs not found in library: {missing:?}"
        ));
    }

    let cached_map = if request.force_reanalyze {
        Default::default()
    } else {
        repo.get_track_forensics_batch(&unique_ids)
            .map_err(|e| e.message)?
    };

    let total = loaded.len();
    let mut initial_state = RunnerProgressState::default();
    let mut pending = Vec::new();

    for track in loaded {
        if !request.force_reanalyze
            && let Some(cached) = cached_map.get(&track.row.id)
            && cached.file_size == track.row.size_bytes
            && cached.file_mtime == track.row.mtime
        {
            if cached.decode_error.is_some() {
                initial_state.failed += 1;
            }
            initial_state.processed += 1;
            initial_state.cached_hits += 1;
            initial_state.results.insert(track.row.id, cached.clone());
        } else {
            pending.push(track);
        }
    }

    if let Some(cb) = &request.on_progress
        && (initial_state.processed > 0 || pending.is_empty())
    {
        cb(ForensicsProgress {
            processed: initial_state.processed,
            total,
            cached_hits: initial_state.cached_hits,
            failed: initial_state.failed,
            current_path: None,
        });
    }

    if !pending.is_empty() {
        let mut cue_groups: HashMap<String, Vec<TrackDetail>> = HashMap::new();
        let mut cue_group_order: Vec<String> = Vec::new();
        let mut non_cue_tracks: Vec<TrackDetail> = Vec::new();

        for track in pending {
            if is_cue_track(&track) {
                let path = track.row.path.clone();
                if !cue_groups.contains_key(&path) {
                    cue_group_order.push(path.clone());
                }
                cue_groups.entry(path).or_default().push(track);
            } else {
                non_cue_tracks.push(track);
            }
        }

        let mut jobs = Vec::new();
        for path in cue_group_order {
            if let Some(mut group) = cue_groups.remove(&path) {
                if group.len() >= 2 {
                    group.sort_by_key(|t| (t.row.cue_start_ms.unwrap_or(0), t.row.cue_track_no));
                    jobs.push(ForensicsJob::WholeDiscCueGroup {
                        backing_path: path,
                        tracks: group,
                    });
                } else if let Some(single) = group.into_iter().next() {
                    jobs.push(ForensicsJob::SingleTrack {
                        track: Box::new(single),
                        is_cue_slice: true,
                    });
                }
            }
        }
        for track in non_cue_tracks {
            jobs.push(ForensicsJob::SingleTrack {
                track: Box::new(track),
                is_cue_slice: false,
            });
        }

        let ffmpeg_path = match &request.ffmpeg_path_override {
            Some(explicit) => explicit.clone().filter(|p| p.is_file()),
            None => resolve_ffmpeg_binary().ok(),
        };
        let ffprobe_path = match &request.ffprobe_path_override {
            Some(explicit) => explicit.clone().filter(|p| p.is_file()),
            None => resolve_ffprobe_binary().ok(),
        };
        let worker_count = request
            .concurrency
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4))
            })
            .clamp(1, 8)
            .min(jobs.len().max(1));

        let next_idx = AtomicUsize::new(0);
        let state = Mutex::new(initial_state);
        let first_err: Mutex<Option<String>> = Mutex::new(None);

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    let worker_repo = LibraryRepository::new(db.clone());
                    loop {
                        if is_cancelled(request.cancel.as_ref()) {
                            let mut err_slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                            err_slot
                                .get_or_insert_with(|| "Forensics analysis cancelled".to_owned());
                            break;
                        }
                        if first_err
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .is_some()
                        {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(job) = jobs.get(idx) else {
                            break;
                        };

                        let (current_path, reports_res) = match job {
                            ForensicsJob::SingleTrack {
                                track,
                                is_cue_slice,
                            } => (
                                track.row.path.clone(),
                                analyze_single_track(
                                    track,
                                    *is_cue_slice,
                                    request.decoder_preferences,
                                    ffmpeg_path.as_ref(),
                                    ffprobe_path.as_ref(),
                                    request.cancel.as_ref(),
                                )
                                .map(|r| vec![r]),
                            ),
                            ForensicsJob::WholeDiscCueGroup {
                                backing_path,
                                tracks,
                            } => (
                                backing_path.clone(),
                                analyze_whole_disc_cue_group(
                                    backing_path,
                                    tracks,
                                    request.decoder_preferences,
                                    ffmpeg_path.as_ref(),
                                    ffprobe_path.as_ref(),
                                    request.cancel.as_ref(),
                                ),
                            ),
                        };

                        let reports = match reports_res {
                            Ok(reports) => reports,
                            Err(err) => {
                                let mut err_slot =
                                    first_err.lock().unwrap_or_else(|e| e.into_inner());
                                err_slot.get_or_insert(err);
                                break;
                            }
                        };

                        for report in &reports {
                            if is_ffmpeg_required_report(report) {
                                continue;
                            }
                            if let Err(db_err) = worker_repo.upsert_track_forensics(report) {
                                let mut err_slot =
                                    first_err.lock().unwrap_or_else(|e| e.into_inner());
                                err_slot.get_or_insert(db_err.message);
                                return;
                            }
                        }

                        let progress_snap = {
                            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                            for report in reports {
                                if report.decode_error.is_some() {
                                    guard.failed += 1;
                                }
                                guard.processed += 1;
                                guard.results.insert(report.track_id, report);
                            }
                            ForensicsProgress {
                                processed: guard.processed,
                                total,
                                cached_hits: guard.cached_hits,
                                failed: guard.failed,
                                current_path: Some(current_path),
                            }
                        };

                        if let Some(cb) = &request.on_progress {
                            cb(progress_snap);
                        }
                    }
                });
            }
        });

        if let Some(err) = first_err.into_inner().unwrap_or_else(|e| e.into_inner()) {
            return Err(err);
        }
        initial_state = state.into_inner().unwrap_or_else(|e| e.into_inner());
    }

    let mut ordered = Vec::with_capacity(unique_ids.len());
    for id in unique_ids {
        if let Some(report) = initial_state.results.remove(&id) {
            ordered.push(report);
        }
    }
    Ok(ordered)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::f64::consts::TAU;
    use std::fs;
    use std::path::Path;

    use rv_codec::{
        AudioStreamEncoder, CodecOpenOptions, DecoderRegistry, LogicalTrackSource, SampleBuffer,
        open_flac_encoder, open_wav_rf64_encoder,
    };
    use rv_core::{
        AudioSampleFormat, AudioStreamSpec, ConvolverConfig, CrossfeedDspConfig, CrossfeedPreset,
        DspChainNode, DspProcessorConfig, EncoderPreferences, FlacEncoderPreference,
        ForensicsReasonCode, ForensicsVerdict, LoudnessDspConfig, LoudnessNormMode,
        ParametricEqConfig, PeqBandConfig, PeqChannelTarget, PeqFilterKind,
        TranscodeMasteringOptions, TranscodePresetId,
    };
    use rv_db::{LibraryDatabase, LibraryRepository, NewTrack};
    use rv_taglib::{TaglibWriteOptions, write_audio_metadata};

    use super::*;
    use crate::{TranscodeFileRequest, TranscodeTracksRequest, transcode_file, transcode_tracks};

    fn make_cue_track(
        path: &Path,
        cue_path: &Path,
        track_no: i64,
        start_ms: i64,
        end_ms: Option<i64>,
        size: i64,
        mtime: i64,
    ) -> NewTrack {
        let cue_str = cue_path.to_str().unwrap().to_owned();
        NewTrack {
            path: path.to_str().unwrap().to_owned(),
            track_key: format!("cue:{cue_str}#{track_no}"),
            cue_path: Some(cue_str),
            cue_track_no: Some(track_no),
            cue_start_ms: Some(start_ms),
            cue_end_ms: end_ms,
            size,
            mtime,
            container: "flac".to_owned(),
            codec: "flac".to_owned(),
            duration_ms: end_ms.unwrap_or(2_500) - start_ms,
            bitrate: Some(1_411),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(24),
            title: Some(format!("Track {track_no}")),
            artist: Some("Forensics Artist".to_owned()),
            album: Some("Forensics Album".to_owned()),
            album_artist: None,
            genre: None,
            year: Some(2025),
            track_no: Some(track_no),
            track_total: Some(2),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: None,
            has_cover: false,
            cover_hash: None,
            tags: BTreeMap::new(),
            writable: false,
            scan_error: None,
        }
    }

    #[test]
    fn forensics_runner_caches_unchanged_files_verifies_whole_disc_cue_flac_md5_in_one_pass_and_flags_corrupted_md5()
     {
        let dir = tempfile::tempdir().expect("tempdir");
        let flac_path = dir.path().join("disc.flac");
        let cue_path = dir.path().join("disc.cue");
        fs::write(&cue_path, "FILE \"disc.flac\" WAVE\n").expect("write dummy cue");

        // Synthesize 2.5s @ 44.1 kHz 24-bit stereo FLAC:
        // - [0.0s .. 1.0s): true 24-bit wideband signal (200 Hz .. 21.5 kHz) with full LSB activity
        // - [1.0s .. 2.5s): 16-bit wideband signal zero-padded into 24-bit (bottom 8 bits == 0)
        let sr = 44_100_u32;
        let part1_frames = sr as usize; // 1000 ms
        let part2_frames = (sr as usize * 3) / 2; // 1500 ms
        let mut freqs = Vec::new();
        let mut freq = 200.0_f64;
        while freq <= 21_500.0 {
            freqs.push(freq);
            freq += 250.0;
        }
        let inv_norm = 0.75 / (freqs.len() as f64);
        let synth_frame = |f: usize| -> f64 {
            let t = (f as f64) / f64::from(sr);
            let mut sum = 0.0_f64;
            for (k, &hz) in freqs.iter().enumerate() {
                sum += (TAU * hz * t + (k as f64) * 1.13).sin();
            }
            sum * inv_norm
        };

        let mut samples = Vec::with_capacity((part1_frames + part2_frames) * 2);
        let mut rng = 0x1234_5678_9ABC_DEF0_u64;
        for f in 0..part1_frames {
            let base = synth_frame(f);
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let lsb_noise = ((rng >> 56) as i32) - 128;
            let s = ((base * 8_000_000.0).round() as i32 + lsb_noise).clamp(-8_388_608, 8_388_607);
            samples.push(s);
            samples.push(s);
        }
        for f in 0..part2_frames {
            let base = synth_frame(part1_frames + f);
            let s16 = (base * 28_000.0).round() as i16;
            let s24 = i32::from(s16) << 8;
            samples.push(s24);
            samples.push(s24);
        }

        let spec = AudioStreamSpec {
            sample_rate: sr,
            channels: 2,
            bits_per_sample: Some(24),
            sample_format: AudioSampleFormat::S24,
        };
        let mut enc: Box<dyn AudioStreamEncoder> =
            open_flac_encoder(&flac_path, spec, 5).expect("open flac");
        enc.write_block(&SampleBuffer::S24(samples))
            .expect("write flac");
        enc.finalize().expect("finalize flac");

        let meta = fs::metadata(&flac_path).expect("flac metadata");
        let file_size = i64::try_from(meta.len()).unwrap();
        let file_mtime = 1_700_000_000_i64;

        let db = LibraryDatabase::open_in_memory().expect("open db");
        let repo = LibraryRepository::new(db.clone());
        let t1 = make_cue_track(
            &flac_path,
            &cue_path,
            1,
            0,
            Some(1_000),
            file_size,
            file_mtime,
        );
        let t2 = make_cue_track(&flac_path, &cue_path, 2, 1_000, None, file_size, file_mtime);
        let up = repo
            .upsert_tracks(&[t1.clone(), t2.clone()])
            .expect("upsert");
        let id1 = up.track_ids_by_key[&t1.track_key];
        let id2 = up.track_ids_by_key[&t2.track_key];

        // 1. Multi-subtrack CUE batch: single-pass whole-disc decode verifies MD5 once for both.
        let progress_events = Arc::new(Mutex::new(Vec::new()));
        let progress_cb = {
            let sink = Arc::clone(&progress_events);
            Arc::new(move |p: ForensicsProgress| {
                sink.lock().unwrap().push(p);
            })
        };
        let reports = run_forensics_batch(
            &db,
            &ForensicsBatchRequest {
                track_ids: vec![id1, id2],
                force_reanalyze: false,
                on_progress: Some(progress_cb),
                ..Default::default()
            },
        )
        .expect("run whole-disc CUE forensics");
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].track_id, id1);
        assert_eq!(reports[1].track_id, id2);
        assert_eq!(reports[0].md5_valid, Some(true));
        assert_eq!(reports[1].md5_valid, Some(true));
        assert_eq!(reports[0].expected_md5, reports[1].expected_md5);
        assert_eq!(reports[0].actual_md5, reports[1].actual_md5);
        assert_eq!(reports[0].verdict, ForensicsVerdict::VerifiedLossless);
        assert_eq!(reports[0].effective_bit_depth, Some(24));
        assert_eq!(reports[1].verdict, ForensicsVerdict::PaddedBitDepth);
        assert_eq!(reports[1].effective_bit_depth, Some(16));
        assert_eq!(reports[1].zero_lsb_count, 8);
        assert!(
            repo.list_track_ids_needing_forensics(&[id1, id2])
                .expect("needing")
                .is_empty()
        );

        // 2. Unchanged files hit SQLite cache (`cached_hits == 2`, zero re-decode).
        let cache_events = Arc::new(Mutex::new(Vec::new()));
        let cache_cb = {
            let sink = Arc::clone(&cache_events);
            Arc::new(move |p: ForensicsProgress| {
                sink.lock().unwrap().push(p);
            })
        };
        let cached_reports = run_forensics_batch(
            &db,
            &ForensicsBatchRequest {
                track_ids: vec![id1, id2],
                force_reanalyze: false,
                on_progress: Some(cache_cb),
                ..Default::default()
            },
        )
        .expect("run cached forensics");
        assert_eq!(cached_reports, reports);
        let events = cache_events.lock().unwrap();
        assert_eq!(events.last().expect("progress").cached_hits, 2);
        drop(events);

        // 3. Single-subtrack CUE request decodes only that slice with `md5_valid == None`.
        let single_reports = run_forensics_batch(
            &db,
            &ForensicsBatchRequest {
                track_ids: vec![id1],
                force_reanalyze: true,
                ..Default::default()
            },
        )
        .expect("run single CUE slice");
        assert_eq!(single_reports.len(), 1);
        assert_eq!(single_reports[0].md5_valid, None);

        // 4. Corrupting FLAC STREAMINFO MD5 flags CorruptedStream + Md5Mismatch uniformly across
        //    every subtrack in the whole-disc CUE group.
        let mut raw_flac = fs::read(&flac_path).expect("read flac");
        raw_flac[26] ^= 0x5A; // STREAMINFO MD5 byte 0
        fs::write(&flac_path, &raw_flac).expect("write corrupted md5 flac");

        let corrupted_reports = run_forensics_batch(
            &db,
            &ForensicsBatchRequest {
                track_ids: vec![id1, id2],
                force_reanalyze: true,
                ..Default::default()
            },
        )
        .expect("run corrupted md5 batch");
        assert_eq!(corrupted_reports.len(), 2);
        for rep in &corrupted_reports {
            assert_eq!(rep.md5_valid, Some(false));
            assert_eq!(rep.verdict, ForensicsVerdict::CorruptedStream);
            assert!(rep.reasons.contains(&ForensicsReasonCode::Md5Mismatch));
        }
    }

    #[tokio::test]
    async fn transcoder_bakes_active_peq_and_crossfeed_when_bake_active_dsp_is_enabled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_wav = dir.path().join("left_only.wav");
        let ir_wav = dir.path().join("ir_96k.wav");

        // Source: 44.1 kHz, 24-bit stereo WAV with 1 kHz sine on Left channel and silence on Right.
        let sr_src = 44_100_u32;
        let frames = sr_src as usize / 4; // 0.25s = 11,025 frames
        let mut src_samples = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let t = (f as f64) / f64::from(sr_src);
            let l = ((TAU * 1_000.0 * t).sin() * 0.45 * 8_388_607.0).round() as i32;
            src_samples.push(l);
            src_samples.push(0);
        }
        let mut src_enc = open_wav_rf64_encoder(
            &src_wav,
            AudioStreamSpec {
                sample_rate: sr_src,
                channels: 2,
                bits_per_sample: Some(24),
                sample_format: AudioSampleFormat::S24,
            },
        )
        .expect("open src wav");
        src_enc
            .write_block(&SampleBuffer::S24(src_samples))
            .expect("write src wav");
        src_enc.finalize().expect("finalize src wav");

        // 96 kHz mono unity-delayed IR to exercise automatic DecoderRegistry + MasteringResampler IR alignment.
        let mut ir_samples = vec![0_i32; 64];
        ir_samples[4] = 8_388_607;
        let mut ir_enc = open_wav_rf64_encoder(
            &ir_wav,
            AudioStreamSpec {
                sample_rate: 96_000,
                channels: 1,
                bits_per_sample: Some(24),
                sample_format: AudioSampleFormat::S24,
            },
        )
        .expect("open ir wav");
        ir_enc
            .write_block(&SampleBuffer::S24(ir_samples))
            .expect("write ir wav");
        ir_enc.finalize().expect("finalize ir wav");

        let dsp_nodes = vec![
            DspChainNode {
                id: "conv-1".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::FirConvolver(ConvolverConfig {
                    enabled: true,
                    ir_path: Some(ir_wav.to_str().unwrap().to_owned()),
                    mix_percent: 100,
                    gain_trim_db: 0.0,
                    auto_normalize: true,
                }),
            },
            DspChainNode {
                id: "xf-1".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::Crossfeed(CrossfeedDspConfig {
                    preset: CrossfeedPreset::JanMeier,
                    ..CrossfeedDspConfig::default()
                }),
            },
            DspChainNode {
                id: "peq-1".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::ParametricEq(ParametricEqConfig {
                    preamp_db: -6.5,
                    auto_preamp: false,
                    bands: vec![PeqBandConfig {
                        enabled: true,
                        kind: PeqFilterKind::Peaking,
                        freq_hz: 1_000.0,
                        gain_db: 6.0,
                        q: 1.4,
                        channel: PeqChannelTarget::LeftOnly,
                    }],
                    ..ParametricEqConfig::default()
                }),
            },
            DspChainNode {
                id: "loud-1".to_owned(),
                enabled: true,
                processor: DspProcessorConfig::Loudness(LoudnessDspConfig {
                    mode: LoudnessNormMode::Off,
                    prevent_clipping: true,
                    ..LoudnessDspConfig::default()
                }),
            },
        ];

        // 1. bake_active_dsp == false -> pure-Rust FLAC keeps Right channel completely silent.
        let unbaked_dir = dir.path().join("unbaked");
        let unbaked_out = transcode_file(&TranscodeFileRequest {
            source_path: src_wav.clone(),
            dest_dir: Some(unbaked_dir),
            preset_id: TranscodePresetId::Flac,
            stem: Some("out_unbaked".to_owned()),
            mastering: TranscodeMasteringOptions {
                bake_active_dsp: false,
                ..Default::default()
            },
            encoder_preferences: EncoderPreferences {
                flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                ..Default::default()
            },
            dsp_nodes: dsp_nodes.clone(),
            ..Default::default()
        })
        .await
        .expect("transcode unbaked");

        // 2. bake_active_dsp == true -> bakes Convolver (96k->44.1k resampled IR) + bs2b Crossfeed + PEQ.
        let baked_dir = dir.path().join("baked");
        let baked_out = transcode_file(&TranscodeFileRequest {
            source_path: src_wav,
            dest_dir: Some(baked_dir),
            preset_id: TranscodePresetId::Flac,
            stem: Some("out_baked".to_owned()),
            mastering: TranscodeMasteringOptions {
                bake_active_dsp: true,
                ..Default::default()
            },
            encoder_preferences: EncoderPreferences {
                flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                ..Default::default()
            },
            dsp_nodes,
            ..Default::default()
        })
        .await
        .expect("transcode baked");

        let decode_lr_rms = |path: &Path| -> (f64, f64, usize) {
            let mut dec = DecoderRegistry::open(
                &LogicalTrackSource::from_path(path),
                &CodecOpenOptions::default(),
            )
            .expect("open output flac")
            .decoder;
            let mut buf = SampleBuffer::S24(Vec::new());
            let mut sum_l = 0.0_f64;
            let mut sum_r = 0.0_f64;
            let mut count = 0_usize;
            while dec.read_chunk(&mut buf).expect("read chunk") > 0 {
                if let SampleBuffer::S24(samples) = &buf {
                    for &[l_i32, r_i32] in samples.as_chunks::<2>().0 {
                        let l = f64::from(l_i32) / 8_388_608.0;
                        let r = f64::from(r_i32) / 8_388_608.0;
                        sum_l += l * l;
                        sum_r += r * r;
                        count += 1;
                    }
                }
            }
            (
                (sum_l / (count as f64)).sqrt(),
                (sum_r / (count as f64)).sqrt(),
                count,
            )
        };

        let (unbaked_l, unbaked_r, unbaked_n) = decode_lr_rms(&unbaked_out.output_path);
        let (baked_l, baked_r, baked_n) = decode_lr_rms(&baked_out.output_path);

        assert_eq!(unbaked_n, frames);
        assert_eq!(baked_n, frames);
        assert!(
            unbaked_r < 1e-6,
            "unbaked right should be silent, got {unbaked_r}"
        );
        assert!(
            baked_r > 0.02,
            "baked right should contain bs2b crossfeed signal, got {baked_r}"
        );
        assert!(
            baked_l > 0.10 && unbaked_l > 0.25,
            "unexpected levels unbaked_l={unbaked_l}, baked_l={baked_l}"
        );
    }

    #[tokio::test]
    async fn transcoder_bakes_standalone_autotag_deemphasis_and_ebur128_loudness() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src_flac = dir.path().join("standalone_preemph.flac");

        // 0.25s @ 44.1 kHz 16-bit stereo FLAC containing a 20 kHz tone (~-3 dBFS).
        let sr = 44_100_u32;
        let frames = sr as usize / 4;
        let mut samples = Vec::with_capacity(frames * 2);
        for f in 0..frames {
            let t = (f as f64) / f64::from(sr);
            let s = ((TAU * 20_000.0 * t).sin() * 0.707 * 32_767.0).round() as i16;
            samples.push(s);
            samples.push(s);
        }
        let mut enc = open_flac_encoder(
            &src_flac,
            AudioStreamSpec {
                sample_rate: sr,
                channels: 2,
                bits_per_sample: Some(16),
                sample_format: AudioSampleFormat::S16,
            },
            5,
        )
        .expect("open flac");
        enc.write_block(&SampleBuffer::S16(samples))
            .expect("write flac");
        enc.finalize().expect("finalize flac");

        write_audio_metadata(
            &src_flac,
            &TaglibWriteOptions {
                properties: Some(
                    [
                        ("ITUNES_PREEMPHASIS", "1"),
                        ("REPLAYGAIN_TRACK_GAIN", "-6.00 dB"),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), vec![v.to_owned()]))
                    .collect(),
                ),
                pictures: None,
                id3v2_version: None,
            },
        )
        .expect("write flac tags");

        let measure_s16_rms = |path: &Path| -> f64 {
            let mut dec = DecoderRegistry::open(
                &LogicalTrackSource::from_path(path),
                &CodecOpenOptions::default(),
            )
            .expect("open flac")
            .decoder;
            let mut buf = SampleBuffer::S16(Vec::new());
            let mut sum = 0.0_f64;
            let mut count = 0_usize;
            while dec.read_chunk(&mut buf).expect("read") > 0 {
                if let SampleBuffer::S16(s) = &buf {
                    // Skip first 512 samples so IIR settle does not skew steady-state RMS.
                    for &v in s.iter().skip(if count == 0 { 512 } else { 0 }) {
                        let norm = f64::from(v) / 32_768.0;
                        sum += norm * norm;
                        count += 1;
                    }
                }
            }
            (sum / (count.max(1) as f64)).sqrt()
        };
        let src_rms = measure_s16_rms(&src_flac);

        // 1. Standalone transcode_file with decode-time auto_cd_deemphasis (ITUNES_PREEMPHASIS=1) -> ~-9.47 dB @ 20 kHz.
        let deemph_out = transcode_file(&TranscodeFileRequest {
            source_path: src_flac.clone(),
            dest_dir: Some(dir.path().join("deemph")),
            preset_id: TranscodePresetId::Flac,
            stem: Some("deemph".to_owned()),
            mastering: TranscodeMasteringOptions {
                bake_active_dsp: true,
                ..Default::default()
            },
            encoder_preferences: EncoderPreferences {
                flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                ..Default::default()
            },
            decoder_preferences: DecoderPreferences {
                auto_cd_deemphasis: true,
                ..Default::default()
            },
            ..Default::default()
        })
        .await
        .expect("transcode AutoTag deemph");
        let deemph_db = 20.0 * (measure_s16_rms(&deemph_out.output_path) / src_rms).log10();
        assert!(
            (-10.2..-8.8).contains(&deemph_db),
            "expected ~-9.47 dB AutoTag de-emphasis attenuation at 20 kHz, got {deemph_db:.2} dB"
        );

        let ebu24_nodes = vec![DspChainNode {
            id: "loud-e24".to_owned(),
            enabled: true,
            processor: DspProcessorConfig::Loudness(LoudnessDspConfig {
                mode: LoudnessNormMode::EbuR128Target {
                    target_lufs_tenths: -240,
                },
                target_lufs_tenths: -240,
                prevent_clipping: false,
                ..LoudnessDspConfig::default()
            }),
        }];

        // 2. Standalone transcode_file with EbuR128Target(-24.0 LUFS) using ReplayGain (-6 dB @ -18 LUFS) -> -12.0 dB.
        let rg_shifted_out = transcode_file(&TranscodeFileRequest {
            source_path: src_flac.clone(),
            dest_dir: Some(dir.path().join("rg_e24")),
            preset_id: TranscodePresetId::Flac,
            stem: Some("rg_e24".to_owned()),
            mastering: TranscodeMasteringOptions {
                bake_active_dsp: true,
                ..Default::default()
            },
            encoder_preferences: EncoderPreferences {
                flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                ..Default::default()
            },
            decoder_preferences: DecoderPreferences {
                auto_cd_deemphasis: false,
                ..Default::default()
            },
            dsp_nodes: ebu24_nodes.clone(),
            ..Default::default()
        })
        .await
        .expect("transcode EbuR128 RG shifted");
        let rg_shifted_db = 20.0 * (measure_s16_rms(&rg_shifted_out.output_path) / src_rms).log10();
        assert!(
            (-12.3..-11.7).contains(&rg_shifted_db),
            "expected -12.0 dB RG-shifted EbuR128 gain, got {rg_shifted_db:.2} dB"
        );

        // 3. Batch transcode_tracks on standalone DB track with cached integrated_lufs=-14.0 + AutoTag:
        //    loudness (-24.0 - -14.0 = -10.0 dB) + de-emphasis (~-9.47 dB) => ~-19.47 dB.
        let db = LibraryDatabase::open_in_memory().expect("open db");
        let repo = LibraryRepository::new(db.clone());
        let meta = fs::metadata(&src_flac).expect("meta");
        let track = NewTrack {
            path: src_flac.to_str().unwrap().to_owned(),
            track_key: format!("file:{}", src_flac.display()),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: i64::try_from(meta.len()).unwrap(),
            mtime: 1_700_000_000,
            container: "flac".to_owned(),
            codec: "flac".to_owned(),
            duration_ms: 250,
            bitrate: Some(1_000),
            sample_rate: Some(44_100),
            channels: Some(2),
            bit_depth: Some(16),
            title: Some("Standalone Preemph".to_owned()),
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            year: None,
            track_no: Some(1),
            track_total: Some(1),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: None,
            has_cover: false,
            cover_hash: None,
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        };
        let up = repo
            .upsert_tracks(std::slice::from_ref(&track))
            .expect("upsert");
        let track_id = up.track_ids_by_key[&track.track_key];
        repo.add_tracks_to_worklist(db.default_worklist_id(), &[track_id])
            .expect("add to worklist");

        let mut cached_report = TrackForensicsReport {
            track_id,
            file_size: track.size,
            file_mtime: track.mtime,
            verdict: ForensicsVerdict::VerifiedLossless,
            confidence_percent: 99,
            reasons: Vec::new(),
            sample_rate: 44_100,
            channels: 2,
            container_bit_depth: Some(16),
            effective_bit_depth: Some(16),
            zero_lsb_count: 0,
            bit_activity_permille: [0; 32],
            hdcd_packets_detected: 0,
            effective_bandwidth_hz: 20_000,
            rolloff_slope_db_per_khz: 0.0,
            mdct_hole_ratio_permille: 0,
            ultrasonic_coherence: None,
            spectrum_curve_db: vec![-20.0; 64],
            official_dr: Some(12),
            integrated_lufs: Some(-14.0),
            loudness_range_lu: Some(4.0),
            sample_peak_dbfs: -3.0,
            true_peak_dbtp: -3.0,
            clipped_samples: 0,
            intersample_overs: 0,
            expected_md5: None,
            actual_md5: None,
            md5_valid: None,
            decode_error: None,
            analyzed_at: now_iso(),
        };
        cached_report.integrated_lufs = Some(-14.0);
        repo.upsert_track_forensics(&cached_report)
            .expect("upsert forensics");

        let batch_out_dir = dir.path().join("batch_standalone");
        let batch_res = transcode_tracks(
            &db,
            &TranscodeTracksRequest {
                worklist_id: db.default_worklist_id(),
                track_ids: vec![track_id],
                dest_dir: Some(batch_out_dir),
                preset_id: TranscodePresetId::Flac,
                mastering: TranscodeMasteringOptions {
                    bake_active_dsp: true,
                    ..Default::default()
                },
                encoder_preferences: EncoderPreferences {
                    flac_encoder: FlacEncoderPreference::PureRustFlacenc,
                    ..Default::default()
                },
                decoder_preferences: DecoderPreferences {
                    auto_cd_deemphasis: true,
                    ..Default::default()
                },
                dsp_nodes: ebu24_nodes,
                ..Default::default()
            },
        )
        .await
        .expect("transcode_tracks standalone");
        assert_eq!(batch_res.completed, 1);
        let batch_path = Path::new(batch_res.outcomes[0].output_path.as_deref().unwrap());
        let batch_db = 20.0 * (measure_s16_rms(batch_path) / src_rms).log10();
        assert!(
            (-20.3..-18.6).contains(&batch_db),
            "expected ~-19.47 dB (-10.0 LUFS delta + -9.47 AutoTag deemph), got {batch_db:.2} dB"
        );
    }

    #[test]
    fn forensics_runner_returns_ffmpeg_required_report_without_caching_when_ffmpeg_is_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let opus_path = dir.path().join("sidecar_only.opus");
        fs::write(&opus_path, b"OggS\x00\x02dummy").expect("write stub opus");
        let meta = fs::metadata(&opus_path).expect("opus meta");

        let db = LibraryDatabase::open_in_memory().expect("open db");
        let repo = LibraryRepository::new(db.clone());
        let track = NewTrack {
            path: opus_path.to_str().unwrap().to_owned(),
            track_key: format!("file:{}", opus_path.display()),
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size: i64::try_from(meta.len()).unwrap(),
            mtime: 1_700_000_000,
            container: "ogg".to_owned(),
            codec: "opus".to_owned(),
            duration_ms: 1_000,
            bitrate: Some(160),
            sample_rate: Some(48_000),
            channels: Some(2),
            bit_depth: None,
            title: Some("Sidecar Opus".to_owned()),
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            year: None,
            track_no: Some(1),
            track_total: Some(1),
            disc_no: Some(1),
            disc_total: Some(1),
            comment: None,
            has_cover: false,
            cover_hash: None,
            tags: BTreeMap::new(),
            writable: true,
            scan_error: None,
        };
        let up = repo
            .upsert_tracks(std::slice::from_ref(&track))
            .expect("upsert");
        let track_id = up.track_ids_by_key[&track.track_key];

        let reports = run_forensics_batch(
            &db,
            &ForensicsBatchRequest {
                track_ids: vec![track_id],
                force_reanalyze: false,
                ffmpeg_path_override: Some(None),
                ffprobe_path_override: Some(None),
                ..Default::default()
            },
        )
        .expect("run forensics without ffmpeg");

        assert_eq!(reports.len(), 1);
        assert!(is_ffmpeg_required_report(&reports[0]));
        assert_eq!(reports[0].confidence_percent, 0);
        assert!(
            reports[0]
                .decode_error
                .as_deref()
                .is_some_and(|e| e.starts_with(FFMPEG_REQUIRED_PREFIX))
        );
        // Must NOT poison SQLite track_forensics cache with transient missing-FFmpeg failure.
        assert!(
            repo.get_track_forensics_batch(&[track_id])
                .expect("query cache")
                .is_empty()
        );
    }
}
