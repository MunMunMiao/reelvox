//! The playback controls a UI drives, without the rest of the audio engine.
//!
//! [`AppService::transport`](crate::AppService::transport) hands out a [`PlayerTransport`]:
//! queue, load, play/pause, skip, seek, speed, seamless transitions, Scheme A hardware policy,
//! volume, mute, DSP readouts, signal chain, and the state stream. Wiring the engine
//! (track resolver, playback cache, decoder/DSP/output settings, mode from settings, telemetry)
//! stays with `AppService`, which keeps those in step with the stored settings.

use std::sync::Arc;

use rv_audio::{
    AudioPlayer, AudioTap, AudioTrackSource, PlayerQueueItem, PlayerStateSnapshot,
    ReplayGainSettings,
};
use rv_core::{
    DsdToPcmGainDb, DsdTransportMode, DspWorkspaceSettings, ExclusiveReleasePolicy,
    HardwareBufferDuration, MaxHardwareBitDepth, MaxHardwareSampleRate, OutputAccessMode,
    PlaybackMode, SeamlessPlaybackSettings, SignalChainSnapshot, VolumeControlMode,
    WasapiExclusiveTransport,
};
use rv_dsp::DspNodeMeterReadout;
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
    pub fn load_and_play(&self, source: AudioTrackSource) -> bool {
        self.player.load_and_play(source)
    }

    /// Loads `source` and starts it at `start_seconds`; `false` when rejected.
    pub fn load_and_play_at(&self, source: AudioTrackSource, start_seconds: f64) -> bool {
        self.player.load_and_play_at(source, start_seconds)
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

    pub fn set_mode(&self, mode: PlaybackMode) {
        self.player.set_mode(mode);
    }

    /// Sets temporary playback speed (`0.25..=4.0`) for lyrics tap-sync; resets to `1.0` on next track.
    pub fn set_playback_speed(&self, speed: f64) {
        self.player.set_playback_speed(speed);
    }

    /// Active temporary playback speed multiplier (`1.0` for normal speed).
    pub fn playback_speed(&self) -> f64 {
        self.player.playback_speed()
    }

    /// Configures 4-mode seamless transitions (`Off / Gapless / Crossfade / Automix` + edge silence trim).
    pub fn set_seamless_playback(&self, settings: SeamlessPlaybackSettings) {
        self.player.set_seamless_playback(settings);
    }

    /// Current seamless transition configuration on the player.
    pub fn seamless_playback(&self) -> SeamlessPlaybackSettings {
        self.player.seamless_playback()
    }

    pub fn set_output_device(&self, device_id: Option<String>) {
        self.player.set_output_device(device_id);
    }

    pub fn set_output_access_mode(&self, mode: OutputAccessMode) {
        self.player.set_output_access_mode(mode);
    }

    pub fn set_hardware_buffer_duration(&self, duration: HardwareBufferDuration) {
        self.player.set_hardware_buffer_duration(duration);
    }

    pub fn hardware_buffer_duration(&self) -> HardwareBufferDuration {
        self.player.hardware_buffer_duration()
    }

    pub fn set_exclusive_release_policy(&self, policy: ExclusiveReleasePolicy) {
        self.player.set_exclusive_release_policy(policy);
    }

    pub fn exclusive_release_policy(&self) -> ExclusiveReleasePolicy {
        self.player.exclusive_release_policy()
    }

    pub fn set_wasapi_exclusive_transport(&self, transport: WasapiExclusiveTransport) {
        self.player.set_wasapi_exclusive_transport(transport);
    }

    pub fn wasapi_exclusive_transport(&self) -> WasapiExclusiveTransport {
        self.player.wasapi_exclusive_transport()
    }

    pub fn set_max_hardware_sample_rate(&self, max_rate: MaxHardwareSampleRate) {
        self.player.set_max_hardware_sample_rate(max_rate);
    }

    pub fn max_hardware_sample_rate(&self) -> MaxHardwareSampleRate {
        self.player.max_hardware_sample_rate()
    }

    pub fn set_max_hardware_bit_depth(&self, max_depth: MaxHardwareBitDepth) {
        self.player.set_max_hardware_bit_depth(max_depth);
    }

    pub fn max_hardware_bit_depth(&self) -> MaxHardwareBitDepth {
        self.player.max_hardware_bit_depth()
    }

    pub fn set_dsd_transport_mode(&self, mode: DsdTransportMode) {
        self.player.set_dsd_transport_mode(mode);
    }

    pub fn set_dsd_to_pcm_gain(&self, gain: DsdToPcmGainDb) {
        self.player.set_dsd_to_pcm_gain(gain);
    }

    pub fn dsd_to_pcm_gain(&self) -> DsdToPcmGainDb {
        self.player.dsd_to_pcm_gain()
    }

    pub fn set_volume_control_mode(&self, mode: VolumeControlMode) {
        self.player.set_volume_control_mode(mode);
    }

    pub fn volume_control_mode(&self) -> VolumeControlMode {
        self.player.volume_control_mode()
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

    /// Current DSP workspace loaded in the audio engine.
    pub fn dsp_workspace(&self) -> DspWorkspaceSettings {
        self.player.dsp_workspace()
    }

    /// Real-time compressor/limiter gain-reduction readouts from the active DSP chain.
    pub fn dsp_gain_reduction_readouts(&self) -> Vec<DspNodeMeterReadout> {
        self.player.dsp_gain_reduction_readouts()
    }

    /// Ordered source -> decoder -> DSP -> resampler -> dither -> output signal-chain snapshot,
    /// or `None` when no track is currently loaded.
    pub fn signal_chain(&self) -> Option<SignalChainSnapshot> {
        let dsp = self.player.dsp_workspace();
        self.player
            .state()
            .signal_path
            .map(|sp| sp.build_signal_chain(&dsp))
    }

    pub fn reset_dsp_clipping_indicator(&self) {
        self.player.reset_dsp_clipping_indicator();
    }

    pub fn dismiss_error(&self) {
        self.player.dismiss_error();
    }
}
