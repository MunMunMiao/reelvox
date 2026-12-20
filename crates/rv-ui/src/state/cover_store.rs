//! Bounded LRU cover cache store across thumbnail, display (512/1024 px), and full-resolution tiers.

use gpui_kit::RenderImage;
use rv_plugin_api::CoverLoad;
use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

pub(super) const COVER_THUMBNAIL_MAX_EDGE: u32 = 128;
pub(crate) const COVER_DISPLAY_512_MAX_EDGE: u32 = 512;
pub(crate) const COVER_DISPLAY_1024_MAX_EDGE: u32 = 1024;

pub(super) const MAX_COVER_CACHE_ENTRIES: usize = 256;
pub(super) const MAX_THUMB_HASH_ENTRIES: usize = 256;
const MAX_DISPLAY_512_COVERS: usize = 16;
const MAX_DISPLAY_1024_COVERS: usize = 8;
const MAX_FULL_COVERS: usize = 4;

pub(super) type CoverKey = (i64, Option<String>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CoverTier {
    /// Packed-atlas display cover (<= 512 px edge, <= 1 MiB BGRA).
    Display512,
    /// High-DPI large display cover (<= 1024 px edge, <= 4 MiB BGRA).
    Display1024,
    /// Native resolution for zoomable cover viewer and lightbox.
    Full,
}

impl CoverTier {
    /// Maps a requested physical pixel edge into a bounded display tier (`None` => 128 px thumbnail).
    pub(crate) const fn from_max_edge(max_edge_px: u32) -> Option<Self> {
        if max_edge_px <= COVER_THUMBNAIL_MAX_EDGE {
            None
        } else if max_edge_px <= COVER_DISPLAY_512_MAX_EDGE {
            Some(Self::Display512)
        } else {
            Some(Self::Display1024)
        }
    }

    pub(crate) const fn max_edge(self) -> Option<u32> {
        match self {
            Self::Display512 => Some(COVER_DISPLAY_512_MAX_EDGE),
            Self::Display1024 => Some(COVER_DISPLAY_1024_MAX_EDGE),
            Self::Full => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct CachedCover {
    pub image: Option<Arc<RenderImage>>,
    pub full_res: bool,
}

#[derive(Clone)]
pub(super) struct CachedThumb {
    pub image: Arc<RenderImage>,
    pub full_res: bool,
}

#[derive(Clone)]
struct TierEntry {
    image: Option<Arc<RenderImage>>,
    /// True when `image` is already at native source resolution.
    full_res: bool,
}

pub(super) struct TierCache {
    max_entries: usize,
    by_key: VecDeque<(CoverKey, TierEntry)>,
    by_hash: VecDeque<(String, Arc<RenderImage>, bool)>,
    inflight_key: HashMap<CoverKey, u64>,
    inflight_hash: HashMap<String, Vec<(i64, u64)>>,
}

impl TierCache {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries,
            by_key: VecDeque::with_capacity(max_entries),
            by_hash: VecDeque::with_capacity(max_entries),
            inflight_key: HashMap::new(),
            inflight_hash: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.by_key.clear();
        self.by_hash.clear();
        self.inflight_key.clear();
        self.inflight_hash.clear();
    }

    fn peek_by_key(&self, track_id: i64, hash: Option<&str>) -> Option<&TierEntry> {
        self.by_key
            .iter()
            .find(|((id, entry_hash), _)| *id == track_id && entry_hash.as_deref() == hash)
            .map(|(_, entry)| entry)
    }

    fn touch_by_key(&mut self, track_id: i64, hash: Option<&str>) -> Option<TierEntry> {
        let index = self
            .by_key
            .iter()
            .position(|((id, entry_hash), _)| *id == track_id && entry_hash.as_deref() == hash)?;
        let item = self.by_key.remove(index)?;
        let entry = item.1.clone();
        self.by_key.push_back(item);
        Some(entry)
    }

    fn peek_by_hash(&self, hash: &str) -> Option<(&Arc<RenderImage>, bool)> {
        self.by_hash
            .iter()
            .find(|(entry_hash, _, _)| entry_hash == hash)
            .map(|(_, image, full_res)| (image, *full_res))
    }

    fn touch_by_hash(&mut self, hash: &str) -> Option<(Arc<RenderImage>, bool)> {
        let index = self
            .by_hash
            .iter()
            .position(|(entry_hash, _, _)| entry_hash == hash)?;
        let item = self.by_hash.remove(index)?;
        let result = (Arc::clone(&item.1), item.2);
        self.by_hash.push_back(item);
        Some(result)
    }

    fn insert_by_key(&mut self, key: CoverKey, entry: TierEntry) {
        if let Some(index) = self.by_key.iter().position(|(cached, _)| *cached == key) {
            self.by_key.remove(index);
        } else if self.by_key.len() >= self.max_entries {
            self.by_key.pop_front();
        }
        self.by_key.push_back((key, entry));
    }

    fn insert_by_hash(&mut self, hash: String, image: Arc<RenderImage>, full_res: bool) {
        if let Some(index) = self
            .by_hash
            .iter()
            .position(|(entry_hash, _, _)| entry_hash == &hash)
        {
            self.by_hash.remove(index);
        } else if self.by_hash.len() >= self.max_entries {
            self.by_hash.pop_front();
        }
        self.by_hash.push_back((hash, image, full_res));
    }

    pub(super) fn is_inflight(&self, track_id: i64, hash: Option<&str>) -> bool {
        self.inflight_key
            .keys()
            .any(|(id, item_hash)| *id == track_id && item_hash.as_deref() == hash)
            || hash.is_some_and(|h| self.inflight_hash.contains_key(h))
    }

    pub(super) fn begin_inflight(
        &mut self,
        track_id: i64,
        hash: Option<String>,
        revision: u64,
    ) -> bool {
        self.inflight_key.insert((track_id, hash.clone()), revision);
        if let Some(h) = hash {
            if let Some(waiters) = self.inflight_hash.get_mut(&h) {
                waiters.push((track_id, revision));
                return false;
            }
            self.inflight_hash.insert(h, Vec::new());
        }
        true
    }

    fn finish_key(&mut self, track_id: i64, hash: Option<&str>, revision: u64) -> bool {
        let key = (track_id, hash.map(str::to_owned));
        if self.inflight_key.get(&key) == Some(&revision) {
            self.inflight_key.remove(&key);
            true
        } else {
            false
        }
    }

    fn is_key_inflight_rev(&self, track_id: i64, hash: Option<&str>, revision: u64) -> bool {
        self.inflight_key.iter().any(|((id, item_hash), rev)| {
            *id == track_id && item_hash.as_deref() == hash && *rev == revision
        })
    }

    pub(super) fn complete_decode(
        &mut self,
        track_id: i64,
        requested: Option<&str>,
        revision: u64,
        decoded: Option<(Arc<RenderImage>, bool)>,
    ) -> (bool, Vec<(i64, u64)>) {
        let waiters = requested
            .and_then(|h| self.inflight_hash.remove(h))
            .unwrap_or_default();
        let leader_valid = self.finish_key(track_id, requested, revision);
        let requested_owned = requested.map(str::to_owned);
        match (leader_valid, decoded) {
            (true, Some((image, full_res))) => {
                if let Some(h) = requested_owned.clone() {
                    self.insert_by_hash(h, Arc::clone(&image), full_res);
                }
                self.insert_by_key(
                    (track_id, requested_owned.clone()),
                    TierEntry {
                        image: Some(Arc::clone(&image)),
                        full_res,
                    },
                );
                for (waiter_id, waiter_rev) in waiters {
                    if self.finish_key(waiter_id, requested, waiter_rev) {
                        self.insert_by_key(
                            (waiter_id, requested_owned.clone()),
                            TierEntry {
                                image: Some(Arc::clone(&image)),
                                full_res,
                            },
                        );
                    }
                }
                (true, Vec::new())
            }
            (true, None) => {
                self.insert_by_key(
                    (track_id, requested_owned),
                    TierEntry {
                        image: None,
                        full_res: true,
                    },
                );
                let retries = waiters
                    .into_iter()
                    .filter(|&(waiter_id, waiter_rev)| {
                        self.is_key_inflight_rev(waiter_id, requested, waiter_rev)
                    })
                    .collect();
                (true, retries)
            }
            (false, _) => {
                let retries = waiters
                    .into_iter()
                    .filter(|&(waiter_id, waiter_rev)| {
                        self.is_key_inflight_rev(waiter_id, requested, waiter_rev)
                    })
                    .collect();
                (false, retries)
            }
        }
    }

    fn retain_not_in(&mut self, removed: &HashSet<i64>) -> Vec<String> {
        let mut removed_hashes = Vec::new();
        self.by_key.retain(|((track_id, hash), _)| {
            if removed.contains(track_id) {
                if let Some(h) = hash {
                    removed_hashes.push(h.clone());
                }
                false
            } else {
                true
            }
        });
        self.inflight_key
            .retain(|(track_id, _), _| !removed.contains(track_id));
        for waiters in self.inflight_hash.values_mut() {
            waiters.retain(|(track_id, _)| !removed.contains(track_id));
        }
        removed_hashes
    }

    fn drop_orphaned_hashes(&mut self, orphaned: &HashSet<String>) {
        self.by_hash.retain(|(hash, _, _)| !orphaned.contains(hash));
    }

    fn referenced_hashes<'a>(&'a self, out: &mut HashSet<&'a str>) {
        for ((_, hash), _) in &self.by_key {
            if let Some(h) = hash.as_deref() {
                out.insert(h);
            }
        }
    }

    fn clear_track(&mut self, track_id: i64, hash: Option<&str>) {
        self.by_key
            .retain(|((id, item_hash), _)| !(*id == track_id && item_hash.as_deref() == hash));
        self.inflight_key
            .retain(|(id, item_hash), _| !(*id == track_id && item_hash.as_deref() == hash));
    }
}

/// Bounded cover caches with lazy LRU eviction across thumbnail, display, and full tiers.
///
/// Every hit stamps the entry from a logical clock, through `&self` too (render-time lookups
/// via `cached_cover_image` count as uses). The eviction queues hold the stamp an entry had
/// when queued; eviction pops the front and re-queues it once if it was used since, so a hit
/// is O(1) and a hot cover is never evicted ahead of a cold one.
pub(super) struct CoverCacheStore {
    entries: HashMap<i64, Vec<(Option<String>, CachedCover)>>,
    order: VecDeque<(CoverKey, u64)>,
    /// Last use of each track's entries.
    used: HashMap<i64, Cell<u64>>,
    inflight: HashMap<i64, Vec<(Option<String>, u64)>>,
    thumbs_by_hash: HashMap<String, CachedThumb>,
    thumb_order: VecDeque<(String, u64)>,
    thumb_used: HashMap<String, Cell<u64>>,
    inflight_hashes: HashMap<String, Vec<(i64, u64)>>,
    pub(super) display_512: TierCache,
    display_1024: TierCache,
    full_covers: TierCache,
    clock: Cell<u64>,
    pub(super) count: usize,
    pub(super) revision: u64,
    #[cfg(any(test, feature = "test-support"))]
    pub(super) decode_spawns: usize,
}

impl Default for CoverCacheStore {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            used: HashMap::new(),
            inflight: HashMap::new(),
            thumbs_by_hash: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumb_used: HashMap::new(),
            inflight_hashes: HashMap::new(),
            display_512: TierCache::new(MAX_DISPLAY_512_COVERS),
            display_1024: TierCache::new(MAX_DISPLAY_1024_COVERS),
            full_covers: TierCache::new(MAX_FULL_COVERS),
            clock: Cell::new(0),
            count: 0,
            revision: 0,
            #[cfg(any(test, feature = "test-support"))]
            decode_spawns: 0,
        }
    }
}

fn image_fits_max_edge(image: &RenderImage, max_edge: u32) -> bool {
    let size = image.size(0);
    let max_edge = i32::try_from(max_edge).unwrap_or(i32::MAX);
    size.width.0 <= max_edge && size.height.0 <= max_edge
}

impl CoverCacheStore {
    fn tick(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    pub(super) fn tier_ref(&self, tier: CoverTier) -> &TierCache {
        match tier {
            CoverTier::Display512 => &self.display_512,
            CoverTier::Display1024 => &self.display_1024,
            CoverTier::Full => &self.full_covers,
        }
    }

    pub(super) fn tier_mut(&mut self, tier: CoverTier) -> &mut TierCache {
        match tier {
            CoverTier::Display512 => &mut self.display_512,
            CoverTier::Display1024 => &mut self.display_1024,
            CoverTier::Full => &mut self.full_covers,
        }
    }

    pub(super) fn clear(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.entries.clear();
        self.order.clear();
        self.used.clear();
        self.inflight.clear();
        self.thumbs_by_hash.clear();
        self.thumb_order.clear();
        self.thumb_used.clear();
        self.inflight_hashes.clear();
        self.display_512.clear();
        self.display_1024.clear();
        self.full_covers.clear();
        self.count = 0;
    }

    pub(super) fn retain_not_in(&mut self, track_ids: &[i64]) {
        self.revision = self.revision.wrapping_add(1);
        let removed: HashSet<i64> = track_ids.iter().copied().collect();
        let mut removed_hashes = Vec::new();
        self.entries.retain(|track_id, items| {
            if removed.contains(track_id) {
                self.count = self.count.saturating_sub(items.len());
                removed_hashes.extend(items.iter().filter_map(|(hash, _)| hash.clone()));
                false
            } else {
                true
            }
        });
        self.order
            .retain(|((track_id, _), _)| !removed.contains(track_id));
        self.used.retain(|track_id, _| !removed.contains(track_id));
        self.inflight
            .retain(|track_id, _| !removed.contains(track_id));
        removed_hashes.extend(self.display_512.retain_not_in(&removed));
        removed_hashes.extend(self.display_1024.retain_not_in(&removed));
        removed_hashes.extend(self.full_covers.retain_not_in(&removed));
        for waiters in self.inflight_hashes.values_mut() {
            waiters.retain(|(track_id, _)| !removed.contains(track_id));
        }
        if !removed_hashes.is_empty() {
            let mut referenced: HashSet<&str> = self
                .entries
                .values()
                .flatten()
                .filter_map(|(hash, _)| hash.as_deref())
                .collect();
            self.display_512.referenced_hashes(&mut referenced);
            self.display_1024.referenced_hashes(&mut referenced);
            self.full_covers.referenced_hashes(&mut referenced);
            let orphaned = removed_hashes
                .into_iter()
                .filter(|hash| !referenced.contains(hash.as_str()))
                .collect::<HashSet<_>>();
            for hash in &orphaned {
                self.thumbs_by_hash.remove(hash);
                self.thumb_used.remove(hash);
            }
            self.thumb_order
                .retain(|(hash, _)| !orphaned.contains(hash));
            self.display_512.drop_orphaned_hashes(&orphaned);
            self.display_1024.drop_orphaned_hashes(&orphaned);
            self.full_covers.drop_orphaned_hashes(&orphaned);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.count
    }

    /// Looks up a cover and records the hit for LRU purposes.
    pub(super) fn get(&self, track_id: i64, hash: Option<&str>) -> Option<&CachedCover> {
        let hit = self
            .entries
            .get(&track_id)?
            .iter()
            .find(|(entry_hash, _)| entry_hash.as_deref() == hash)
            .map(|(_, entry)| entry)?;
        if let Some(used) = self.used.get(&track_id) {
            used.set(self.tick());
        }
        Some(hit)
    }

    pub(super) fn touch(&mut self, track_id: i64, _hash: Option<&str>) {
        let stamp = self.tick();
        if let Some(used) = self.used.get(&track_id) {
            used.set(stamp);
        }
    }

    /// Looks up a decoded thumbnail by content hash and records the hit.
    pub(super) fn get_thumb_by_hash(&self, hash: &str) -> Option<&CachedThumb> {
        let thumb = self.thumbs_by_hash.get(hash)?;
        if let Some(used) = self.thumb_used.get(hash) {
            used.set(self.tick());
        }
        Some(thumb)
    }

    pub(super) fn touch_thumb_by_hash(&mut self, hash: &str) -> Option<CachedThumb> {
        self.get_thumb_by_hash(hash).cloned()
    }

    pub(super) fn insert_thumb(&mut self, hash: String, thumb: CachedThumb) -> CachedThumb {
        if let Some(existing) = self.thumbs_by_hash.get_mut(&hash) {
            if !existing.full_res && thumb.full_res {
                *existing = thumb;
            }
            let result = existing.clone();
            let stamp = self.tick();
            if let Some(used) = self.thumb_used.get(&hash) {
                used.set(stamp);
            }
            return result;
        }
        while self.thumbs_by_hash.len() >= MAX_THUMB_HASH_ENTRIES {
            let Some((evicted, queued)) = self.thumb_order.pop_front() else {
                break;
            };
            let last = self.thumb_used.get(&evicted).map_or(0, Cell::get);
            if last > queued && self.thumbs_by_hash.contains_key(&evicted) {
                // Used since it was queued: give it another lap instead of evicting it.
                self.thumb_order.push_back((evicted, last));
                continue;
            }
            self.thumbs_by_hash.remove(&evicted);
            self.thumb_used.remove(&evicted);
        }
        let stamp = self.tick();
        self.thumb_order.push_back((hash.clone(), stamp));
        self.thumb_used.insert(hash.clone(), Cell::new(stamp));
        self.thumbs_by_hash.insert(hash, thumb.clone());
        thumb
    }

    pub(super) fn is_inflight(&self, track_id: i64, hash: Option<&str>) -> bool {
        self.inflight.get(&track_id).is_some_and(|items| {
            items
                .iter()
                .any(|(item_hash, _)| item_hash.as_deref() == hash)
        })
    }

    pub(super) fn is_inflight_rev(&self, track_id: i64, hash: Option<&str>, revision: u64) -> bool {
        self.inflight.get(&track_id).is_some_and(|items| {
            items
                .iter()
                .any(|(item_hash, rev)| item_hash.as_deref() == hash && *rev == revision)
        })
    }

    pub(super) fn is_hash_inflight(&self, hash: &str) -> bool {
        self.inflight_hashes.contains_key(hash)
    }

    pub(super) fn register_hash_leader(&mut self, hash: String) {
        self.inflight_hashes.entry(hash).or_default();
    }

    pub(super) fn register_hash_waiter(&mut self, hash: &str, track_id: i64, revision: u64) {
        if let Some(waiters) = self.inflight_hashes.get_mut(hash) {
            waiters.push((track_id, revision));
        }
    }

    pub(super) fn take_hash_waiters(&mut self, hash: &str) -> Vec<(i64, u64)> {
        self.inflight_hashes.remove(hash).unwrap_or_default()
    }

    pub(super) fn begin_inflight(&mut self, track_id: i64, hash: Option<String>, revision: u64) {
        let items = self.inflight.entry(track_id).or_default();
        if let Some((_, slot)) = items.iter_mut().find(|(item_hash, _)| *item_hash == hash) {
            *slot = revision;
        } else {
            items.push((hash, revision));
        }
    }

    pub(super) fn finish_inflight(
        &mut self,
        track_id: i64,
        hash: Option<&str>,
        revision: u64,
    ) -> bool {
        let Some(items) = self.inflight.get_mut(&track_id) else {
            return false;
        };
        let Some(pos) = items
            .iter()
            .position(|(item_hash, rev)| item_hash.as_deref() == hash && *rev == revision)
        else {
            return false;
        };
        items.swap_remove(pos);
        if items.is_empty() {
            self.inflight.remove(&track_id);
        }
        true
    }

    /// Releases a queued thumbnail request (and any hash waiters behind it) when a fast scroll
    /// evicts it before decoding begins, so scrolling back later re-requests it cleanly.
    pub(super) fn cancel_inflight_thumbnail(
        &mut self,
        track_id: i64,
        requested: Option<&str>,
        revision: u64,
    ) {
        self.finish_inflight(track_id, requested, revision);
        if let Some(hash) = requested {
            for (waiter_id, waiter_rev) in self.take_hash_waiters(hash) {
                self.finish_inflight(waiter_id, requested, waiter_rev);
            }
        }
    }

    pub(super) fn complete_thumbnail_decode(
        &mut self,
        track_id: i64,
        requested: Option<&str>,
        revision: u64,
        decoded: Option<(Arc<RenderImage>, bool)>,
    ) -> (bool, Vec<(i64, u64)>) {
        let waiters = requested
            .map(|hash| self.take_hash_waiters(hash))
            .unwrap_or_default();
        let leader_valid = self.finish_inflight(track_id, requested, revision);
        let requested_owned = requested.map(str::to_owned);
        match (leader_valid, decoded) {
            (true, Some((image, full_res))) => {
                let shared = if let Some(hash) = requested_owned.clone() {
                    self.insert_thumb(hash, CachedThumb { image, full_res })
                } else {
                    CachedThumb { image, full_res }
                };
                if self.get(track_id, requested).is_none() {
                    self.insert(
                        track_id,
                        requested_owned.clone(),
                        CachedCover {
                            image: Some(Arc::clone(&shared.image)),
                            full_res: shared.full_res,
                        },
                    );
                }
                for (waiter_id, waiter_rev) in waiters {
                    if self.finish_inflight(waiter_id, requested, waiter_rev)
                        && self.get(waiter_id, requested).is_none()
                    {
                        self.insert(
                            waiter_id,
                            requested_owned.clone(),
                            CachedCover {
                                image: Some(Arc::clone(&shared.image)),
                                full_res: shared.full_res,
                            },
                        );
                    }
                }
                (true, Vec::new())
            }
            (true, None) => {
                if self.get(track_id, requested).is_none() {
                    self.insert(
                        track_id,
                        requested_owned,
                        CachedCover {
                            image: None,
                            full_res: true,
                        },
                    );
                }
                let retries = waiters
                    .into_iter()
                    .filter(|&(waiter_id, waiter_rev)| {
                        self.is_inflight_rev(waiter_id, requested, waiter_rev)
                    })
                    .collect();
                (true, retries)
            }
            (false, _) => {
                let retries = waiters
                    .into_iter()
                    .filter(|&(waiter_id, waiter_rev)| {
                        self.is_inflight_rev(waiter_id, requested, waiter_rev)
                    })
                    .collect();
                (false, retries)
            }
        }
    }

    pub(super) fn clear_inflight(&mut self, track_id: i64, hash: Option<&str>) {
        if let Some(items) = self.inflight.get_mut(&track_id) {
            items.retain(|(item_hash, _)| item_hash.as_deref() != hash);
            if items.is_empty() {
                self.inflight.remove(&track_id);
            }
        }
        self.display_512.clear_track(track_id, hash);
        self.display_1024.clear_track(track_id, hash);
        self.full_covers.clear_track(track_id, hash);
    }

    pub(super) fn insert(&mut self, track_id: i64, hash: Option<String>, entry: CachedCover) {
        if self.get(track_id, hash.as_deref()).is_none() {
            while self.count >= MAX_COVER_CACHE_ENTRIES {
                let Some(((evicted_id, evicted_hash), queued)) = self.order.pop_front() else {
                    break;
                };
                let last = self.used.get(&evicted_id).map_or(0, Cell::get);
                if last > queued && self.contains(evicted_id, evicted_hash.as_deref()) {
                    // Used since it was queued: give it another lap instead of evicting it.
                    self.order.push_back(((evicted_id, evicted_hash), last));
                    continue;
                }
                if self.remove_entry(evicted_id, evicted_hash.as_deref()) {
                    self.count -= 1;
                }
            }
            let stamp = self.tick();
            self.order.push_back(((track_id, hash.clone()), stamp));
            match self.used.get(&track_id) {
                Some(used) => used.set(stamp),
                None => {
                    self.used.insert(track_id, Cell::new(stamp));
                }
            }
            self.count += 1;
            self.entries
                .entry(track_id)
                .or_default()
                .push((hash, entry));
            return;
        }
        if let Some(items) = self.entries.get_mut(&track_id)
            && let Some((_, slot)) = items
                .iter_mut()
                .find(|(entry_hash, _)| entry_hash.as_deref() == hash.as_deref())
        {
            *slot = entry;
            self.touch(track_id, hash.as_deref());
        }
    }

    fn remove_entry(&mut self, track_id: i64, hash: Option<&str>) -> bool {
        let Some(items) = self.entries.get_mut(&track_id) else {
            return false;
        };
        let Some(pos) = items
            .iter()
            .position(|(entry_hash, _)| entry_hash.as_deref() == hash)
        else {
            return false;
        };
        items.swap_remove(pos);
        if items.is_empty() {
            self.entries.remove(&track_id);
            self.used.remove(&track_id);
        }
        true
    }

    pub(super) fn contains(&self, track_id: i64, hash: Option<&str>) -> bool {
        self.entries.get(&track_id).is_some_and(|items| {
            items
                .iter()
                .any(|(entry_hash, _)| entry_hash.as_deref() == hash)
        })
    }

    pub(super) fn has_tier_inflight(&self, track_id: i64, hash: Option<&str>) -> bool {
        self.display_512.is_inflight(track_id, hash)
            || self.display_1024.is_inflight(track_id, hash)
            || self.full_covers.is_inflight(track_id, hash)
    }

    /// Read-only lookup of a cached (or currently loading) thumbnail without mutating state.
    pub(super) fn cached_thumbnail(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
    ) -> Option<Option<Arc<RenderImage>>> {
        if let Some(hit) = self.get(track_id, cover_hash) {
            return Some(hit.image.clone());
        }
        if let Some(hash) = cover_hash
            && let Some(thumb) = self.get_thumb_by_hash(hash)
        {
            return Some(Some(Arc::clone(&thumb.image)));
        }
        if self.is_inflight(track_id, cover_hash) || self.has_tier_inflight(track_id, cover_hash) {
            return Some(None);
        }
        None
    }

    /// Pure read-only lookup of an already-cached tier without mutating LRU order or spawning.
    fn peek_tier_hit(
        &self,
        tier: CoverTier,
        track_id: i64,
        hash: Option<&str>,
    ) -> Option<CoverLoad> {
        // Seeded or naturally small covers stored in the thumbnail table already carry full_res.
        if let Some(hit) = self.get(track_id, hash).filter(|entry| entry.full_res) {
            return Some(
                hit.image
                    .clone()
                    .map_or(CoverLoad::Missing, CoverLoad::Ready),
            );
        }
        if let Some(h) = hash
            && let Some(thumb) = self.get_thumb_by_hash(h).filter(|entry| entry.full_res)
        {
            return Some(CoverLoad::Ready(Arc::clone(&thumb.image)));
        }
        if let Some(entry) = self.tier_ref(tier).peek_by_key(track_id, hash) {
            return Some(
                entry
                    .image
                    .clone()
                    .map_or(CoverLoad::Missing, CoverLoad::Ready),
            );
        }
        if let Some(h) = hash
            && let Some((image, _)) = self.tier_ref(tier).peek_by_hash(h)
        {
            return Some(CoverLoad::Ready(Arc::clone(image)));
        }
        self.peek_cross_tier_hit(tier, track_id, hash)
    }

    fn peek_cross_tier_hit(
        &self,
        tier: CoverTier,
        track_id: i64,
        hash: Option<&str>,
    ) -> Option<CoverLoad> {
        let find_in = |other: &TierCache| -> Option<(Arc<RenderImage>, bool)> {
            if let Some(entry) = other.peek_by_key(track_id, hash)
                && let Some(image) = entry.image.as_ref()
            {
                return Some((Arc::clone(image), entry.full_res));
            }
            if let Some(h) = hash
                && let Some((image, full_res)) = other.peek_by_hash(h)
            {
                return Some((Arc::clone(image), full_res));
            }
            None
        };
        match tier {
            CoverTier::Display512 => {
                // Only reuse a larger tier if its actual pixels already fit within 512 px.
                for other in [&self.display_1024, &self.full_covers] {
                    if let Some((image, _)) = find_in(other)
                        && image_fits_max_edge(&image, COVER_DISPLAY_512_MAX_EDGE)
                    {
                        return Some(CoverLoad::Ready(image));
                    }
                }
                None
            }
            CoverTier::Display1024 => {
                if let Some((image, true)) = find_in(&self.display_512) {
                    return Some(CoverLoad::Ready(image));
                }
                if let Some((image, _)) = find_in(&self.full_covers)
                    && image_fits_max_edge(&image, COVER_DISPLAY_1024_MAX_EDGE)
                {
                    return Some(CoverLoad::Ready(image));
                }
                None
            }
            CoverTier::Full => {
                for other in [&self.display_1024, &self.display_512] {
                    if let Some((image, true)) = find_in(other) {
                        return Some(CoverLoad::Ready(image));
                    }
                }
                None
            }
        }
    }

    /// Touching hit lookup for a tier (promotes LRU order on exact hit).
    pub(super) fn touch_tier_hit(
        &mut self,
        tier: CoverTier,
        track_id: i64,
        hash: Option<&str>,
    ) -> Option<CoverLoad> {
        if let Some(hit) = self.get(track_id, hash).filter(|entry| entry.full_res) {
            return Some(
                hit.image
                    .clone()
                    .map_or(CoverLoad::Missing, CoverLoad::Ready),
            );
        }
        if let Some(h) = hash
            && let Some(thumb) = self.get_thumb_by_hash(h).filter(|entry| entry.full_res)
        {
            return Some(CoverLoad::Ready(Arc::clone(&thumb.image)));
        }
        if let Some(entry) = self.tier_mut(tier).touch_by_key(track_id, hash) {
            return Some(
                entry
                    .image
                    .clone()
                    .map_or(CoverLoad::Missing, CoverLoad::Ready),
            );
        }
        if let Some(h) = hash
            && let Some((image, full_res)) = self.tier_mut(tier).touch_by_hash(h)
        {
            self.tier_mut(tier).insert_by_key(
                (track_id, Some(h.to_owned())),
                TierEntry {
                    image: Some(Arc::clone(&image)),
                    full_res,
                },
            );
            return Some(CoverLoad::Ready(image));
        }
        self.peek_cross_tier_hit(tier, track_id, hash)
    }

    /// Non-spawning exact tier status for `HostEvent::CoversChanged` filtering.
    pub(super) fn peek_display(
        &self,
        track_id: i64,
        hash: Option<&str>,
        max_edge_px: u32,
    ) -> Option<CoverLoad> {
        let Some(tier) = CoverTier::from_max_edge(max_edge_px) else {
            return match self.cached_thumbnail(track_id, hash) {
                Some(Some(image)) => Some(CoverLoad::Ready(image)),
                Some(None) => Some(if self.is_inflight(track_id, hash) {
                    CoverLoad::Loading
                } else {
                    CoverLoad::Missing
                }),
                None => None,
            };
        };
        if let Some(hit) = self.peek_tier_hit(tier, track_id, hash) {
            return Some(hit);
        }
        self.tier_ref(tier)
            .is_inflight(track_id, hash)
            .then_some(CoverLoad::Loading)
    }

    /// Non-spawning lookup of the best already-cached image at or below `max_edge_px`.
    pub(super) fn cached_preview(
        &self,
        track_id: i64,
        hash: Option<&str>,
        max_edge_px: u32,
    ) -> Option<Arc<RenderImage>> {
        if max_edge_px > COVER_DISPLAY_512_MAX_EDGE
            && let Some(CoverLoad::Ready(img)) =
                self.peek_tier_hit(CoverTier::Display1024, track_id, hash)
        {
            return Some(img);
        }
        if max_edge_px > COVER_THUMBNAIL_MAX_EDGE
            && let Some(CoverLoad::Ready(img)) =
                self.peek_tier_hit(CoverTier::Display512, track_id, hash)
        {
            return Some(img);
        }
        self.cached_thumbnail(track_id, hash).flatten()
    }

    pub(super) fn needs_thumbnail(&self, track_id: i64, hash: Option<&str>) -> bool {
        if self.get(track_id, hash).is_some() {
            return false;
        }
        if let Some(h) = hash
            && self.thumbs_by_hash.contains_key(h)
        {
            return false;
        }
        true
    }

    pub(super) fn store_derived_thumb(
        &mut self,
        track_id: i64,
        requested: Option<&str>,
        thumb: CachedCover,
    ) {
        let requested_owned = requested.map(str::to_owned);
        if let Some(hash) = requested_owned.clone()
            && let Some(thumb_img) = thumb.image.as_ref()
        {
            let shared = self.insert_thumb(
                hash,
                CachedThumb {
                    image: Arc::clone(thumb_img),
                    full_res: thumb.full_res,
                },
            );
            if self.get(track_id, requested).is_none() {
                self.insert(
                    track_id,
                    requested_owned,
                    CachedCover {
                        image: Some(shared.image),
                        full_res: shared.full_res,
                    },
                );
            }
            return;
        }
        if self.get(track_id, requested).is_none() {
            self.insert(track_id, requested_owned, thumb);
        }
    }
}
