//! Display-sized cover resolution, local cover memoization, and snapshot diffing for `PlayerView`.

use std::sync::Arc;

use gpui_kit::{App, Pixels, RenderImage};
use rv_app::PlaybackUiSnapshot;
use rv_plugin_api::{CoverLoad, HostServices};

const COVER_TIER_THUMB_PX: u32 = 128;
const COVER_TIER_PACKED_PX: u32 = 512;
const COVER_TIER_LARGE_PX: u32 = 1024;

/// Quantizes the player cover slot's physical pixel edge into stable display tiers (`128`, `512`,
/// or `1024` px) so resizing does not re-decode per pixel and non-zooming artwork never uploads
/// multi-thousand-pixel textures to the GPU.
pub(crate) fn display_cover_max_edge_px(cover_side: Pixels, scale_factor: f32) -> u32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let physical = (cover_side.as_f32().max(0.0) * scale).ceil() as u32;
    if physical <= COVER_TIER_THUMB_PX {
        COVER_TIER_THUMB_PX
    } else if physical <= COVER_TIER_PACKED_PX {
        COVER_TIER_PACKED_PX
    } else {
        COVER_TIER_LARGE_PX
    }
}

/// Returns `true` when any field rendered directly by `PlayerView` differs between snapshots.
///
/// Pure playhead advances (`position_sec` / `player_state.current_time`) are forwarded to
/// `PlaybackProgressView` alone so steady playback does not re-render `PlayerView` 5×/sec.
pub(crate) fn player_view_snapshot_changed(
    prev: &PlaybackUiSnapshot,
    next: &PlaybackUiSnapshot,
) -> bool {
    if prev.playing_track != next.playing_track {
        return true;
    }
    let a = &prev.player_state;
    let b = &next.player_state;
    a.status != b.status
        || a.track_id != b.track_id
        || a.title != b.title
        || a.artist != b.artist
        || a.album != b.album
        || a.has_cover != b.has_cover
        || a.cover_hash != b.cover_hash
        || a.container != b.container
        || a.codec != b.codec
        || a.bit_depth != b.bit_depth
        || a.sample_rate != b.sample_rate
        || a.bitrate != b.bitrate
        || a.duration.to_bits() != b.duration.to_bits()
        || a.volume.to_bits() != b.volume.to_bits()
        || a.muted != b.muted
        || a.mode != b.mode
        || a.queue != b.queue
        || a.error_message != b.error_message
        || a.signal_path != b.signal_path
        || a.volume_locked != b.volume_locked
        || a.volume_lock_reason != b.volume_lock_reason
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlayerCoverKey {
    track_id: i64,
    cover_hash: Option<String>,
    max_edge_px: u32,
}

/// Local memoized cover slot on `PlayerView` avoiding redundant host lookups on re-render and
/// filtering unrelated `HostEvent::CoversChanged` notifications (such as library table scrolling).
#[derive(Default)]
pub(crate) struct PlayerCoverCache {
    key: Option<PlayerCoverKey>,
    image: Option<Arc<RenderImage>>,
    settled: bool,
}

impl PlayerCoverCache {
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
        self.image = None;
        self.settled = false;
    }

    pub(crate) fn resolve(
        &mut self,
        track_id: Option<i64>,
        has_cover: bool,
        cover_hash: Option<&str>,
        max_edge_px: u32,
        services: &dyn HostServices,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let Some(track_id) = track_id.filter(|_| has_cover) else {
            self.invalidate();
            return None;
        };

        if let Some(current) = self.key.as_ref()
            && current.track_id == track_id
            && current.cover_hash.as_deref() == cover_hash
            && current.max_edge_px == max_edge_px
            && self.settled
        {
            return self.image.clone();
        }

        let same_track_and_hash = self.key.as_ref().is_some_and(|current| {
            current.track_id == track_id && current.cover_hash.as_deref() == cover_hash
        });
        let next_key = PlayerCoverKey {
            track_id,
            cover_hash: cover_hash.map(str::to_owned),
            max_edge_px,
        };

        match services.cover_display(track_id, cover_hash, max_edge_px, cx) {
            CoverLoad::Ready(img) => {
                self.key = Some(next_key);
                self.image = Some(Arc::clone(&img));
                self.settled = true;
                Some(img)
            }
            CoverLoad::Missing => {
                self.key = Some(next_key);
                self.image = None;
                self.settled = true;
                None
            }
            CoverLoad::Loading => {
                // Keep a lower/previous tier image while resizing the same cover, or reuse an
                // already-decoded thumbnail/preview without spawning a second background decode.
                let preview = if same_track_and_hash && self.image.is_some() {
                    self.image.clone()
                } else {
                    services.cached_cover_preview(track_id, cover_hash, max_edge_px, cx)
                };
                self.key = Some(next_key);
                self.image = preview.clone();
                self.settled = false;
                preview
            }
        }
    }

    /// Returns `true` only if `HostEvent::CoversChanged` affected the currently playing cover.
    pub(crate) fn on_covers_changed(
        &mut self,
        track_id: Option<i64>,
        has_cover: bool,
        cover_hash: Option<&str>,
        services: &dyn HostServices,
        cx: &App,
    ) -> bool {
        let Some(track_id) = track_id.filter(|_| has_cover) else {
            return false;
        };
        let Some(current) = self.key.as_ref() else {
            return true;
        };
        if current.track_id != track_id || current.cover_hash.as_deref() != cover_hash {
            self.invalidate();
            return true;
        }
        let max_edge_px = current.max_edge_px;
        match services.peek_cover_display(track_id, cover_hash, max_edge_px, cx) {
            Some(CoverLoad::Ready(img)) => {
                let unchanged = self.settled
                    && self
                        .image
                        .as_ref()
                        .is_some_and(|existing| Arc::ptr_eq(existing, &img));
                if unchanged {
                    false
                } else {
                    self.image = Some(img);
                    self.settled = true;
                    true
                }
            }
            Some(CoverLoad::Missing) => {
                if self.settled && self.image.is_none() {
                    false
                } else {
                    self.image = None;
                    self.settled = true;
                    true
                }
            }
            Some(CoverLoad::Loading) => {
                let preview = services.cached_cover_preview(track_id, cover_hash, max_edge_px, cx);
                let changed = match (&self.image, &preview) {
                    (Some(cur), Some(next)) => !Arc::ptr_eq(cur, next),
                    (None, None) => false,
                    _ => true,
                };
                if changed {
                    self.image = preview;
                    self.settled = false;
                }
                changed
            }
            None => {
                // Evicted or not yet requested on this host (or a mock host without peek support).
                self.settled = false;
                true
            }
        }
    }
}
