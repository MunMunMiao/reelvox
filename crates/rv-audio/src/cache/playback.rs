//! The playback PCM cache: decoded FFmpeg output kept in memory under a byte budget shared with
//! the cache directory.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use rv_core::CacheStatus;

use super::{AudioCacheError, cache_directory_exists};
use crate::decoder::{DecodeCancelToken, DecodeOptions};
use crate::dsp::EqBand;

#[derive(Debug, Clone)]
pub struct PlaybackCache {
    dir: PathBuf,
    pcm: Arc<Mutex<PcmCache>>,
}

impl PlaybackCache {
    pub fn new(cache_dir: impl AsRef<Path>) -> Self {
        Self {
            dir: cache_dir.as_ref().to_path_buf(),
            pcm: Arc::default(),
        }
    }

    pub fn set_limit(&self, limit_bytes: i64) {
        let limit = u64::try_from(limit_bytes).unwrap_or(0);
        // Perform disk scan and unlinking outside the in-memory PCM mutex!
        let remaining = match self.trim_disk(limit) {
            Ok(bytes) => usize::try_from(limit.saturating_sub(bytes)).unwrap_or(usize::MAX),
            Err(error) => {
                tracing::warn!(%error, "Could not apply playback cache limit");
                0
            }
        };
        let mut pcm = self.pcm();
        pcm.limit = remaining;
        pcm.trim();
    }

    pub fn invalidate_track(&self, track_id: i64) {
        self.invalidate_tracks(&[track_id]);
    }

    /// Drops decoded PCM of every listed track in one pass over the cache.
    pub fn invalidate_tracks(&self, track_ids: &[i64]) {
        if track_ids.is_empty() {
            return;
        }
        let ids: HashSet<i64> = track_ids.iter().copied().collect();
        self.pcm().invalidate(|entry| {
            entry
                .key
                .track_id
                .is_some_and(|track_id| ids.contains(&track_id))
        });
    }

    pub(crate) fn decoded_pcm(
        &self,
        track_id: Option<i64>,
        path: &Path,
        options: &DecodeOptions,
        limit_peaks: bool,
    ) -> DecodedPcm {
        if options
            .cancel
            .as_ref()
            .is_some_and(DecodeCancelToken::is_cancelled)
        {
            return DecodedPcm::Miss(None);
        }
        let Some(stamp) = FileStamp::read(path) else {
            return DecodedPcm::Miss(None);
        };
        let Some(key) = PcmKey::try_from_options(track_id, stamp, options, limit_peaks) else {
            return DecodedPcm::Miss(None);
        };
        let mut pcm = self.pcm();
        if let Some(index) = pcm.entries.iter().position(|entry| entry.key == key) {
            if !pcm.entries[index].complete {
                // Playback can pause a fill at any point. Let other players decode independently.
                return DecodedPcm::Miss(None);
            }
            let entry = pcm.entries.remove(index).expect("entry index");
            let chunks = entry.chunks.as_ref().expect("complete entry").clone();
            pcm.entries.push_back(entry);
            return DecodedPcm::Hit(chunks);
        }
        if pcm.limit == 0 {
            return DecodedPcm::Miss(None);
        }
        pcm.next_id = pcm.next_id.wrapping_add(1);
        let id = pcm.next_id;
        pcm.entries.push_back(PcmEntry {
            id,
            key,
            bytes: 0,
            chunks: Some(Vec::new()),
            complete: false,
        });
        DecodedPcm::Miss(Some(PcmCacheFill {
            id,
            source: path.to_owned(),
            cache: self.clone(),
        }))
    }

    fn pcm(&self) -> MutexGuard<'_, PcmCache> {
        self.pcm.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn direct_cache_files(&self, need_sizes: bool) -> Result<Vec<(PathBuf, u64)>, AudioCacheError> {
        if !cache_directory_exists(&self.dir)? {
            return Ok(Vec::new());
        }
        let canonical_dir = fs::canonicalize(&self.dir)?;
        let mut out = Vec::new();
        for entry in fs::read_dir(&canonical_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            // `entry.file_type()` reads `d_type` directly without `lstat` on Unix/macOS and is
            // false for symlinks and directories, so joining `name` onto `canonical_dir` guarantees
            // a direct non-symlink child without per-file `canonicalize`.
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            };
            if !ft.is_file() {
                continue;
            }
            let size = if need_sizes {
                match entry.metadata() {
                    Ok(meta) => meta.len(),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err.into()),
                }
            } else {
                0
            };
            out.push((canonical_dir.join(name), size));
        }
        Ok(out)
    }

    pub fn status(&self, limit_bytes: i64) -> Result<CacheStatus, AudioCacheError> {
        // Scan disk outside the PCM lock so active decoders are never stalled by directory I/O.
        let files = self.direct_cache_files(true)?;
        let mut total: u64 = files.iter().map(|(_, size)| *size).sum();
        let mut count = files.len();
        let pcm = self.pcm();
        for entry in pcm.entries.iter().filter(|entry| entry.complete) {
            total = total.saturating_add(entry.bytes as u64);
            count += 1;
        }
        drop(pcm);
        Ok(CacheStatus {
            bytes: i64::try_from(total).unwrap_or(i64::MAX),
            files: i64::try_from(count).unwrap_or(i64::MAX),
            limit_bytes,
        })
    }

    pub fn clear(&self, limit_bytes: i64) -> Result<CacheStatus, AudioCacheError> {
        let files = self.direct_cache_files(false)?;
        {
            let mut pcm = self.pcm();
            pcm.invalidate(|_| true);
            pcm.limit = usize::try_from(limit_bytes.max(0)).unwrap_or(usize::MAX);
        }
        for (path, _) in files {
            remove_cache_file(&path)?;
        }
        Ok(CacheStatus {
            bytes: 0,
            files: 0,
            limit_bytes,
        })
    }

    /// Trims legacy on-disk playback cache files so the combined disk + in-memory PCM usage stays
    /// within the user's configured byte budget.
    fn trim_disk(&self, limit: u64) -> Result<u64, AudioCacheError> {
        let mut files = self.direct_cache_files(true)?;
        let mut total: u64 = files.iter().map(|(_, size)| *size).sum();
        if total > limit {
            files.sort_by_cached_key(|(path, _)| {
                fs::metadata(path).and_then(|meta| meta.modified()).ok()
            });
            for (path, size) in &files {
                if total <= limit {
                    break;
                }
                remove_cache_file(path)?;
                total -= size;
            }
        }
        Ok(total)
    }
}

fn remove_cache_file(path: &Path) -> Result<(), AudioCacheError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct FileStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let path = fs::canonicalize(path).ok()?;
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        Some(Self {
            path,
            size: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }
}

fn canonical_f64(value: f64) -> Option<u64> {
    if !value.is_finite() {
        return None;
    }
    let normalized = if value == 0.0 { 0.0 } else { value };
    Some(normalized.to_bits())
}

fn canonical_opt_f64(value: Option<f64>) -> Option<Option<u64>> {
    match value {
        Some(v) => canonical_f64(v).map(Some),
        None => Some(None),
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct CanonicalEqBand {
    freq_hz: u64,
    gain_db: u64,
    q: Option<u64>,
}

impl CanonicalEqBand {
    fn try_from_band(band: &EqBand) -> Option<Self> {
        Some(Self {
            freq_hz: canonical_f64(band.freq_hz)?,
            gain_db: canonical_f64(band.gain_db)?,
            q: canonical_opt_f64(band.q)?,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct PcmKey {
    track_id: Option<i64>,
    stamp: FileStamp,
    sample_rate: Option<u32>,
    channels: Option<u16>,
    start_ms_bits: Option<u64>,
    duration_ms_bits: Option<u64>,
    gain_db_bits: Option<u64>,
    eq: Vec<CanonicalEqBand>,
    limit_peaks: bool,
}

impl PcmKey {
    fn try_from_options(
        track_id: Option<i64>,
        stamp: FileStamp,
        options: &DecodeOptions,
        limit_peaks: bool,
    ) -> Option<Self> {
        let eq = options
            .eq_bands
            .iter()
            .map(CanonicalEqBand::try_from_band)
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            track_id,
            stamp,
            sample_rate: options.sample_rate,
            channels: options.channels,
            start_ms_bits: canonical_opt_f64(options.start_ms)?,
            duration_ms_bits: canonical_opt_f64(options.duration_ms)?,
            gain_db_bits: canonical_opt_f64(options.replay_gain_db)?,
            eq,
            limit_peaks,
        })
    }
}

#[derive(Debug, Default)]
struct PcmCache {
    limit: usize,
    next_id: u64,
    entries: VecDeque<PcmEntry>,
    /// Entries examined by invalidation (complexity tests).
    #[cfg(test)]
    scanned: u64,
}

impl PcmCache {
    fn trim(&mut self) {
        let mut bytes: usize = self.entries.iter().map(|entry| entry.bytes).sum();
        let mut complete = self.entries.iter().filter(|entry| entry.complete).count();
        self.entries.retain_mut(|entry| {
            if (bytes > self.limit && entry.bytes > 0) || (complete > 128 && entry.complete) {
                bytes -= entry.bytes;
                if entry.complete {
                    complete -= 1;
                    return false;
                }
                // Keep the fill registered until the decoder exits, even if it cannot be cached.
                entry.discard_samples();
            }
            true
        });
    }

    fn invalidate(&mut self, matches: impl Fn(&PcmEntry) -> bool) {
        #[cfg(test)]
        {
            self.scanned += self.entries.len() as u64;
        }
        self.entries.retain_mut(|entry| {
            if matches(entry) {
                if entry.complete {
                    return false;
                }
                entry.discard_samples();
            }
            true
        });
    }
}

impl PcmEntry {
    fn discard_samples(&mut self) {
        self.bytes = 0;
        self.chunks = None;
    }
}

#[derive(Debug)]
struct PcmEntry {
    id: u64,
    key: PcmKey,
    bytes: usize,
    chunks: Option<Vec<Arc<[f32]>>>,
    complete: bool,
}

pub(crate) enum DecodedPcm {
    Hit(Vec<Arc<[f32]>>),
    Miss(Option<PcmCacheFill>),
}

pub(crate) struct PcmCacheFill {
    id: u64,
    source: PathBuf,
    cache: PlaybackCache,
}

impl PcmCacheFill {
    pub(crate) fn push(&self, samples: Arc<[f32]>) {
        let mut pcm = self.cache.pcm();
        if let Some(index) = pcm
            .entries
            .iter()
            .position(|entry| entry.id == self.id && entry.chunks.is_some())
        {
            let mut entry = pcm.entries.remove(index).expect("entry index");
            entry.bytes = entry.bytes.saturating_add(std::mem::size_of_val(&*samples));
            if entry.bytes <= pcm.limit {
                entry.chunks.as_mut().expect("active fill").push(samples);
            } else {
                entry.discard_samples();
            }
            pcm.entries.push_back(entry);
            pcm.trim();
        }
    }

    pub(crate) fn finish(self) {
        let stamp = FileStamp::read(&self.source);
        let mut pcm = self.cache.pcm();
        if let Some(entry) = pcm.entries.iter_mut().find(|entry| entry.id == self.id) {
            entry.complete = entry.bytes > 0 && stamp.as_ref() == Some(&entry.key.stamp);
        }
        pcm.trim();
    }
}

impl Drop for PcmCacheFill {
    fn drop(&mut self) {
        self.cache
            .pcm()
            .entries
            .retain(|entry| entry.id != self.id || entry.complete);
    }
}

#[cfg(test)]
mod tests;
