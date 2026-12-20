//! The queue and transport model: what plays next, shuffle and history, and the snapshot that
//! the output thread publishes.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rv_core::PlaybackMode;

use super::{AudioTrackSource, PlayerQueueItem, PlayerStateSnapshot, PlayerStatus};

/// Looks up the playable source of a queued track. `rv-app` installs one backed by the library
/// repository ([`AudioPlayer::set_track_resolver`](super::AudioPlayer::set_track_resolver)); the
/// output thread calls it when the queue advances and when a moved file is looked up again.
pub type TrackResolver =
    Arc<dyn Fn(&PlayerQueueItem) -> Result<AudioTrackSource, TrackResolveError> + Send + Sync>;

/// Why a [`TrackResolver`] returned no source. Its text becomes the player's `error_message`.
#[derive(Debug, thiserror::Error)]
pub enum TrackResolveError {
    /// The library has no track with this id, e.g. it was removed after it was queued.
    #[error("Track {0} not found")]
    NotFound(i64),
    /// The library lookup itself failed.
    #[error(transparent)]
    Lookup(Box<dyn std::error::Error + Send + Sync>),
}
pub(super) type RandomFn = Arc<dyn Fn() -> f64 + Send + Sync>;

pub(super) struct PlayerModel {
    pub(super) snapshot: PlayerStateSnapshot,
    pub(super) saved_pcm_volume: Option<f64>,
    pub(super) saved_pcm_muted: Option<bool>,
    pub(super) loaded: bool,
    pub(super) playback_armed: bool,
    pub(super) time_hold: bool,
    pub(super) last_watch_time: f64,
    pub(super) active: Option<AudioTrackSource>,
    pub(super) shuffle_pool: Vec<i64>,
    pub(super) shuffle_history: Vec<i64>,
    pub(super) nav_token: u64,
}

impl PlayerModel {
    pub(super) fn new() -> Self {
        Self {
            snapshot: PlayerStateSnapshot::default(),
            saved_pcm_volume: None,
            saved_pcm_muted: None,
            loaded: false,
            playback_armed: false,
            time_hold: false,
            last_watch_time: 0.0,
            active: None,
            shuffle_pool: Vec::new(),
            shuffle_history: Vec::new(),
            nav_token: 0,
        }
    }

    pub(super) fn set_active(&mut self, source: &AudioTrackSource) {
        self.active = Some(source.clone());
        self.snapshot.track_id = source.track_id;
        self.snapshot.title = source.title.clone();
        self.snapshot.artist = source.artist.clone();
        self.snapshot.album = source.album.clone();
        self.snapshot.has_cover = source.has_cover;
        self.snapshot.cover_hash = source.cover_hash.clone();
        self.snapshot.container = Some(source.container.clone());
        self.snapshot.codec = Some(source.codec.clone());
        self.snapshot.bit_depth = source.bit_depth;
        self.snapshot.sample_rate = source.sample_rate;
        self.snapshot.bitrate = source.bitrate;
        self.snapshot.duration = source.duration_secs();
    }
}

pub(super) fn default_random() -> f64 {
    static STATE: AtomicU64 = AtomicU64::new(0x6a09_e667_f3bc_c909);
    let mut current = STATE.load(Ordering::Relaxed);
    loop {
        let mut next = current;
        next ^= next << 13;
        next ^= next >> 7;
        next ^= next << 17;
        if next == 0 {
            next = 0x9e37_79b9_7f4a_7c15;
        }
        match STATE.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return (next >> 11) as f64 / ((1u64 << 53) as f64),
            Err(observed) => current = observed,
        }
    }
}

fn unit_random(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(0.0, 0.999_999)
    } else {
        0.0
    }
}

fn push_history(history: &mut Vec<i64>, id: i64) {
    history.push(id);
    if history.len() > 100 {
        let overflow = history.len() - 100;
        history.drain(0..overflow);
    }
}

pub(super) enum Planned {
    None,
    RestartInPlace,
    RestartLoaded,
    Play(PlayerQueueItem),
}

pub(super) fn plan_next(model: &mut PlayerModel, auto: bool, random: &dyn Fn() -> f64) -> Planned {
    if auto && model.snapshot.mode == PlaybackMode::RepeatOne && model.loaded {
        return Planned::RestartLoaded;
    }
    let queue = &model.snapshot.queue;
    if queue.is_empty() {
        return Planned::None;
    }
    let track_id = model.snapshot.track_id;
    let current_idx = track_id
        .and_then(|id| queue.iter().position(|item| item.id == id))
        .map(|index| index as i64)
        .unwrap_or(-1);
    match model.snapshot.mode {
        PlaybackMode::Sequential => {
            let next = if current_idx >= 0 {
                queue.get((current_idx as usize) + 1).copied()
            } else {
                queue.first().copied()
            };
            next.map(Planned::Play).unwrap_or(Planned::None)
        }
        PlaybackMode::RepeatAll | PlaybackMode::RepeatOne => {
            let next_index = if current_idx >= 0 {
                ((current_idx as usize) + 1) % queue.len()
            } else {
                0
            };
            queue
                .get(next_index)
                .copied()
                .map(Planned::Play)
                .unwrap_or(Planned::None)
        }
        PlaybackMode::Shuffle => {
            let valid: std::collections::HashSet<i64> = queue.iter().map(|item| item.id).collect();
            let mut pool: Vec<i64> = model
                .shuffle_pool
                .iter()
                .copied()
                .filter(|id| valid.contains(id) && (queue.len() <= 1 || Some(*id) != track_id))
                .collect();
            if pool.is_empty() {
                pool = queue
                    .iter()
                    .map(|item| item.id)
                    .filter(|id| queue.len() <= 1 || Some(*id) != track_id)
                    .collect();
            }
            if pool.is_empty() {
                return Planned::None;
            }
            let unit = unit_random(random());
            let pick_index = (unit * pool.len() as f64).floor() as usize;
            let Some(picked) = pool.get(pick_index).copied() else {
                return Planned::None;
            };
            model.shuffle_pool = pool.into_iter().filter(|id| *id != picked).collect();
            if let Some(track_id) = track_id {
                push_history(&mut model.shuffle_history, track_id);
            }
            queue
                .iter()
                .find(|item| item.id == picked)
                .copied()
                .map(Planned::Play)
                .unwrap_or(Planned::None)
        }
    }
}

pub(super) fn plan_previous(model: &mut PlayerModel) -> Planned {
    if model.snapshot.status == PlayerStatus::Playing
        && model.snapshot.current_time > 3.0
        && model.loaded
    {
        return Planned::RestartInPlace;
    }
    let queue = &model.snapshot.queue;
    if queue.is_empty() {
        return Planned::None;
    }
    if model.snapshot.mode == PlaybackMode::Shuffle {
        while let Some(prev_id) = model.shuffle_history.pop() {
            if let Some(found) = queue.iter().find(|item| item.id == prev_id).copied() {
                return Planned::Play(found);
            }
        }
    }
    let current_idx = model
        .snapshot
        .track_id
        .and_then(|id| queue.iter().position(|item| item.id == id))
        .map(|index| index as i64)
        .unwrap_or(-1);
    let target = if current_idx > 0 {
        queue.get((current_idx as usize) - 1).copied()
    } else if model.snapshot.mode == PlaybackMode::RepeatAll {
        queue.last().copied()
    } else {
        queue.first().copied()
    };
    target.map(Planned::Play).unwrap_or(Planned::None)
}

pub(super) fn optional_text(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Resolver failures have no opened file and the queue holds only the id, so the failed
/// snapshot names the track by id and drops every field of the previous track.
pub(super) fn fallback_source(item: &PlayerQueueItem) -> AudioTrackSource {
    AudioTrackSource {
        track_id: Some(item.id),
        file_path: PathBuf::new(),
        title: String::new(),
        artist: None,
        album: None,
        has_cover: false,
        cover_hash: None,
        container: String::new(),
        codec: String::new(),
        bit_depth: None,
        sample_rate: None,
        bitrate: None,
        duration_ms: 0,
        cue_start_ms: None,
        cue_end_ms: None,
        replay_gain_db: None,
        integrated_lufs: None,
        subtrack: None,
    }
}
