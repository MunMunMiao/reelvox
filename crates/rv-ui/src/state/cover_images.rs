//! Async cover decode coordinator, shared cache handle, and scoped cover-ready tick entity.

use gpui_kit::{App, AppContext, Context, Entity, RenderImage, WeakEntity};
use rv_app::AppService;
use rv_plugin_api::{CoverLoad, HostEvent, HostEventBus};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use super::WorkbenchState;
use super::cover_decode::{
    decode_cover_thumbnail, decode_cover_tier_and_thumb, read_verified_cover_bytes,
};
use super::cover_store::{CachedCover, CoverCacheStore, CoverTier};

/// Maximum concurrent background thumbnail decode tasks while scrolling lists/galleries.
const MAX_CONCURRENT_THUMB_DECODES: usize = 6;
/// Maximum queued thumbnail decodes retained in LIFO order before evicting oldest off-screen rows.
const MAX_PENDING_THUMB_DECODES: usize = 128;

/// Light entity notified when background cover decoding populates the cache,
/// so cover-rendering views update without re-rendering the full workbench.
#[derive(Debug)]
pub struct CoverTick(pub u64);

struct PendingThumbDecode {
    track_id: i64,
    requested: Option<String>,
    revision: u64,
    targets: CoverDecodeTargets,
}

#[derive(Default)]
struct ThumbDecodeQueue {
    active: usize,
    pending: VecDeque<PendingThumbDecode>,
    notify_pending: bool,
}

/// Main-thread shared handle to [`CoverCacheStore`], decoupling cover cache reads and background
/// decode dispatch from `Entity<WorkbenchState>` so `gpui-fast` retained views never register a
/// dependency on `WorkbenchState` when painting artwork.
#[derive(Clone, Default)]
pub(crate) struct SharedCoverCache {
    store: Rc<RefCell<CoverCacheStore>>,
    queue: Rc<RefCell<ThumbDecodeQueue>>,
}

impl fmt::Debug for SharedCoverCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SharedCoverCache")
            .field("entries", &self.store.borrow().count)
            .field("active_thumb_decodes", &self.queue.borrow().active)
            .field("pending_thumb_decodes", &self.queue.borrow().pending.len())
            .finish()
    }
}

pub(crate) struct CoverResolveContext<'a> {
    pub(crate) app: &'a Arc<AppService>,
    pub(crate) cover_tick: &'a Entity<CoverTick>,
    pub(crate) events: &'a Entity<HostEventBus>,
}

#[derive(Clone)]
struct CoverDecodeTargets {
    app: Arc<AppService>,
    cover_tick: WeakEntity<CoverTick>,
    events: WeakEntity<HostEventBus>,
}

impl CoverDecodeTargets {
    fn from_ctx(ctx: CoverResolveContext<'_>) -> Self {
        Self {
            app: Arc::clone(ctx.app),
            cover_tick: ctx.cover_tick.downgrade(),
            events: ctx.events.downgrade(),
        }
    }
}

impl SharedCoverCache {
    pub(super) fn borrow(&self) -> std::cell::Ref<'_, CoverCacheStore> {
        self.store.borrow()
    }

    pub(super) fn borrow_mut(&self) -> std::cell::RefMut<'_, CoverCacheStore> {
        self.store.borrow_mut()
    }

    pub(super) fn clear(&self) {
        self.store.borrow_mut().clear();
        self.queue.borrow_mut().pending.clear();
    }

    pub(super) fn retain_not_in(&self, track_ids: &[i64]) {
        self.store.borrow_mut().retain_not_in(track_ids);
        let removed: HashSet<i64> = track_ids.iter().copied().collect();
        self.queue
            .borrow_mut()
            .pending
            .retain(|job| !removed.contains(&job.track_id));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn decode_spawns(&self) -> usize {
        self.store.borrow().decode_spawns
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn reset_decode_spawns(&self) {
        self.store.borrow_mut().decode_spawns = 0;
    }

    pub(crate) fn cached_thumbnail(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
    ) -> Option<Option<Arc<RenderImage>>> {
        self.store.borrow().cached_thumbnail(track_id, cover_hash)
    }

    pub(crate) fn peek_display(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        max_edge_px: u32,
    ) -> Option<CoverLoad> {
        self.store
            .borrow()
            .peek_display(track_id, cover_hash, max_edge_px)
    }

    pub(crate) fn cached_preview(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        max_edge_px: u32,
    ) -> Option<Arc<RenderImage>> {
        self.store
            .borrow()
            .cached_preview(track_id, cover_hash, max_edge_px)
    }

    pub(crate) fn resolve_thumbnail(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        ctx: CoverResolveContext<'_>,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let (revision, requested) = {
            let mut store = self.store.borrow_mut();
            if let Some(hit) = store.get(track_id, cover_hash) {
                let image = hit.image.clone();
                store.touch(track_id, cover_hash);
                return image;
            }
            if let Some(hash) = cover_hash
                && let Some(thumb) = store.touch_thumb_by_hash(hash)
            {
                store.insert(
                    track_id,
                    Some(hash.to_owned()),
                    CachedCover {
                        image: Some(Arc::clone(&thumb.image)),
                        full_res: thumb.full_res,
                    },
                );
                return Some(thumb.image);
            }
            if store.is_inflight(track_id, cover_hash)
                || store.has_tier_inflight(track_id, cover_hash)
            {
                return None;
            }
            let revision = store.revision;
            let requested = cover_hash.map(str::to_owned);
            store.begin_inflight(track_id, requested.clone(), revision);
            if let Some(hash) = requested.as_deref() {
                if store.is_hash_inflight(hash) {
                    store.register_hash_waiter(hash, track_id, revision);
                    return None;
                }
                store.register_hash_leader(hash.to_owned());
            }
            (revision, requested)
        };
        self.enqueue_thumbnail_decode(
            PendingThumbDecode {
                track_id,
                requested,
                revision,
                targets: CoverDecodeTargets::from_ctx(ctx),
            },
            cx,
        );
        None
    }

    pub(crate) fn resolve_display(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
        max_edge_px: u32,
        ctx: CoverResolveContext<'_>,
        cx: &mut App,
    ) -> CoverLoad {
        let Some(tier) = CoverTier::from_max_edge(max_edge_px) else {
            if let Some(cached) = self.cached_thumbnail(track_id, cover_hash) {
                return match cached {
                    Some(image) => CoverLoad::Ready(image),
                    None => {
                        if self.store.borrow().is_inflight(track_id, cover_hash) {
                            CoverLoad::Loading
                        } else {
                            CoverLoad::Missing
                        }
                    }
                };
            }
            return match self.resolve_thumbnail(track_id, cover_hash, ctx, cx) {
                Some(image) => CoverLoad::Ready(image),
                None => CoverLoad::Loading,
            };
        };
        self.resolve_tier(tier, track_id, cover_hash, ctx, cx)
    }

    pub(crate) fn resolve_tier(
        &self,
        tier: CoverTier,
        track_id: i64,
        cover_hash: Option<&str>,
        ctx: CoverResolveContext<'_>,
        cx: &mut App,
    ) -> CoverLoad {
        let (revision, requested, need_thumb) = {
            let mut store = self.store.borrow_mut();
            if let Some(hit) = store.touch_tier_hit(tier, track_id, cover_hash) {
                return hit;
            }
            if store.tier_ref(tier).is_inflight(track_id, cover_hash) {
                let revision = store.revision;
                let requested = cover_hash.map(str::to_owned);
                // If another track with the same hash is already decoding, register as a waiter.
                let is_leader = store
                    .tier_mut(tier)
                    .begin_inflight(track_id, requested, revision);
                debug_assert!(
                    !is_leader,
                    "is_inflight true implies hash/key already inflight"
                );
                return CoverLoad::Loading;
            }
            let revision = store.revision;
            let requested = cover_hash.map(str::to_owned);
            let need_thumb = store.needs_thumbnail(track_id, cover_hash);
            let is_leader =
                store
                    .tier_mut(tier)
                    .begin_inflight(track_id, requested.clone(), revision);
            if !is_leader {
                return CoverLoad::Loading;
            }
            (revision, requested, need_thumb)
        };
        self.spawn_tier_decode(
            tier,
            track_id,
            requested,
            revision,
            need_thumb,
            CoverDecodeTargets::from_ctx(ctx),
            cx,
        );
        CoverLoad::Loading
    }

    fn enqueue_thumbnail_decode(&self, job: PendingThumbDecode, cx: &mut App) {
        let launch_now = {
            let mut queue = self.queue.borrow_mut();
            if queue.active < MAX_CONCURRENT_THUMB_DECODES {
                queue.active += 1;
                true
            } else {
                while queue.pending.len() >= MAX_PENDING_THUMB_DECODES {
                    if let Some(dropped) = queue.pending.pop_front() {
                        self.store.borrow_mut().cancel_inflight_thumbnail(
                            dropped.track_id,
                            dropped.requested.as_deref(),
                            dropped.revision,
                        );
                    }
                }
                queue.pending.push_back(job);
                return;
            }
        };
        if launch_now {
            self.launch_thumbnail_decode(job, cx);
        }
    }

    fn drain_thumbnail_queue(&self, cx: &mut App) {
        loop {
            let next = {
                let mut queue = self.queue.borrow_mut();
                if queue.active >= MAX_CONCURRENT_THUMB_DECODES {
                    return;
                }
                let Some(job) = queue.pending.pop_back() else {
                    return;
                };
                if !self.store.borrow().is_inflight_rev(
                    job.track_id,
                    job.requested.as_deref(),
                    job.revision,
                ) {
                    continue;
                }
                queue.active += 1;
                job
            };
            self.launch_thumbnail_decode(next, cx);
        }
    }

    fn schedule_cover_notify(
        &self,
        cover_tick: &WeakEntity<CoverTick>,
        events: &WeakEntity<HostEventBus>,
        cx: &mut App,
    ) {
        {
            let mut queue = self.queue.borrow_mut();
            if queue.notify_pending {
                return;
            }
            queue.notify_pending = true;
        }
        let queue = Rc::clone(&self.queue);
        let cover_tick = cover_tick.clone();
        let events = events.clone();
        cx.defer(move |cx| {
            queue.borrow_mut().notify_pending = false;
            notify_cover_listeners(&cover_tick, &events, cx);
        });
    }

    fn launch_thumbnail_decode(&self, job: PendingThumbDecode, cx: &mut App) {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.store.borrow_mut().decode_spawns += 1;
        }
        let PendingThumbDecode {
            track_id,
            requested,
            revision,
            targets,
        } = job;
        let cache = self.clone();
        let decode_app = Arc::clone(&targets.app);
        let task = cx.background_spawn(async move {
            let decoded = read_verified_cover_bytes(&decode_app, track_id, requested.as_deref())
                .and_then(|bytes| decode_cover_thumbnail(&bytes));
            (decoded, requested)
        });
        cx.spawn(async move |cx| {
            let (decoded, requested) = task.await;
            cx.update(|cx| {
                {
                    let mut queue = cache.queue.borrow_mut();
                    queue.active = queue.active.saturating_sub(1);
                }
                if targets.cover_tick.upgrade().is_none() {
                    cache.queue.borrow_mut().pending.clear();
                    return;
                }
                let (notify, retries) = cache.store.borrow_mut().complete_thumbnail_decode(
                    track_id,
                    requested.as_deref(),
                    revision,
                    decoded,
                );
                for (waiter_id, waiter_rev) in retries {
                    cache.enqueue_thumbnail_decode(
                        PendingThumbDecode {
                            track_id: waiter_id,
                            requested: requested.clone(),
                            revision: waiter_rev,
                            targets: targets.clone(),
                        },
                        cx,
                    );
                }
                cache.drain_thumbnail_queue(cx);
                if notify {
                    cache.schedule_cover_notify(&targets.cover_tick, &targets.events, cx);
                }
            });
        })
        .detach();
    }

    fn spawn_tier_decode(
        &self,
        tier: CoverTier,
        track_id: i64,
        requested: Option<String>,
        revision: u64,
        need_thumb: bool,
        targets: CoverDecodeTargets,
        cx: &mut App,
    ) {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.store.borrow_mut().decode_spawns += 1;
        }
        let cache = self.clone();
        let decode_app = Arc::clone(&targets.app);
        let max_edge = tier.max_edge();
        let task = cx.background_spawn(async move {
            let decoded = read_verified_cover_bytes(&decode_app, track_id, requested.as_deref())
                .and_then(|bytes| decode_cover_tier_and_thumb(&bytes, max_edge, need_thumb));
            (decoded, requested)
        });
        cx.spawn(async move |cx| {
            let (decoded, requested) = task.await;
            cx.update(|cx| {
                if targets.cover_tick.upgrade().is_none() {
                    return;
                }
                let (notify, retries) = {
                    let mut store = cache.store.borrow_mut();
                    let (tier_payload, derived_thumb) = match decoded {
                        Some(item) => (Some((item.image, item.full_res)), item.thumb),
                        None => (None, None),
                    };
                    let tier_missing = tier_payload.is_none();
                    let (notify, retries) = store.tier_mut(tier).complete_decode(
                        track_id,
                        requested.as_deref(),
                        revision,
                        tier_payload,
                    );
                    if notify {
                        if let Some(thumb) = derived_thumb {
                            store.store_derived_thumb(track_id, requested.as_deref(), thumb);
                        } else if tier_missing
                            && need_thumb
                            && store.get(track_id, requested.as_deref()).is_none()
                        {
                            store.insert(
                                track_id,
                                requested.clone(),
                                CachedCover {
                                    image: None,
                                    full_res: true,
                                },
                            );
                        }
                    }
                    (notify, retries)
                };
                for (waiter_id, waiter_rev) in retries {
                    let retry_need_thumb = cache
                        .store
                        .borrow()
                        .needs_thumbnail(waiter_id, requested.as_deref());
                    cache.spawn_tier_decode(
                        tier,
                        waiter_id,
                        requested.clone(),
                        waiter_rev,
                        retry_need_thumb,
                        targets.clone(),
                        cx,
                    );
                }
                if notify {
                    cache.schedule_cover_notify(&targets.cover_tick, &targets.events, cx);
                }
            });
        })
        .detach();
    }
}

fn notify_cover_listeners(
    cover_tick: &WeakEntity<CoverTick>,
    events: &WeakEntity<HostEventBus>,
    cx: &mut App,
) {
    let _ = cover_tick.update(cx, |tick, cx| {
        tick.0 = tick.0.wrapping_add(1);
        cx.notify();
    });
    let _ = events.update(cx, |_, cx| {
        cx.emit(HostEvent::CoversChanged);
    });
}

impl WorkbenchState {
    #[cfg(test)]
    pub(crate) fn cover_cache_len_for_test(&self) -> usize {
        self.covers.borrow().len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cover_decode_spawns_for_test(&self) -> usize {
        self.covers.decode_spawns()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_cover_decode_spawns_for_test(&self) {
        self.covers.reset_decode_spawns();
    }

    /// Seed an already-decoded cover image synchronously (for playground fixtures and layout tests).
    pub fn seed_cover_image(
        &mut self,
        track_id: i64,
        cover_hash: Option<&str>,
        image: Arc<RenderImage>,
        cx: &mut Context<Self>,
    ) {
        {
            let mut store = self.covers.borrow_mut();
            store.clear_inflight(track_id, cover_hash);
            store.insert(
                track_id,
                cover_hash.map(str::to_owned),
                CachedCover {
                    image: Some(image),
                    full_res: true,
                },
            );
        }
        self.notify_covers_changed(cx);
        cx.notify();
    }

    fn notify_covers_changed(&self, cx: &mut Context<Self>) {
        self.cover_tick.update(cx, |tick, cx| {
            tick.0 = tick.0.wrapping_add(1);
            cx.notify();
        });
        self.plugin_services.emit(HostEvent::CoversChanged, cx);
    }

    /// Look up a cached (or currently loading) cover without mutating state.
    pub fn cached_cover_image(
        &self,
        track_id: i64,
        cover_hash: Option<&str>,
    ) -> Option<Option<Arc<RenderImage>>> {
        self.covers.cached_thumbnail(track_id, cover_hash)
    }

    pub fn resolve_cover_image(
        &mut self,
        track_id: i64,
        cover_hash: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        self.covers.resolve_thumbnail(
            track_id,
            cover_hash,
            CoverResolveContext {
                app: &self.app,
                cover_tick: &self.cover_tick,
                events: &self.plugin_services.events,
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::cover_decode::{
        decode_base64_in_place, decode_base64_slice, decode_cover_full_and_thumb,
        decode_inline_image, media_cover_request, percent_decode_bytes,
    };
    use crate::state::cover_store::{
        COVER_DISPLAY_512_MAX_EDGE, CachedThumb, MAX_COVER_CACHE_ENTRIES, MAX_THUMB_HASH_ENTRIES,
    };

    fn test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_pixel(
            width,
            height,
            image::Rgba(rgba),
        );
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    #[test]
    fn media_cover_request_accepts_only_current_scheme_without_panicking() {
        assert_eq!(
            media_cover_request("RV-MEDIA://cover/7?v=abc"),
            Some((7, Some("abc".to_owned())))
        );
        assert_eq!(media_cover_request(concat!("mm", "-media://cover/7")), None);
        assert_eq!(media_cover_request("rv://1"), None);
    }

    #[test]
    fn thumbnail_decode_caps_max_edge_at_128_while_keeping_full_res_viewer() {
        let big = test_png(400, 200, [10, 20, 30, 255]);
        let (thumb, full_res) = decode_cover_thumbnail(&big).expect("thumb");
        assert!(!full_res);
        assert_eq!(thumb.size(0).width.0, 128);
        assert_eq!(thumb.size(0).height.0, 64);

        let (viewer_full, cached_thumb) = decode_cover_full_and_thumb(&big).expect("full+thumb");
        assert_eq!(viewer_full.size(0).width.0, 400);
        assert_eq!(viewer_full.size(0).height.0, 200);
        assert!(!cached_thumb.full_res);
        assert_eq!(cached_thumb.image.unwrap().size(0).width.0, 128);

        let small = test_png(96, 64, [40, 50, 60, 255]);
        let (small_thumb, small_full_res) = decode_cover_thumbnail(&small).expect("small");
        assert!(small_full_res);
        assert_eq!(small_thumb.size(0).width.0, 96);
        assert_eq!(small_thumb.size(0).height.0, 64);
    }

    #[test]
    fn display_tier_decode_caps_large_art_and_marks_small_art_full_res() {
        let big = test_png(2000, 1000, [15, 25, 35, 255]);
        let decoded = decode_cover_tier_and_thumb(&big, Some(COVER_DISPLAY_512_MAX_EDGE), true)
            .expect("display 512");
        assert!(!decoded.full_res);
        assert_eq!(decoded.image.size(0).width.0, 512);
        assert_eq!(decoded.image.size(0).height.0, 256);
        let thumb = decoded.thumb.expect("derived thumb");
        assert!(!thumb.full_res);
        assert_eq!(thumb.image.unwrap().size(0).width.0, 128);

        let medium = test_png(400, 300, [50, 60, 70, 255]);
        let decoded_med =
            decode_cover_tier_and_thumb(&medium, Some(COVER_DISPLAY_512_MAX_EDGE), false)
                .expect("medium");
        assert!(decoded_med.full_res);
        assert_eq!(decoded_med.image.size(0).width.0, 400);
        assert_eq!(decoded_med.image.size(0).height.0, 300);
        assert!(decoded_med.thumb.is_none());
    }

    #[test]
    fn read_only_hits_keep_covers_recent_and_removal_uses_a_set() {
        let mut store = CoverCacheStore::default();
        let cover = || CachedCover {
            image: None,
            full_res: true,
        };
        for id in 0..MAX_COVER_CACHE_ENTRIES as i64 {
            store.insert(id, Some(format!("h{id}")), cover());
        }
        // A render-time lookup (`&self`) is a use: the oldest cover survives the next insert.
        assert!(store.get(0, Some("h0")).is_some());
        store.insert(10_000, Some("new".into()), cover());
        assert_eq!(store.len(), MAX_COVER_CACHE_ENTRIES);
        assert!(
            store.contains(0, Some("h0")),
            "hot cover must not be evicted"
        );
        assert!(
            !store.contains(1, Some("h1")),
            "the coldest cover goes instead"
        );
        store.retain_not_in(&[0, 2, 3]);
        assert_eq!(store.len(), MAX_COVER_CACHE_ENTRIES - 3);
        assert!(!store.contains(0, Some("h0")));
        assert!(store.contains(4, Some("h4")));
    }

    #[test]
    fn thumb_hash_table_deduplicates_tracks_and_evicts_lru() {
        let mut store = CoverCacheStore::default();
        let (img1, _) = decode_cover_thumbnail(&test_png(300, 300, [1, 2, 3, 255])).unwrap();
        store.begin_inflight(1, Some("h0".into()), 1);
        store.register_hash_leader("h0".into());
        store.begin_inflight(2, Some("h0".into()), 1);
        store.register_hash_waiter("h0", 2, 1);

        let (notify, retries) =
            store.complete_thumbnail_decode(1, Some("h0"), 1, Some((img1.clone(), false)));
        assert!(notify);
        assert!(retries.is_empty());

        let c1 = store.get(1, Some("h0")).unwrap().image.as_ref().unwrap();
        let c2 = store.get(2, Some("h0")).unwrap().image.as_ref().unwrap();
        assert!(Arc::ptr_eq(&img1, c1));
        assert!(Arc::ptr_eq(c1, c2));

        for idx in 1..MAX_THUMB_HASH_ENTRIES {
            let hash = format!("h{idx}");
            store.insert_thumb(
                hash,
                CachedThumb {
                    image: Arc::clone(&img1),
                    full_res: false,
                },
            );
        }
        assert!(store.touch_thumb_by_hash("h0").is_some());
        store.insert_thumb(
            "h_overflow".into(),
            CachedThumb {
                image: Arc::clone(&img1),
                full_res: false,
            },
        );
        assert!(
            store.get_thumb_by_hash("h0").is_some(),
            "LRU touch keeps h0"
        );
        assert!(
            store.get_thumb_by_hash("h1").is_none(),
            "oldest untouched hash evicted"
        );
    }

    #[test]
    fn cancel_inflight_thumbnail_releases_leader_and_waiters_for_scroll_back() {
        let mut store = CoverCacheStore::default();
        store.begin_inflight(10, Some("album-a".into()), 1);
        store.register_hash_leader("album-a".into());
        store.begin_inflight(11, Some("album-a".into()), 1);
        store.register_hash_waiter("album-a", 11, 1);
        assert!(store.is_inflight(10, Some("album-a")));
        assert!(store.is_inflight(11, Some("album-a")));
        assert!(store.is_hash_inflight("album-a"));

        store.cancel_inflight_thumbnail(10, Some("album-a"), 1);
        assert!(!store.is_inflight(10, Some("album-a")));
        assert!(!store.is_inflight(11, Some("album-a")));
        assert!(!store.is_hash_inflight("album-a"));
    }

    #[test]
    fn display_tier_deduplicates_tracks_by_hash_and_coalesces_inflight() {
        let mut store = CoverCacheStore::default();
        let img = decode_cover_tier_and_thumb(
            &test_png(800, 800, [10, 40, 80, 255]),
            Some(COVER_DISPLAY_512_MAX_EDGE),
            false,
        )
        .unwrap()
        .image;

        assert!(
            store
                .display_512
                .begin_inflight(10, Some("album_h".into()), 1)
        );
        assert!(
            !store
                .display_512
                .begin_inflight(11, Some("album_h".into()), 1)
        );

        let (notify, retries) = store.display_512.complete_decode(
            10,
            Some("album_h"),
            1,
            Some((Arc::clone(&img), false)),
        );
        assert!(notify);
        assert!(retries.is_empty());

        // Track 10, Track 11 (coalesced waiter), and Track 12 (later album track) all share Arc.
        let hit_10 = match store.touch_tier_hit(CoverTier::Display512, 10, Some("album_h")) {
            Some(CoverLoad::Ready(i)) => i,
            other => panic!("expected ready for track 10, got {other:?}"),
        };
        let hit_11 = match store.touch_tier_hit(CoverTier::Display512, 11, Some("album_h")) {
            Some(CoverLoad::Ready(i)) => i,
            other => panic!("expected ready for track 11, got {other:?}"),
        };
        let hit_12 = match store.touch_tier_hit(CoverTier::Display512, 12, Some("album_h")) {
            Some(CoverLoad::Ready(i)) => i,
            other => panic!("expected ready for track 12 by cover_hash, got {other:?}"),
        };
        assert!(Arc::ptr_eq(&img, &hit_10));
        assert!(Arc::ptr_eq(&img, &hit_11));
        assert!(Arc::ptr_eq(&img, &hit_12));
    }

    #[test]
    fn lut_base64_and_inline_image_match_rfc_edge_cases() {
        assert_eq!(decode_base64_slice(b"TWFu").unwrap(), b"Man");
        assert_eq!(decode_base64_slice(b"TWE=").unwrap(), b"Ma");
        assert_eq!(decode_base64_slice(b"TQ==").unwrap(), b"M");
        assert_eq!(decode_base64_slice(b"SGVsbG8").unwrap(), b"Hello");
        assert_eq!(decode_base64_slice(b"T W\nF\tu\r\x0c").unwrap(), b"Man");
        assert!(decode_base64_slice(b"=").is_none());
        assert!(decode_base64_slice(b"A").is_none());
        assert!(decode_base64_slice(b"A===").is_none());
        assert!(decode_base64_slice(b"AB=").is_none());
        assert!(decode_base64_slice(b"AB=C").is_none());
        assert!(decode_base64_slice(b"AB==C").is_none());
        assert!(decode_base64_slice(b"TWF!").is_none());

        let mut pct = b"TW%46u%20SGVs%0AbG8=".to_vec();
        pct = percent_decode_bytes(&pct).unwrap();
        decode_base64_in_place(&mut pct).unwrap();
        assert_eq!(pct, b"ManHello");

        let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
        let decoded = decode_inline_image(gif).expect("valid gif data uri");
        assert_eq!(decoded.size(0).width.0, 1);
        assert_eq!(decoded.size(0).height.0, 1);

        let wrapped = "data:image/gif;base64,R0lGODlhAQAB%20AIAAAAAA\nAP///ywAAAAAAQABAAACAUwAOw==";
        assert!(decode_inline_image(wrapped).is_some());
        assert!(decode_inline_image("data:image/png,%ZZ").is_none());
    }

    fn realistic_cover_image(width: u32, height: u32, seed: u32) -> image::DynamicImage {
        let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            let row = (y as usize) * (width as usize) * 4;
            for x in 0..width {
                let idx = row + (x as usize) * 4;
                let h = x
                    .wrapping_mul(374_761_393)
                    .wrapping_add(y.wrapping_mul(668_265_263))
                    .wrapping_add(seed.wrapping_mul(1_442_695_041));
                buf[idx] = ((x * 255 / width.max(1)) as u8) ^ ((h >> 24) as u8 & 0x1F);
                buf[idx + 1] = ((y * 255 / height.max(1)) as u8) ^ ((h >> 16) as u8 & 0x1F);
                buf[idx + 2] = (((x ^ y) & 0xFF) as u8).wrapping_add(seed as u8);
                buf[idx + 3] = 255;
            }
        }
        let rgba = image::RgbaImage::from_raw(width, height, buf).unwrap();
        image::DynamicImage::ImageRgba8(rgba)
    }

    #[test]
    #[ignore = "wall-clock cover decode benchmark"]
    fn bench_cover_decode_and_resize() {
        use std::time::Instant;

        for side in [1500u32, 3000u32, 4000u32] {
            let img = realistic_cover_image(side, side, side);
            let mut jpg = std::io::Cursor::new(Vec::new());
            img.to_rgb8()
                .write_to(&mut jpg, image::ImageFormat::Jpeg)
                .unwrap();
            let jpg = jpg.into_inner();

            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).unwrap();
            let png = png.into_inner();

            for (fmt, bytes) in [("JPEG", &jpg), ("PNG", &png)] {
                let t0 = Instant::now();
                let (thumb, _) = decode_cover_thumbnail(bytes).unwrap();
                let dt_thumb = t0.elapsed();

                let t_disp = Instant::now();
                let disp =
                    decode_cover_tier_and_thumb(bytes, Some(COVER_DISPLAY_512_MAX_EDGE), true)
                        .unwrap();
                let dt_disp = t_disp.elapsed();

                let t1 = Instant::now();
                let (full, cached_thumb) = decode_cover_full_and_thumb(bytes).unwrap();
                let dt_full = t1.elapsed();

                let disp_sz = disp.image.size(0);
                let disp_mb =
                    (disp_sz.width.0 as f64 * disp_sz.height.0 as f64 * 4.0) / (1024.0 * 1024.0);
                let full_sz = full.size(0);
                let full_mb =
                    (full_sz.width.0 as f64 * full_sz.height.0 as f64 * 4.0) / (1024.0 * 1024.0);
                let thumb_sz = thumb.size(0);
                let _ = cached_thumb;
                println!(
                    "[BENCH-DECODE] {side}x{side} {fmt} ({:.1} KB): thumb({}x{})={:.2}ms | display512+thumb({}x{}, {:.2} MiB)={:.2}ms | full+thumb({}x{}, {:.1} MiB)={:.2}ms",
                    bytes.len() as f64 / 1024.0,
                    thumb_sz.width.0,
                    thumb_sz.height.0,
                    dt_thumb.as_secs_f64() * 1000.0,
                    disp_sz.width.0,
                    disp_sz.height.0,
                    disp_mb,
                    dt_disp.as_secs_f64() * 1000.0,
                    full_sz.width.0,
                    full_sz.height.0,
                    full_mb,
                    dt_full.as_secs_f64() * 1000.0,
                );
            }
        }
    }
}
