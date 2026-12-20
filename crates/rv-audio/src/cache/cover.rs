//! The cover-art cache: bounded by entry count and bytes with LRU eviction, deduplicated by cover
//! hash in memory, and coalescing concurrent reads of the same cover.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::SystemTime;

use rv_taglib::TaglibExecutor;
use serde::{Deserialize, Serialize};

use crate::taglib_exec::in_process_taglib_executor;

use super::{AudioCacheError, cache_directory_exists, cover_hash};

/// Default maximum number of cached cover entries retained by [`CoverCache`].
pub const DEFAULT_COVER_CACHE_MAX_ENTRIES: usize = 512;

/// Default maximum decoded/raw cover byte budget (64 MiB) retained by [`CoverCache`].
pub const DEFAULT_COVER_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) static GLOBAL_COVER_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_COVER_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_COVER_CACHE_DEDUPED: AtomicU64 = AtomicU64::new(0);
pub(crate) static GLOBAL_COVER_CACHE_EVICTIONS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCoverResult {
    pub version: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub cached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedCoverFile {
    pub version: String,
    pub mime: String,
    pub file_path: PathBuf,
}

/// Zero-copy shared cover art result backed by `Arc<[u8]>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedCachedCover {
    pub version: String,
    pub mime: String,
    pub bytes: Arc<[u8]>,
    pub cached: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverCacheStatus {
    pub entries: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverCacheTelemetry {
    pub hits: u64,
    pub misses: u64,
    pub deduped_reads: u64,
    pub evictions: u64,
    pub memory_entries: usize,
    pub memory_bytes: u64,
    pub unique_cover_hashes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CoverMeta {
    version: String,
    mime: String,
    size_bytes: u64,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CoverMetaOut<'a> {
    version: &'a str,
    mime: &'a str,
    size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct CoverKey {
    track_id: i64,
    size: i64,
    mtime: i64,
}

impl CoverKey {
    fn dir_name(self) -> String {
        format!("cover-{}-{}-{}", self.track_id, self.size, self.mtime)
    }

    /// The track id of a `cover-{track_id}-{size}-{mtime}` entry directory name.
    fn track_id_of_dir(name: &str) -> Option<i64> {
        let rest = name.strip_prefix("cover-")?;
        let (sign, digits) = rest.strip_prefix('-').map_or((1, rest), |rest| (-1, rest));
        let (id, _) = digits.split_once('-')?;
        id.parse::<i64>().ok().map(|id| sign * id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DiskEntryStamp {
    meta_len: u64,
    meta_modified: Option<SystemTime>,
    bin_len: u64,
}

#[derive(Debug, Clone)]
struct SharedCoverBlob {
    bytes: Arc<[u8]>,
    mime: String,
    refs: usize,
}

#[derive(Debug, Clone)]
struct CoverLruEntry {
    version: String,
    mime: String,
    bytes: Arc<[u8]>,
    stamp: DiskEntryStamp,
    disk_bytes: u64,
}

type SharedCoverTuple = (String, String, Arc<[u8]>);

#[derive(Debug, Clone)]
enum InFlightOutcome {
    Pending,
    Ready(Option<SharedCoverTuple>),
    Failed(String),
}

#[derive(Debug)]
struct InFlightOp {
    state: Mutex<InFlightOutcome>,
    cvar: Condvar,
}

impl InFlightOp {
    fn new() -> Self {
        Self {
            state: Mutex::new(InFlightOutcome::Pending),
            cvar: Condvar::new(),
        }
    }

    fn finish(&self, outcome: InFlightOutcome) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = outcome;
        self.cvar.notify_all();
    }

    fn wait(&self) -> Result<Option<SharedCoverTuple>, AudioCacheError> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let guard = self
            .cvar
            .wait_while(guard, |outcome| matches!(outcome, InFlightOutcome::Pending))
            .unwrap_or_else(|e| e.into_inner());
        match &*guard {
            InFlightOutcome::Ready(val) => Ok(val.clone()),
            InFlightOutcome::Failed(msg) => Err(AudioCacheError::Io(io::Error::other(msg.clone()))),
            InFlightOutcome::Pending => unreachable!(),
        }
    }
}

#[derive(Debug)]
struct CoverCacheState {
    max_entries: usize,
    max_bytes: u64,
    /// Unique cover payload bytes currently held in `hash_blobs`.
    memory_bytes: u64,
    /// Total on-disk bytes (`original` + `meta.json`) tracked across `entries`.
    tracked_disk_bytes: u64,
    epoch: u64,
    lru: VecDeque<CoverKey>,
    entries: HashMap<CoverKey, CoverLruEntry>,
    hash_blobs: HashMap<String, SharedCoverBlob>,
    in_flight_keys: HashMap<CoverKey, Arc<InFlightOp>>,
    in_flight_hashes: HashMap<String, Arc<InFlightOp>>,
}

enum CoverPayload {
    Owned(Vec<u8>),
    Shared(Arc<[u8]>),
}

impl CoverPayload {
    fn into_arc(self) -> Arc<[u8]> {
        match self {
            Self::Owned(vec) => Arc::from(vec),
            Self::Shared(arc) => arc,
        }
    }
}

impl CoverCacheState {
    fn new(max_entries: usize, max_bytes: u64) -> Self {
        Self {
            max_entries,
            max_bytes,
            memory_bytes: 0,
            tracked_disk_bytes: 0,
            epoch: 0,
            lru: VecDeque::new(),
            entries: HashMap::new(),
            hash_blobs: HashMap::new(),
            in_flight_keys: HashMap::new(),
            in_flight_hashes: HashMap::new(),
        }
    }

    fn finish_in_flight(&mut self, key: CoverKey, hash_key: Option<&str>, op: &Arc<InFlightOp>) {
        if self
            .in_flight_keys
            .get(&key)
            .is_some_and(|cur| Arc::ptr_eq(cur, op))
        {
            self.in_flight_keys.remove(&key);
        }
        if let Some(h) = hash_key
            && self
                .in_flight_hashes
                .get(h)
                .is_some_and(|cur| Arc::ptr_eq(cur, op))
        {
            self.in_flight_hashes.remove(h);
        }
    }

    fn touch_lru(&mut self, key: CoverKey) {
        if self.lru.back().copied() == Some(key) {
            return;
        }
        if let Some(pos) = self.lru.iter().position(|k| *k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key);
    }

    fn intern_blob(&mut self, version: &str, mime: &str, payload: CoverPayload) -> Arc<[u8]> {
        if let Some(existing) = self.hash_blobs.get_mut(version) {
            existing.refs += 1;
            return Arc::clone(&existing.bytes);
        }
        let shared = payload.into_arc();
        self.memory_bytes = self.memory_bytes.saturating_add(shared.len() as u64);
        self.hash_blobs.insert(
            version.to_owned(),
            SharedCoverBlob {
                bytes: Arc::clone(&shared),
                mime: mime.to_owned(),
                refs: 1,
            },
        );
        shared
    }

    fn release_blob(&mut self, version: &str) {
        let remove = if let Some(blob) = self.hash_blobs.get_mut(version) {
            blob.refs = blob.refs.saturating_sub(1);
            if blob.refs == 0 {
                Some(blob.bytes.len() as u64)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(freed) = remove {
            self.hash_blobs.remove(version);
            self.memory_bytes = self.memory_bytes.saturating_sub(freed);
        }
    }

    /// Removes every entry of `track_ids` with one pass over the entries and one over the LRU
    /// order. Returns the number of slots examined.
    fn remove_tracks(&mut self, track_ids: &HashSet<i64>) -> u64 {
        let examined = (self.entries.len() + self.lru.len()) as u64;
        let doomed: Vec<CoverKey> = self
            .entries
            .keys()
            .copied()
            .filter(|key| track_ids.contains(&key.track_id))
            .collect();
        for key in &doomed {
            if let Some(removed) = self.entries.remove(key) {
                self.tracked_disk_bytes =
                    self.tracked_disk_bytes.saturating_sub(removed.disk_bytes);
                self.release_blob(&removed.version);
            }
        }
        if !doomed.is_empty() {
            self.lru.retain(|key| !track_ids.contains(&key.track_id));
        }
        examined
    }

    fn remove_key(&mut self, key: CoverKey) -> Option<CoverLruEntry> {
        let removed = self.entries.remove(&key)?;
        if let Some(pos) = self.lru.iter().position(|k| *k == key) {
            self.lru.remove(pos);
        }
        self.tracked_disk_bytes = self.tracked_disk_bytes.saturating_sub(removed.disk_bytes);
        self.release_blob(&removed.version);
        Some(removed)
    }

    fn insert_and_collect_evictions(
        &mut self,
        dir: &Path,
        key: CoverKey,
        version: String,
        mime: String,
        payload: CoverPayload,
        stamp: DiskEntryStamp,
        preserve_protected_on_disk: bool,
    ) -> (Arc<[u8]>, Vec<(PathBuf, u64)>) {
        let _ = self.remove_key(key);
        let disk_bytes = stamp.bin_len.saturating_add(stamp.meta_len);
        let shared = self.intern_blob(&version, &mime, payload);
        self.entries.insert(
            key,
            CoverLruEntry {
                version,
                mime,
                bytes: Arc::clone(&shared),
                stamp,
                disk_bytes,
            },
        );
        self.tracked_disk_bytes = self.tracked_disk_bytes.saturating_add(disk_bytes);
        self.touch_lru(key);
        let evicted = self.evict_overflow(dir, Some(key), preserve_protected_on_disk);
        (shared, evicted)
    }

    fn evict_overflow(
        &mut self,
        dir: &Path,
        protect: Option<CoverKey>,
        preserve_protected_on_disk: bool,
    ) -> Vec<(PathBuf, u64)> {
        let mut evicted = Vec::new();
        while self.entries.len() > self.max_entries
            || self.memory_bytes > self.max_bytes
            || self.tracked_disk_bytes > self.max_bytes
        {
            let candidate = if self.max_entries == 0 || self.max_bytes == 0 {
                self.lru.front().copied()
            } else {
                self.lru
                    .iter()
                    .copied()
                    .find(|k| Some(*k) != protect)
                    .or_else(|| {
                        // Even the protected entry exceeds max_bytes; drop it from memory LRU.
                        self.lru.front().copied()
                    })
            };
            let Some(victim) = candidate else {
                break;
            };
            let remove_on_disk = Some(victim) != protect || !preserve_protected_on_disk;
            if let Some(entry) = self.remove_key(victim) {
                if remove_on_disk {
                    evicted.push((dir.join(victim.dir_name()), entry.disk_bytes));
                }
            } else {
                break;
            }
        }
        evicted
    }
}

#[derive(Debug)]
struct CoverCacheInner {
    taglib: Arc<dyn TaglibExecutor>,
    dir: PathBuf,
    state: Mutex<CoverCacheState>,
    hits: AtomicU64,
    misses: AtomicU64,
    deduped_reads: AtomicU64,
    evictions: AtomicU64,
    /// Entries, LRU slots and directory entries examined by invalidation (complexity tests).
    #[cfg(test)]
    scan_work: AtomicU64,
}

struct InFlightGuard<'a> {
    inner: &'a CoverCacheInner,
    key: CoverKey,
    hash_key: Option<String>,
    op: Arc<InFlightOp>,
    completed: bool,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.finish_in_flight(self.key, self.hash_key.as_deref(), &self.op);
            drop(state);
            self.op
                .finish(InFlightOutcome::Failed("cover read aborted".to_owned()));
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoverCache {
    inner: Arc<CoverCacheInner>,
}

/// Alias matching the UI v2 `PlaybackSettings.cover_cache_limit_bytes` contract.
pub type CoverArtCache = CoverCache;

struct CoverCommit<'a> {
    key: CoverKey,
    dir: &'a Path,
    epoch: u64,
    version: String,
    mime: String,
    payload: CoverPayload,
    stamp: DiskEntryStamp,
    preserve_disk_file: bool,
    in_flight: Option<(Option<&'a str>, &'a Arc<InFlightOp>)>,
    cached: bool,
}

impl CoverCache {
    pub fn new(cache_dir: impl AsRef<Path>) -> Self {
        Self::with_taglib(
            cache_dir.as_ref().to_path_buf(),
            in_process_taglib_executor(),
        )
    }

    pub fn with_taglib(cache_dir: impl Into<PathBuf>, taglib: Arc<dyn TaglibExecutor>) -> Self {
        Self::with_taglib_and_limits(
            cache_dir.into(),
            taglib,
            DEFAULT_COVER_CACHE_MAX_ENTRIES,
            DEFAULT_COVER_CACHE_MAX_BYTES,
        )
    }

    pub fn with_limits(cache_dir: impl AsRef<Path>, max_entries: usize, max_bytes: u64) -> Self {
        Self::with_taglib_and_limits(
            cache_dir.as_ref().to_path_buf(),
            in_process_taglib_executor(),
            max_entries,
            max_bytes,
        )
    }

    fn with_taglib_and_limits(
        dir: PathBuf,
        taglib: Arc<dyn TaglibExecutor>,
        max_entries: usize,
        max_bytes: u64,
    ) -> Self {
        Self {
            inner: Arc::new(CoverCacheInner {
                dir,
                taglib,
                state: Mutex::new(CoverCacheState::new(max_entries, max_bytes)),
                hits: AtomicU64::new(0),
                misses: AtomicU64::new(0),
                deduped_reads: AtomicU64::new(0),
                evictions: AtomicU64::new(0),
                #[cfg(test)]
                scan_work: AtomicU64::new(0),
            }),
        }
    }

    pub fn set_limits(&self, max_entries: usize, max_bytes: u64) {
        let evicted = {
            let mut state = self.lock_state();
            state.max_entries = max_entries;
            state.max_bytes = max_bytes;
            state.evict_overflow(&self.inner.dir, None, false)
        };
        self.unlink_evicted(evicted);
    }

    pub fn limits(&self) -> (usize, u64) {
        let state = self.lock_state();
        (state.max_entries, state.max_bytes)
    }

    /// Updates the maximum cover-art cache byte budget (`PlaybackSettings.cover_cache_limit_bytes`)
    /// while preserving `max_entries`, immediately evicting LRU entries if over budget.
    pub fn set_max_bytes(&self, max_bytes: u64) {
        let evicted = {
            let mut state = self.lock_state();
            state.max_bytes = max_bytes;
            state.evict_overflow(&self.inner.dir, None, false)
        };
        self.unlink_evicted(evicted);
    }

    /// Returns the configured maximum byte budget of this cover cache.
    pub fn max_bytes(&self) -> u64 {
        self.lock_state().max_bytes
    }

    /// Returns the current on-disk byte usage across cached cover entries.
    pub fn used_bytes(&self) -> Result<u64, AudioCacheError> {
        Ok(self.status()?.bytes)
    }

    /// Returns the current deduplicated in-memory cover payload bytes.
    pub fn memory_bytes(&self) -> u64 {
        self.lock_state().memory_bytes
    }

    pub fn telemetry(&self) -> CoverCacheTelemetry {
        let state = self.lock_state();
        CoverCacheTelemetry {
            hits: self.inner.hits.load(Ordering::Relaxed),
            misses: self.inner.misses.load(Ordering::Relaxed),
            deduped_reads: self.inner.deduped_reads.load(Ordering::Relaxed),
            evictions: self.inner.evictions.load(Ordering::Relaxed),
            memory_entries: state.entries.len(),
            memory_bytes: state.memory_bytes,
            unique_cover_hashes: state.hash_blobs.len(),
        }
    }

    fn entry_dir(&self, track_id: i64, size: i64, mtime: i64) -> PathBuf {
        self.inner
            .dir
            .join(format!("cover-{track_id}-{size}-{mtime}"))
    }

    fn lock_state(&self) -> MutexGuard<'_, CoverCacheState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn record_hit(&self) {
        self.inner.hits.fetch_add(1, Ordering::Relaxed);
        GLOBAL_COVER_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
    }

    fn record_miss(&self) {
        self.inner.misses.fetch_add(1, Ordering::Relaxed);
        GLOBAL_COVER_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }

    fn record_deduped(&self) {
        self.inner.deduped_reads.fetch_add(1, Ordering::Relaxed);
        GLOBAL_COVER_CACHE_DEDUPED.fetch_add(1, Ordering::Relaxed);
    }

    fn unlink_evicted(&self, evicted: Vec<(PathBuf, u64)>) {
        if evicted.is_empty() {
            return;
        }
        let mut count = 0u64;
        for (path, _) in evicted {
            if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir())
                && fs::remove_dir_all(&path).is_ok()
            {
                count += 1;
            }
        }
        if count > 0 {
            self.inner.evictions.fetch_add(count, Ordering::Relaxed);
            GLOBAL_COVER_CACHE_EVICTIONS.fetch_add(count, Ordering::Relaxed);
        }
    }

    pub fn get_cover(
        &self,
        track_id: i64,
        audio_path: impl AsRef<Path>,
        size: i64,
        mtime: i64,
    ) -> Result<Option<CachedCoverResult>, AudioCacheError> {
        self.get_cover_with_hash(track_id, audio_path, size, mtime, None)
    }

    pub fn get_cover_with_hash(
        &self,
        track_id: i64,
        audio_path: impl AsRef<Path>,
        size: i64,
        mtime: i64,
        cover_hash_hint: Option<&str>,
    ) -> Result<Option<CachedCoverResult>, AudioCacheError> {
        let Some(shared) =
            self.get_cover_shared(track_id, audio_path, size, mtime, cover_hash_hint)?
        else {
            return Ok(None);
        };
        Ok(Some(CachedCoverResult {
            version: shared.version,
            mime: shared.mime,
            bytes: shared.bytes.as_ref().to_vec(),
            cached: shared.cached,
        }))
    }

    pub fn get_cover_shared(
        &self,
        track_id: i64,
        audio_path: impl AsRef<Path>,
        size: i64,
        mtime: i64,
        cover_hash_hint: Option<&str>,
    ) -> Result<Option<SharedCachedCover>, AudioCacheError> {
        self.resolve_cover_inner(
            track_id,
            audio_path.as_ref(),
            size,
            mtime,
            cover_hash_hint,
            false,
        )
    }

    pub fn get_cover_file(
        &self,
        track_id: i64,
        audio_path: impl AsRef<Path>,
        size: i64,
        mtime: i64,
    ) -> Result<Option<CachedCoverFile>, AudioCacheError> {
        self.get_cover_file_with_hash(track_id, audio_path, size, mtime, None)
    }

    pub fn get_cover_file_with_hash(
        &self,
        track_id: i64,
        audio_path: impl AsRef<Path>,
        size: i64,
        mtime: i64,
        cover_hash_hint: Option<&str>,
    ) -> Result<Option<CachedCoverFile>, AudioCacheError> {
        let audio_path = audio_path.as_ref();
        cache_directory_exists(&self.inner.dir)?;
        let key = CoverKey {
            track_id,
            size,
            mtime,
        };
        let dir = self.entry_dir(track_id, size, mtime);
        cache_directory_exists(&dir)?;
        let meta_path = dir.join("meta.json");
        let bin_path = dir.join("original");

        // Zero-copy fast path: if disk stamp matches in-memory LRU, never copy cover bytes!
        if let Some(stamp) = stat_entry_files(&meta_path, &bin_path) {
            let mem_hit = {
                let mut state = self.lock_state();
                let found = state
                    .entries
                    .get(&key)
                    .filter(|entry| entry.stamp == stamp)
                    .map(|entry| (entry.version.clone(), entry.mime.clone()));
                if found.is_some() {
                    state.touch_lru(key);
                }
                found
            };
            if let Some((version, mime)) = mem_hit {
                self.record_hit();
                return Ok(Some(CachedCoverFile {
                    version,
                    mime,
                    file_path: bin_path,
                }));
            }
            // Cold-start disk metadata hit: read only `meta.json` instead of loading `original` into RAM.
            if let Some((version, mime)) = read_cache_meta_only(&meta_path, stamp.bin_len)? {
                self.record_hit();
                return Ok(Some(CachedCoverFile {
                    version,
                    mime,
                    file_path: bin_path,
                }));
            }
        }

        let Some(shared) =
            self.resolve_cover_inner(track_id, audio_path, size, mtime, cover_hash_hint, true)?
        else {
            return Ok(None);
        };
        Ok(Some(CachedCoverFile {
            version: shared.version,
            mime: shared.mime,
            file_path: bin_path,
        }))
    }

    fn commit_entry(&self, c: CoverCommit<'_>) -> SharedCachedCover {
        let (inserted, shared, evicted) = {
            let mut state = self.lock_state();
            if let Some((hash_key, op)) = c.in_flight {
                state.finish_in_flight(c.key, hash_key, op);
            }
            if state.epoch == c.epoch {
                let (shared, evicted) = state.insert_and_collect_evictions(
                    &self.inner.dir,
                    c.key,
                    c.version.clone(),
                    c.mime.clone(),
                    c.payload,
                    c.stamp,
                    c.preserve_disk_file,
                );
                (true, shared, evicted)
            } else {
                (false, c.payload.into_arc(), Vec::new())
            }
        };
        if let Some((_, op)) = c.in_flight {
            op.finish(InFlightOutcome::Ready(Some((
                c.version.clone(),
                c.mime.clone(),
                Arc::clone(&shared),
            ))));
        }
        if inserted {
            self.unlink_evicted(evicted);
        } else if !c.preserve_disk_file {
            let _ = fs::remove_dir_all(c.dir);
        }
        SharedCachedCover {
            version: c.version,
            mime: c.mime,
            bytes: shared,
            cached: c.cached,
        }
    }

    fn resolve_cover_inner(
        &self,
        track_id: i64,
        audio_path: &Path,
        size: i64,
        mtime: i64,
        cover_hash_hint: Option<&str>,
        preserve_disk_file: bool,
    ) -> Result<Option<SharedCachedCover>, AudioCacheError> {
        cache_directory_exists(&self.inner.dir)?;
        let key = CoverKey {
            track_id,
            size,
            mtime,
        };
        let dir = self.entry_dir(track_id, size, mtime);
        cache_directory_exists(&dir)?;
        let meta_path = dir.join("meta.json");
        let bin_path = dir.join("original");
        let disk_stamp = stat_entry_files(&meta_path, &bin_path);

        // Step 1: Check bounded in-memory LRU or single-flight map (nanoseconds, ZERO disk I/O).
        enum Action {
            MemoryHit(SharedCachedCover),
            WaitSameKey(Arc<InFlightOp>),
            WaitSameHash {
                op: Arc<InFlightOp>,
                wait_epoch: u64,
                expected_hint: String,
            },
            Load {
                op: Arc<InFlightOp>,
                owned_hash_key: Option<String>,
                epoch: u64,
                preloaded_blob: Option<SharedCoverTuple>,
            },
        }

        let action = {
            let mut state = self.lock_state();
            if let Some(stamp) = disk_stamp
                && let Some(hit) = state
                    .entries
                    .get(&key)
                    .filter(|entry| entry.stamp == stamp)
                    .map(|entry| SharedCachedCover {
                        version: entry.version.clone(),
                        mime: entry.mime.clone(),
                        bytes: Arc::clone(&entry.bytes),
                        cached: true,
                    })
            {
                state.touch_lru(key);
                Action::MemoryHit(hit)
            } else if let Some(existing_op) = state.in_flight_keys.get(&key).cloned() {
                Action::WaitSameKey(existing_op)
            } else {
                // Cross-track hash deduplication requires a full 64-hex BLAKE3 digest; shorter or
                // non-hex hints safely bypass cross-track dedup.
                let normalized_hint = cover_hash_hint
                    .map(str::trim)
                    .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(str::to_ascii_lowercase);
                if let Some(hint) = &normalized_hint
                    && disk_stamp.is_none()
                    && let Some(hash_op) = state.in_flight_hashes.get(hint).cloned()
                {
                    Action::WaitSameHash {
                        op: hash_op,
                        wait_epoch: state.epoch,
                        expected_hint: hint.clone(),
                    }
                } else {
                    let preloaded_blob = normalized_hint.as_ref().and_then(|hint| {
                        state
                            .hash_blobs
                            .get(hint)
                            .map(|blob| (hint.clone(), blob.mime.clone(), Arc::clone(&blob.bytes)))
                    });
                    let op = Arc::new(InFlightOp::new());
                    state.in_flight_keys.insert(key, Arc::clone(&op));
                    let owned_hash_key = if let Some(hint) = normalized_hint
                        && !state.in_flight_hashes.contains_key(&hint)
                    {
                        state.in_flight_hashes.insert(hint.clone(), Arc::clone(&op));
                        Some(hint)
                    } else {
                        None
                    };
                    Action::Load {
                        op,
                        owned_hash_key,
                        epoch: state.epoch,
                        preloaded_blob,
                    }
                }
            }
        };

        match action {
            Action::MemoryHit(hit) => {
                self.record_hit();
                Ok(Some(hit))
            }
            Action::WaitSameKey(op) => {
                let waited = op.wait()?;
                self.record_deduped();
                let Some((version, mime, bytes)) = waited else {
                    return Ok(None);
                };
                if preserve_disk_file && stat_entry_files(&meta_path, &bin_path).is_none() {
                    let _ =
                        write_cover_entry(&dir, &meta_path, &bin_path, &version, &mime, &bytes)?;
                }
                self.record_hit();
                Ok(Some(SharedCachedCover {
                    version,
                    mime,
                    bytes,
                    cached: true,
                }))
            }
            Action::WaitSameHash {
                op,
                wait_epoch,
                expected_hint,
            } => {
                // Cross-track hint wait: if the other track errored, had no cover, or mismatched
                // the hint, or if THIS track's own file is unreadable, fall back to direct load!
                if let Ok(Some((version, mime, bytes))) = op.wait()
                    && version == expected_hint
                    && File::open(audio_path).is_ok()
                {
                    let epoch_ok = self.lock_state().epoch == wait_epoch;
                    if (epoch_ok || preserve_disk_file)
                        && stat_entry_files(&meta_path, &bin_path).is_none()
                    {
                        let stamp = write_cover_entry(
                            &dir, &meta_path, &bin_path, &version, &mime, &bytes,
                        )?;
                        let _ = self.commit_entry(CoverCommit {
                            key,
                            dir: &dir,
                            epoch: wait_epoch,
                            version: version.clone(),
                            mime: mime.clone(),
                            payload: CoverPayload::Shared(Arc::clone(&bytes)),
                            stamp,
                            preserve_disk_file,
                            in_flight: None,
                            cached: true,
                        });
                    }
                    self.record_deduped();
                    self.record_hit();
                    return Ok(Some(SharedCachedCover {
                        version,
                        mime,
                        bytes,
                        cached: true,
                    }));
                }
                self.resolve_cover_inner(
                    track_id,
                    audio_path,
                    size,
                    mtime,
                    None,
                    preserve_disk_file,
                )
            }
            Action::Load {
                op,
                owned_hash_key,
                epoch,
                preloaded_blob,
            } => {
                let mut guard = InFlightGuard {
                    inner: &self.inner,
                    key,
                    hash_key: owned_hash_key.clone(),
                    op: Arc::clone(&op),
                    completed: false,
                };

                // Step 2: Unlocked disk cache check.
                if disk_stamp.is_some()
                    && let Some(hit) = read_cache_hit(&meta_path, &bin_path)?
                {
                    let fresh_stamp =
                        stat_entry_files(&meta_path, &bin_path).unwrap_or(DiskEntryStamp {
                            meta_len: 0,
                            meta_modified: None,
                            bin_len: hit.bytes.len() as u64,
                        });
                    guard.completed = true;
                    let res = self.commit_entry(CoverCommit {
                        key,
                        dir: &dir,
                        epoch,
                        version: hit.version,
                        mime: hit.mime,
                        payload: CoverPayload::Owned(hit.bytes),
                        stamp: fresh_stamp,
                        preserve_disk_file: true,
                        in_flight: Some((owned_hash_key.as_deref(), &op)),
                        cached: true,
                    });
                    self.record_hit();
                    return Ok(Some(res));
                }

                // Step 3: If another track already loaded the exact same BLAKE3 cover hash in memory,
                // reuse its `Arc<[u8]>` zero-copy without calling TagLib to re-decode artwork!
                if let Some((version, mime, shared_bytes)) = preloaded_blob
                    && File::open(audio_path).is_ok()
                {
                    let stamp = write_cover_entry(
                        &dir,
                        &meta_path,
                        &bin_path,
                        &version,
                        &mime,
                        &shared_bytes,
                    )?;
                    guard.completed = true;
                    let res = self.commit_entry(CoverCommit {
                        key,
                        dir: &dir,
                        epoch,
                        version,
                        mime,
                        payload: CoverPayload::Shared(shared_bytes),
                        stamp,
                        preserve_disk_file,
                        in_flight: Some((owned_hash_key.as_deref(), &op)),
                        cached: true,
                    });
                    self.record_deduped();
                    self.record_hit();
                    return Ok(Some(res));
                }

                // Step 4: Full TagLib extraction + atomic disk write (100% OUTSIDE any mutex!).
                let extracted = extract_and_write_cover(
                    self.inner.taglib.as_ref(),
                    audio_path,
                    &dir,
                    &meta_path,
                    &bin_path,
                );
                match extracted {
                    Err(err) => {
                        self.lock_state()
                            .finish_in_flight(key, owned_hash_key.as_deref(), &op);
                        guard.completed = true;
                        op.finish(InFlightOutcome::Failed(err.to_string()));
                        self.record_miss();
                        Err(err)
                    }
                    Ok(None) => {
                        {
                            let mut state = self.lock_state();
                            state.remove_key(key);
                            state.finish_in_flight(key, owned_hash_key.as_deref(), &op);
                        }
                        guard.completed = true;
                        op.finish(InFlightOutcome::Ready(None));
                        self.record_miss();
                        Ok(None)
                    }
                    Ok(Some(extracted)) => {
                        guard.completed = true;
                        let res = self.commit_entry(CoverCommit {
                            key,
                            dir: &dir,
                            epoch,
                            version: extracted.version,
                            mime: extracted.mime,
                            payload: CoverPayload::Owned(extracted.bytes),
                            stamp: extracted.stamp,
                            preserve_disk_file,
                            in_flight: Some((owned_hash_key.as_deref(), &op)),
                            cached: false,
                        });
                        self.record_miss();
                        Ok(Some(res))
                    }
                }
            }
        }
    }

    /// Drops every cached cover of `track_id`. Returns the number of disk entries removed.
    pub fn invalidate_track(&self, track_id: i64) -> Result<usize, AudioCacheError> {
        self.invalidate_tracks(&[track_id])
    }

    /// Drops every cached cover of the given tracks in one pass over memory and one directory
    /// scan, however many ids there are. Returns the number of disk entries removed.
    pub fn invalidate_tracks(&self, track_ids: &[i64]) -> Result<usize, AudioCacheError> {
        if track_ids.is_empty() {
            return Ok(0);
        }
        let ids: HashSet<i64> = track_ids.iter().copied().collect();
        {
            let mut state = self.lock_state();
            state.epoch = state.epoch.wrapping_add(1);
            let removed = state.remove_tracks(&ids);
            self.record_scan_work(removed);
        }
        if !cache_directory_exists(&self.inner.dir)? {
            return Ok(0);
        }
        let mut removed = 0;
        let mut scanned = 0;
        for entry in fs::read_dir(&self.inner.dir)? {
            let entry = entry?;
            scanned += 1;
            let name = entry.file_name();
            let Some(track_id) = name.to_str().and_then(CoverKey::track_id_of_dir) else {
                continue;
            };
            if ids.contains(&track_id) && entry.file_type()?.is_dir() {
                match fs::remove_dir_all(entry.path()) {
                    Ok(()) => removed += 1,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
            }
        }
        self.record_scan_work(scanned);
        Ok(removed)
    }

    #[cfg(test)]
    fn record_scan_work(&self, items: u64) {
        self.inner.scan_work.fetch_add(items, Ordering::Relaxed);
    }

    #[cfg(not(test))]
    fn record_scan_work(&self, _items: u64) {}

    pub fn status(&self) -> Result<CoverCacheStatus, AudioCacheError> {
        if !cache_directory_exists(&self.inner.dir)? {
            return Ok(CoverCacheStatus {
                entries: 0,
                bytes: 0,
            });
        }
        let mut entries = 0;
        let mut bytes = 0u64;
        for entry in fs::read_dir(&self.inner.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !entry.file_type()?.is_dir() || !name.starts_with("cover-") {
                continue;
            }
            entries += 1;
            for file_name in ["original", "meta.json"] {
                let path = entry.path().join(file_name);
                match fs::symlink_metadata(&path) {
                    Ok(meta) => bytes += meta.len(),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
            }
        }
        Ok(CoverCacheStatus { entries, bytes })
    }

    pub fn clear(&self) -> Result<(), AudioCacheError> {
        {
            let mut state = self.lock_state();
            state.epoch = state.epoch.wrapping_add(1);
            state.lru.clear();
            state.entries.clear();
            state.hash_blobs.clear();
            state.memory_bytes = 0;
            state.tracked_disk_bytes = 0;
        }
        if !cache_directory_exists(&self.inner.dir)? {
            return Ok(());
        }
        for entry in fs::read_dir(&self.inner.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type()?.is_dir() && name.starts_with("cover-") {
                match fs::remove_dir_all(entry.path()) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(err.into()),
                }
            }
        }
        Ok(())
    }
}

fn stat_entry_files(meta_path: &Path, bin_path: &Path) -> Option<DiskEntryStamp> {
    let meta = fs::symlink_metadata(meta_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let bin = fs::symlink_metadata(bin_path).ok()?;
    if !bin.is_file() {
        return None;
    }
    Some(DiskEntryStamp {
        meta_len: meta.len(),
        meta_modified: meta.modified().ok(),
        bin_len: bin.len(),
    })
}

fn write_cover_entry(
    dir: &Path,
    meta_path: &Path,
    bin_path: &Path,
    version: &str,
    mime: &str,
    data: &[u8],
) -> Result<DiskEntryStamp, AudioCacheError> {
    fs::create_dir_all(dir)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_bin = dir.join(format!(".original.tmp-{pid}-{seq}"));
    let tmp_meta = dir.join(format!(".meta.tmp-{pid}-{seq}"));
    let meta_bytes = serde_json::to_vec(&CoverMetaOut {
        version,
        mime,
        size_bytes: data.len() as u64,
    })
    .map_err(|err| AudioCacheError::InvalidMetadata(err.to_string()))?;
    atomic_replace(&tmp_bin, bin_path, data)?;
    atomic_replace(&tmp_meta, meta_path, &meta_bytes)?;
    Ok(
        stat_entry_files(meta_path, bin_path).unwrap_or(DiskEntryStamp {
            meta_len: meta_bytes.len() as u64,
            meta_modified: None,
            bin_len: data.len() as u64,
        }),
    )
}

struct ExtractedCover {
    version: String,
    mime: String,
    bytes: Vec<u8>,
    stamp: DiskEntryStamp,
}

fn is_disc_artwork_container(audio_path: &Path) -> bool {
    audio_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("iso") || ext.eq_ignore_ascii_case("dff"))
}

/// Searches the parent directory of an SACD `.iso` or `.dff` disc image for external sibling
/// cover artwork (`{cover,folder,front,album}.{jpg,jpeg,png,webp}`, case-insensitive).
///
/// Strictly returns `None` for all other extensions (such as `.mp3`, `.flac`, `.dsf`, `.wv`) so
/// tracks without embedded artwork preserve `NoCover` semantics.
pub fn find_disc_folder_artwork(audio_path: &Path) -> Option<(PathBuf, &'static str)> {
    if !is_disc_artwork_container(audio_path) {
        return None;
    }
    let parent = audio_path.parent()?;
    let entries = fs::read_dir(parent).ok()?;

    const STEMS: [&str; 4] = ["cover", "folder", "front", "album"];
    const EXTS: [(&str, &str); 4] = [
        ("jpg", "image/jpeg"),
        ("jpeg", "image/jpeg"),
        ("png", "image/png"),
        ("webp", "image/webp"),
    ];

    let mut best: Option<(usize, usize, PathBuf, &'static str)> = None;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(stem_rank) = STEMS.iter().position(|s| stem.eq_ignore_ascii_case(s)) else {
            continue;
        };
        let Some((ext_rank, (_, mime))) = EXTS
            .iter()
            .enumerate()
            .find(|(_, (candidate, _))| ext.eq_ignore_ascii_case(candidate))
        else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((best_stem, best_ext, best_path, _)) => {
                (stem_rank, ext_rank, &path) < (*best_stem, *best_ext, best_path)
            }
        };
        if replace {
            best = Some((stem_rank, ext_rank, path, *mime));
        }
    }

    best.map(|(_, _, path, mime)| (path, mime))
}

fn extract_and_write_cover(
    taglib: &dyn TaglibExecutor,
    audio_path: &Path,
    dir: &Path,
    meta_path: &Path,
    bin_path: &Path,
) -> Result<Option<ExtractedCover>, AudioCacheError> {
    let cover = if is_disc_artwork_container(audio_path) {
        match taglib.read_primary_cover(audio_path) {
            Ok((_, Some(embedded))) => Some(embedded),
            Ok((_, None)) | Err(_) => {
                if !audio_path.is_file() {
                    return Err(AudioCacheError::Io(io::Error::new(
                        io::ErrorKind::NotFound,
                        format!("Disc audio file is missing: {}", audio_path.display()),
                    )));
                }
                if let Some((art_path, mime)) = find_disc_folder_artwork(audio_path) {
                    let bytes = fs::read(art_path)?;
                    Some((bytes, mime.to_owned()))
                } else {
                    None
                }
            }
        }
    } else {
        let (_, cover) = taglib
            .read_primary_cover(audio_path)
            .map_err(|err| AudioCacheError::Metadata(err.to_string()))?;
        cover
    };
    let Some((bytes, mut mime)) = cover else {
        return Ok(None);
    };
    if mime.is_empty() {
        mime = "application/octet-stream".to_owned();
    }
    let version = cover_hash(&bytes);
    let stamp = write_cover_entry(dir, meta_path, bin_path, &version, &mime, &bytes)?;
    Ok(Some(ExtractedCover {
        version,
        mime,
        bytes,
        stamp,
    }))
}

fn parse_cover_meta(meta_path: &Path) -> Result<Option<CoverMeta>, AudioCacheError> {
    let raw = match fs::read_to_string(meta_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let parsed: CoverMeta = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(_) => return Ok(None),
    };
    // Keep accepting any non-empty version (including legacy 16-hex on-disk entries) so existing
    // caches remain readable without forcing a re-extraction storm; newly written entries always
    // emit the full 64-hex BLAKE3 digest.
    if parsed.version.is_empty() || parsed.mime.is_empty() {
        return Ok(None);
    }
    Ok(Some(parsed))
}

fn read_cache_meta_only(
    meta_path: &Path,
    expected_bin_len: u64,
) -> Result<Option<(String, String)>, AudioCacheError> {
    let Some(parsed) = parse_cover_meta(meta_path)? else {
        return Ok(None);
    };
    if parsed.size_bytes != expected_bin_len {
        return Ok(None);
    }
    Ok(Some((parsed.version, parsed.mime)))
}

fn read_cache_hit(
    meta_path: &Path,
    bin_path: &Path,
) -> Result<Option<CachedCoverResult>, AudioCacheError> {
    let Some(parsed) = parse_cover_meta(meta_path)? else {
        return Ok(None);
    };
    // `sizeBytes` is part of the on-disk schema; a missing or negative value fails parsing.
    let bytes = match fs::read(bin_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    if bytes.len() as u64 != parsed.size_bytes {
        return Ok(None);
    }
    Ok(Some(CachedCoverResult {
        version: parsed.version,
        mime: parsed.mime,
        bytes,
        cached: true,
    }))
}

fn atomic_replace(tmp: &Path, final_path: &Path, bytes: &[u8]) -> Result<(), AudioCacheError> {
    // Disposable cover cache: write temp + rename atomically without per-file F_FULLFSYNC
    // stalls; `read_cache_hit` validates JSON + exact `size_bytes` and re-extracts on any miss.
    {
        let mut file = File::create(tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
    }
    if let Err(err) = fs::rename(tmp, final_path) {
        let _ = fs::remove_file(tmp);
        return Err(err.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
