//! Offline spectrogram analysis behind narrow `AppService` methods (decision #30).
//!
//! The heavy work runs on a blocking thread; the async form probes a CUE or exotic file's
//! native sample rate/channels with `ffprobe` first, so no blocking probe ever runs on an async
//! worker. Results live in a bounded LRU keyed by track, file stamp, CUE slice and FFT
//! settings, so switching palettes or comparison layouts never decodes again while a changed
//! file or FFT setting misses the cache.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rv_audio::{
    DecodeCancelToken, ProgressiveSpectrogramBuilder, SpectrogramData, SpectrogramRequest,
    WindowKind, compute_spectrogram, compute_spectrogram_streaming, is_native_rodio_format,
    sanitize_spectrogram_fft_size,
};
use rv_core::{RpcErrorCode, RpcErrorPayload};
use rv_media::{probe_audio_file, resolve_ffmpeg_binary};

use crate::error::{map_domain_error_to_rpc, redact_rpc_payload};
use crate::service::{AppService, file_stamp, readable_file};

const SPECTROGRAM_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;
const SPECTROGRAM_CACHE_MAX_ENTRIES: usize = 12;
/// Requested column ceiling; the engine shrinks it further to fit its own grid budget.
const SPECTROGRAM_MAX_COLUMNS: usize = 1536;

/// Cache key. `WindowKind` has no `Hash`, so it is keyed by its stable discriminant.
type SpectrogramKey = (i64, i64, i64, Option<i64>, Option<i64>, usize, u8);

fn window_code(window: WindowKind) -> u8 {
    match window {
        WindowKind::Hann => 0,
        WindowKind::BlackmanHarris => 1,
        WindowKind::Hamming => 2,
    }
}

fn cache_key(
    track_id: i64,
    file_size: i64,
    file_mtime: i64,
    cue_start_ms: Option<i64>,
    cue_end_ms: Option<i64>,
    fft_size: usize,
    window: WindowKind,
) -> SpectrogramKey {
    (
        track_id,
        file_size,
        file_mtime,
        cue_start_ms,
        cue_end_ms,
        fft_size,
        window_code(window),
    )
}

/// Bounded LRU of analyzed spectrograms: at most 12 entries and 128 MB of grids.
#[derive(Default)]
pub(crate) struct SpectrogramCache {
    entries: HashMap<SpectrogramKey, Arc<SpectrogramData>>,
    /// Least recently used first, most recently used last.
    order: Vec<SpectrogramKey>,
    total_bytes: usize,
    /// Deterministic overrides for UI integration tests, which never touch a real audio file.
    #[cfg(any(test, feature = "test-support"))]
    test_seeds: Vec<((i64, usize, WindowKind), Arc<SpectrogramData>)>,
}

impl SpectrogramCache {
    fn get(&mut self, key: &SpectrogramKey) -> Option<Arc<SpectrogramData>> {
        let data = self.entries.get(key)?.clone();
        self.touch(key);
        Some(data)
    }

    fn insert(&mut self, key: SpectrogramKey, data: Arc<SpectrogramData>) {
        if let Some(previous) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.approx_bytes());
            self.order.retain(|existing| existing != &key);
        }
        self.total_bytes = self.total_bytes.saturating_add(data.approx_bytes());
        self.entries.insert(key, data);
        self.order.push(key);
        // The newest entry is always kept, even when it alone exceeds the byte budget.
        while self.should_evict() {
            let Some(lru) = self.order.first().cloned() else {
                break;
            };
            if self.order.len() == 1 {
                break;
            }
            self.order.remove(0);
            if let Some(removed) = self.entries.remove(&lru) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.approx_bytes());
            }
        }
    }

    fn should_evict(&self) -> bool {
        self.entries.len() > SPECTROGRAM_CACHE_MAX_ENTRIES
            || (self.total_bytes > SPECTROGRAM_CACHE_MAX_BYTES && self.entries.len() > 1)
    }

    fn touch(&mut self, key: &SpectrogramKey) {
        self.order.retain(|existing| existing != key);
        self.order.push(*key);
    }

    #[cfg(any(test, feature = "test-support"))]
    fn seed(
        &mut self,
        track_id: i64,
        fft_size: usize,
        window: WindowKind,
        data: Arc<SpectrogramData>,
    ) {
        let key = (track_id, fft_size, window);
        self.test_seeds.retain(|(existing, _)| *existing != key);
        self.test_seeds.push((key, data));
    }

    #[cfg(any(test, feature = "test-support"))]
    fn seeded(
        &self,
        track_id: i64,
        fft_size: usize,
        window: WindowKind,
    ) -> Option<Arc<SpectrogramData>> {
        self.test_seeds
            .iter()
            .find(|((id, size, kind), _)| *id == track_id && *size == fft_size && *kind == window)
            .or_else(|| {
                self.test_seeds.iter().find(|((id, size, kind), _)| {
                    *id == track_id && *size == 0 && *kind == WindowKind::Hann
                })
            })
            .map(|(_, data)| Arc::clone(data))
    }
}

/// What the async pre-step learned: whether an `ffprobe` pass is still needed for the
/// FFmpeg fallback, and the resolved native rate/channels when it is not.
struct ProbePlan {
    file_path: PathBuf,
    needs_probe: bool,
}

#[derive(Clone, Copy)]
struct SpectrogramSpec {
    track_id: i64,
    fft_size: usize,
    window: WindowKind,
}

impl AppService {
    /// Analyses a track on the blocking pool. The async form probes a CUE or non-native file
    /// first; the `_blocking` form is for callers already on a blocking thread.
    pub async fn analyze_spectrogram<F>(
        &self,
        track_id: i64,
        fft_size: usize,
        window: WindowKind,
        cancel: DecodeCancelToken,
        on_progress: F,
    ) -> Result<Arc<SpectrogramData>, RpcErrorPayload>
    where
        F: FnMut(f32) + Send + 'static,
    {
        let fft_size = sanitize_spectrogram_fft_size(fft_size);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(seeded) = self.spectrogram_cache().seeded(track_id, fft_size, window) {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let mut on_progress = on_progress;
            on_progress(1.0);
            return Ok(seeded);
        }

        let plan = self
            .run_blocking(move |app| app.probe_plan(track_id))
            .await?;
        let probe = if plan.needs_probe {
            probe_native_format(&plan.file_path).await
        } else {
            (None, None)
        };
        let spec = SpectrogramSpec {
            track_id,
            fft_size,
            window,
        };
        self.run_blocking(move |app| {
            let mut on_progress = on_progress;
            app.analyze_spectrogram_inner(spec, &cancel, probe, &mut on_progress, None)
        })
        .await
    }

    /// Blocking form of [`Self::analyze_spectrogram`].
    pub fn analyze_spectrogram_blocking<F>(
        &self,
        track_id: i64,
        fft_size: usize,
        window: WindowKind,
        cancel: &DecodeCancelToken,
        mut on_progress: F,
    ) -> Result<Arc<SpectrogramData>, RpcErrorPayload>
    where
        F: FnMut(f32),
    {
        let spec = SpectrogramSpec {
            track_id,
            fft_size: sanitize_spectrogram_fft_size(fft_size),
            window,
        };
        self.analyze_spectrogram_blocking_inner(spec, cancel, &mut on_progress, None)
    }

    /// Blocking spectrogram analysis that also emits progressive partial snapshots during decode.
    pub fn analyze_spectrogram_streaming_blocking<P, S>(
        &self,
        track_id: i64,
        fft_size: usize,
        window: WindowKind,
        cancel: &DecodeCancelToken,
        mut on_progress: P,
        mut on_snapshot: S,
    ) -> Result<Arc<SpectrogramData>, RpcErrorPayload>
    where
        P: FnMut(f32),
        S: FnMut(Arc<SpectrogramData>),
    {
        let spec = SpectrogramSpec {
            track_id,
            fft_size: sanitize_spectrogram_fft_size(fft_size),
            window,
        };
        self.analyze_spectrogram_blocking_inner(
            spec,
            cancel,
            &mut on_progress,
            Some(&mut on_snapshot),
        )
    }

    fn analyze_spectrogram_blocking_inner(
        &self,
        spec: SpectrogramSpec,
        cancel: &DecodeCancelToken,
        on_progress: &mut dyn FnMut(f32),
        on_snapshot: Option<&mut dyn FnMut(Arc<SpectrogramData>)>,
    ) -> Result<Arc<SpectrogramData>, RpcErrorPayload> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(seeded) =
            self.spectrogram_cache()
                .seeded(spec.track_id, spec.fft_size, spec.window)
        {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            on_progress(1.0);
            return Ok(seeded);
        }
        let plan = self.probe_plan(spec.track_id)?;
        let probe = if plan.needs_probe {
            probe_native_format_blocking(&plan.file_path)
        } else {
            (None, None)
        };
        self.analyze_spectrogram_inner(spec, cancel, probe, on_progress, on_snapshot)
    }

    /// Hint to asynchronously prepare at most one warm standby spectrogram worker subprocess.
    pub fn prewarm_spectrogram_worker(&self) {
        self.workers().prewarm_spectrogram();
    }

    /// Seeds a deterministic analysis for UI tests, keyed by track and optionally FFT settings.
    /// `None` seeds match every request for that track.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_spectrogram_for_test(
        &self,
        track_id: i64,
        fft_size: Option<usize>,
        window: Option<WindowKind>,
        data: Arc<SpectrogramData>,
    ) {
        self.spectrogram_cache().seed(
            track_id,
            fft_size.unwrap_or(0),
            window.unwrap_or(WindowKind::Hann),
            data,
        );
    }

    fn analyze_spectrogram_inner(
        &self,
        spec: SpectrogramSpec,
        cancel: &DecodeCancelToken,
        probe: (Option<u32>, Option<u16>),
        on_progress: &mut dyn FnMut(f32),
        on_snapshot: Option<&mut dyn FnMut(Arc<SpectrogramData>)>,
    ) -> Result<Arc<SpectrogramData>, RpcErrorPayload> {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let fft_size = sanitize_spectrogram_fft_size(spec.fft_size);
        let track_id = spec.track_id;
        let window = spec.window;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(seeded) = self.spectrogram_cache().seeded(track_id, fft_size, window) {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            on_progress(1.0);
            return Ok(seeded);
        }

        let track = self.track_detail(track_id)?;
        let row = &track.row;
        let path = Path::new(&row.path);
        if row.missing || !readable_file(path) {
            return Err(unavailable(&row.path));
        }
        let (file_size, file_mtime) = file_stamp(path)?;
        let key = cache_key(
            track_id,
            file_size,
            file_mtime,
            row.cue_start_ms,
            row.cue_end_ms,
            fft_size,
            window,
        );
        if let Some(hit) = self.spectrogram_cache().get(&key) {
            on_progress(1.0);
            return Ok(hit);
        }

        let start_ms = row.cue_start_ms.map(|value| value as f64);
        let duration_ms = match (row.cue_start_ms, row.cue_end_ms) {
            (Some(start), Some(end)) if end > start => Some((end - start) as f64),
            _ => None,
        };
        let expected_duration_ms =
            duration_ms.or_else(|| Some(row.duration_ms as f64).filter(|duration| *duration > 0.0));
        let stamp_matches = file_size == row.size_bytes && file_mtime == row.mtime;
        let native =
            is_native_rodio_format(&row.container, &row.codec, row.cue_start_ms, row.cue_end_ms);
        let mut source_sample_rate = if stamp_matches {
            row.sample_rate.and_then(|value| u32::try_from(value).ok())
        } else {
            None
        };
        let mut source_channels = if stamp_matches {
            row.channels.and_then(|value| u16::try_from(value).ok())
        } else {
            None
        };
        if !native {
            source_sample_rate = source_sample_rate.or(probe.0);
            source_channels = source_channels.or(probe.1);
        }

        let request = SpectrogramRequest {
            file_path: path.to_path_buf(),
            ffmpeg_path: resolve_ffmpeg_binary().ok(),
            source_sample_rate,
            source_channels,
            start_ms,
            duration_ms,
            expected_duration_ms,
            fft_size,
            window,
            max_columns: SPECTROGRAM_MAX_COLUMNS,
        };
        let data = match (self.workers().spectrogram_runner(), on_snapshot) {
            (Some(runner), Some(on_snapshot)) => {
                runner.analyze_streaming(&request, cancel, on_progress, &mut |snapshot| {
                    on_snapshot(Arc::new(snapshot));
                })
            }
            (Some(runner), None) => runner.analyze(&request, cancel, on_progress),
            (None, Some(on_snapshot)) => {
                let mut builder = ProgressiveSpectrogramBuilder::new();
                compute_spectrogram_streaming(
                    &request,
                    cancel,
                    &mut |fraction| on_progress(fraction),
                    &mut |batch| {
                        if builder.apply_batch(batch).is_ok()
                            && let Some(snapshot) = builder.snapshot()
                        {
                            on_snapshot(Arc::new(snapshot));
                        }
                    },
                    None,
                )
            }
            (None, None) => compute_spectrogram(&request, cancel, on_progress),
        }
        .map_err(map_domain_error_to_rpc)?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let data = Arc::new(data);
        self.spectrogram_cache().insert(key, Arc::clone(&data));
        Ok(data)
    }

    /// Reads what a probe would need to know: the file is present, and whether the FFmpeg
    /// fallback lacks a trustworthy native rate/channels.
    fn probe_plan(&self, track_id: i64) -> Result<ProbePlan, RpcErrorPayload> {
        let track = self.track_detail(track_id)?;
        let row = &track.row;
        let path = Path::new(&row.path);
        if row.missing || !readable_file(path) {
            return Err(unavailable(&row.path));
        }
        let (file_size, file_mtime) = file_stamp(path)?;
        let stamp_matches = file_size == row.size_bytes && file_mtime == row.mtime;
        let native =
            is_native_rodio_format(&row.container, &row.codec, row.cue_start_ms, row.cue_end_ms);
        let needs_probe =
            !native && (!stamp_matches || row.sample_rate.is_none() || row.channels.is_none());
        Ok(ProbePlan {
            file_path: path.to_path_buf(),
            needs_probe,
        })
    }
}

async fn probe_native_format(path: &Path) -> (Option<u32>, Option<u16>) {
    match probe_audio_file(path, None).await {
        Ok(info) => (
            info.sample_rate.and_then(|value| u32::try_from(value).ok()),
            info.channels.and_then(|value| u16::try_from(value).ok()),
        ),
        Err(_) => (None, None),
    }
}

fn probe_native_format_blocking(path: &Path) -> (Option<u32>, Option<u16>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return (None, None);
    };
    handle.block_on(probe_native_format(path))
}

fn cancelled() -> RpcErrorPayload {
    RpcErrorPayload::new(
        RpcErrorCode::Cancelled,
        "Spectrogram analysis cancelled",
        None,
    )
}

fn unavailable(path: &str) -> RpcErrorPayload {
    redact_rpc_payload(RpcErrorPayload::new(
        RpcErrorCode::MediaUnavailable,
        "Source audio file is missing or unreadable",
        Some(path.to_owned()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_audio::{WindowKind, compute_spectrogram_from_pcm};

    fn data() -> Arc<SpectrogramData> {
        let samples = vec![0.0f32; 512];
        Arc::new(compute_spectrogram_from_pcm(
            &samples,
            48_000,
            1,
            2048,
            WindowKind::Hann,
            64,
        ))
    }

    #[test]
    fn lru_cache_invalidates_on_file_stamp_change_and_bounds_memory() {
        let mut cache = SpectrogramCache::default();
        let data = data();
        let key = cache_key(1, 100, 10, None, None, 2048, WindowKind::Hann);
        cache.insert(key, Arc::clone(&data));

        let hit = cache.get(&key).expect("a cache hit");
        assert!(Arc::ptr_eq(&hit, &data), "a hit returns the cached Arc");

        // A changed file stamp is a different key, so the stale entry is not served.
        let changed = cache_key(1, 101, 10, None, None, 2048, WindowKind::Hann);
        assert!(cache.get(&changed).is_none());
        // A changed FFT setting or window is also a miss.
        assert!(
            cache
                .get(&cache_key(1, 100, 10, None, None, 4096, WindowKind::Hann))
                .is_none()
        );
        assert!(
            cache
                .get(&cache_key(
                    1,
                    100,
                    10,
                    None,
                    None,
                    2048,
                    WindowKind::Hamming
                ))
                .is_none()
        );

        // Recency: touching track 1 makes track 2 the eviction victim.
        let second_key = cache_key(2, 100, 10, None, None, 2048, WindowKind::Hann);
        cache.insert(second_key, Arc::clone(&data));
        assert!(cache.get(&key).is_some());
        for id in 3..=SPECTROGRAM_CACHE_MAX_ENTRIES as i64 + 1 {
            cache.insert(
                cache_key(id, 100, 10, None, None, 2048, WindowKind::Hann),
                Arc::clone(&data),
            );
        }
        assert_eq!(cache.entries.len(), SPECTROGRAM_CACHE_MAX_ENTRIES);
        assert!(
            cache.get(&second_key).is_none(),
            "the LRU entry was evicted"
        );
        assert!(cache.get(&key).is_some(), "a recently used entry survived");
        assert_eq!(
            cache.total_bytes,
            cache
                .entries
                .values()
                .map(|entry| entry.approx_bytes())
                .sum::<usize>()
        );
    }

    #[test]
    fn eviction_keeps_the_single_newest_entry_even_over_the_byte_budget() {
        assert!(
            !SpectrogramCache {
                total_bytes: 0,
                ..SpectrogramCache::default()
            }
            .should_evict()
        );
        let over_entries = SpectrogramCache {
            entries: (0..=SPECTROGRAM_CACHE_MAX_ENTRIES)
                .map(|id| {
                    (
                        cache_key(id as i64, 0, 0, None, None, 2048, WindowKind::Hann),
                        data(),
                    )
                })
                .collect(),
            total_bytes: 0,
            ..SpectrogramCache::default()
        };
        assert!(over_entries.should_evict());
        let over_budget = SpectrogramCache {
            entries: HashMap::from([
                (
                    cache_key(1, 0, 0, None, None, 2048, WindowKind::Hann),
                    data(),
                ),
                (
                    cache_key(2, 0, 0, None, None, 2048, WindowKind::Hann),
                    data(),
                ),
            ]),
            total_bytes: SPECTROGRAM_CACHE_MAX_BYTES + 1,
            ..SpectrogramCache::default()
        };
        assert!(over_budget.should_evict());
        let single = SpectrogramCache {
            entries: HashMap::from([(
                cache_key(1, 0, 0, None, None, 2048, WindowKind::Hann),
                data(),
            )]),
            total_bytes: SPECTROGRAM_CACHE_MAX_BYTES + 1,
            ..SpectrogramCache::default()
        };
        assert!(!single.should_evict(), "the newest entry always stays");
    }

    #[tokio::test]
    async fn in_process_streaming_emits_snapshots_and_caches_only_completed() {
        let dir = tempfile::tempdir().unwrap();
        let app =
            AppService::open(crate::AppServiceConfig::in_memory_for_testing(dir.path())).unwrap();
        let wav = dir.path().join("inproc-stream.wav");
        let sample_rate = 44_100_u32;
        let frames = 264_600_u32;
        let len = frames * 4;
        let mut body = Vec::with_capacity(44 + len as usize);
        body.extend_from_slice(b"RIFF");
        body.extend_from_slice(&(36 + len).to_le_bytes());
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16_u32.to_le_bytes());
        body.extend_from_slice(&1_u16.to_le_bytes());
        body.extend_from_slice(&2_u16.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes());
        body.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        body.extend_from_slice(&4_u16.to_le_bytes());
        body.extend_from_slice(&16_u16.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&len.to_le_bytes());
        for frame in 0..frames {
            let phase = f64::from(frame % 100) * std::f64::consts::TAU / 100.0;
            body.extend_from_slice(&((phase.sin() * 8192.0) as i16).to_le_bytes());
            body.extend_from_slice(&((phase.cos() * 8192.0) as i16).to_le_bytes());
        }
        std::fs::write(&wav, body).unwrap();

        let worklist_id = app
            .list_worklists()
            .unwrap()
            .into_iter()
            .find(|list| list.is_default)
            .unwrap()
            .id;
        let report = app
            .add_paths(&rv_core::AddPathsParams {
                worklist_id,
                paths: vec![wav.to_string_lossy().into_owned()],
                full: None,
            })
            .await
            .unwrap();
        assert_eq!(report.added, 1);
        let track_id = app
            .query_tracks(&rv_core::LibraryQuery::default())
            .unwrap()
            .rows[0]
            .id;

        let cancel = DecodeCancelToken::new();
        let mut cancel_snapshots = 0usize;
        let err = app
            .analyze_spectrogram_streaming_blocking(
                track_id,
                512,
                WindowKind::Hann,
                &cancel,
                |_| {},
                |_| {
                    cancel_snapshots += 1;
                    cancel.cancel();
                },
            )
            .expect_err("cancel on snapshot must abort and skip cache");
        assert_eq!(err.code, RpcErrorCode::Cancelled);
        assert!(cancel_snapshots >= 1);

        let mut snapshots = Vec::new();
        let completed = app
            .analyze_spectrogram_streaming_blocking(
                track_id,
                512,
                WindowKind::Hann,
                &DecodeCancelToken::new(),
                |_| {},
                |snapshot| snapshots.push(snapshot),
            )
            .expect("in-process streaming completion");
        assert!(!snapshots.is_empty());
        assert!(completed.stats().measured_cutoff_hz.is_some());

        let mut cached_snapshots = Vec::new();
        let mut cached_progress = Vec::new();
        let cached = app
            .analyze_spectrogram_streaming_blocking(
                track_id,
                512,
                WindowKind::Hann,
                &DecodeCancelToken::new(),
                |p| cached_progress.push(p),
                |snapshot| cached_snapshots.push(snapshot),
            )
            .expect("cache hit");
        assert!(Arc::ptr_eq(&cached, &completed));
        assert!(cached_snapshots.is_empty());
        assert_eq!(cached_progress, [1.0]);
    }
}
