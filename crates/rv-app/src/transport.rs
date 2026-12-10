//! The playback controls a UI drives, without the rest of the audio engine.
//!
//! [`AppService::transport`](crate::AppService::transport) hands out a [`PlayerTransport`]:
//! queue, load, play/pause, skip, seek, volume, mute and the state stream. Wiring the engine
//! (track resolver, playback cache, transcode fallback, mode and EQ from settings, telemetry)
//! stays with `AppService`, which keeps those in step with the stored settings.

use std::sync::Arc;

use rv_audio::{
    AudioPlayer, AudioTap, AudioTrackSource, PlayerQueueItem, PlayerStateSnapshot,
    ReplayGainSettings,
};
use tokio::sync::watch;

/// Transport controls over the process's audio player. Cheap to pass by reference; every
/// method forwards to the player's command queue and never blocks on audio I/O.
#[derive(Debug)]
pub struct PlayerTransport {
    player: AudioPlayer,
}

impl PlayerTransport {
    pub(crate) fn new(player: AudioPlayer) -> Self {
        Self { player }
    }

    /// The engine behind the controls, for `AppService`'s own wiring and for tests.
    pub(crate) fn engine(&self) -> &AudioPlayer {
        &self.player
    }

    /// The latest published player state.
    pub fn state(&self) -> PlayerStateSnapshot {
        self.player.state()
    }

    /// Bumped by every load, seek and skip; a command computed against an older generation
    /// is stale.
    pub fn playback_generation(&self) -> u64 {
        self.player.playback_generation()
    }

    /// A stream of player states, newest first.
    pub fn subscribe(&self) -> watch::Receiver<PlayerStateSnapshot> {
        self.player.subscribe()
    }

    /// The real-time PCM tap analyser plugins read (Pre- or Post-fader) without an engine handle.
    pub fn audio_tap(&self) -> AudioTap {
        self.player.audio_tap()
    }

    pub fn set_queue(&self, items: Vec<PlayerQueueItem>) {
        self.player.set_queue(items);
    }

    pub fn set_shared_queue(&self, items: Arc<Vec<PlayerQueueItem>>) {
        self.player.set_shared_queue(items);
    }

    /// Loads `source` and starts it; `false` when the player rejected the command.
    pub fn load_and_play(&self, source: AudioTrackSource, allow_transcode_fallback: bool) -> bool {
        self.player.load_and_play(source, allow_transcode_fallback)
    }

    /// Loads `source` and starts it at `start_seconds`; `false` when rejected.
    pub fn load_and_play_at(
        &self,
        source: AudioTrackSource,
        allow_transcode_fallback: bool,
        start_seconds: f64,
    ) -> bool {
        self.player
            .load_and_play_at(source, allow_transcode_fallback, start_seconds)
    }

    pub fn play_next(&self, auto_advance: bool) -> bool {
        self.player.play_next(auto_advance)
    }

    pub fn play_previous(&self) -> bool {
        self.player.play_previous()
    }

    pub fn toggle_play_pause(&self) -> bool {
        self.player.toggle_play_pause()
    }

    pub fn stop(&self) {
        self.player.stop();
    }

    /// Seeks only while the player is still on `expected_generation`.
    pub fn seek_if_generation(&self, seconds: f64, expected_generation: u64) -> bool {
        self.player.seek_if_generation(seconds, expected_generation)
    }

    /// Seeks and guarantees playback afterwards, atomically and only on `expected_generation`.
    pub fn seek_and_play_if_generation(&self, seconds: f64, expected_generation: u64) -> bool {
        self.player
            .seek_and_play_if_generation(seconds, expected_generation)
    }

    pub fn set_volume(&self, volume: f64) {
        self.player.set_volume(volume);
    }

    pub fn set_muted(&self, muted: bool) {
        self.player.set_muted(muted);
    }

    pub fn set_replay_gain(&self, settings: ReplayGainSettings) {
        self.player.set_replay_gain(settings);
    }

    pub fn dismiss_error(&self) {
        self.player.dismiss_error();
    }
}
