//! Headless playback state and non-blocking command coordinator for [`crate::AppService`].
//!
//! Keeps [`PlaybackUiSnapshot`] synchronized with [`rv_audio::AudioPlayer`] across UI controls,
//! OS menus, global shortcuts, queue auto-advance, and library edits even when no player plugin
//! is mounted on the canvas.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use futures::future::{Either, select};
use rv_audio::{AudioPlayer, AudioTrackSource, PlayerQueueItem, PlayerStateSnapshot, PlayerStatus};
use rv_core::{
    BitPerfectLockReason, LibraryChangeReason, LibraryQuery, PlaybackClock, PlaybackMode,
    SettingsPatch, TrackDetail, TrackRow,
};
use rv_db::{LibraryRepository, SettingsService, TrackQueryOptions};
use tokio::sync::watch;

use crate::service::AppInner;

static MONOTONIC_EPOCH: OnceLock<Instant> = OnceLock::new();

pub fn monotonic_ms() -> u64 {
    let origin = MONOTONIC_EPOCH.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn clamp_unit(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn next_playback_mode(mode: PlaybackMode) -> PlaybackMode {
    match mode {
        PlaybackMode::Sequential => PlaybackMode::RepeatAll,
        PlaybackMode::RepeatAll => PlaybackMode::RepeatOne,
        PlaybackMode::RepeatOne => PlaybackMode::Shuffle,
        PlaybackMode::Shuffle => PlaybackMode::Sequential,
    }
}

/// Snapshot published to GPUI and headless subscribers on every transport, track, or seek transition.
#[derive(Debug, Clone)]
pub struct PlaybackUiSnapshot {
    pub player_state: PlayerStateSnapshot,
    pub playing_track: Option<TrackRow>,
    pub position_sec: f64,
    pub committed: bool,
}

impl PlaybackUiSnapshot {
    /// Returns `true` when hardware gain is locked to `0 dBFS` (`1.0`) for bit-perfect output.
    pub fn volume_locked(&self) -> bool {
        self.player_state.volume_locked
    }

    /// Returns the reason why hardware gain is locked to `0 dBFS`, if locked.
    pub fn volume_lock_reason(&self) -> Option<BitPerfectLockReason> {
        self.player_state.volume_lock_reason
    }
}

type SerializedReply = Box<dyn FnOnce() + Send>;
type SerializedOp = Box<dyn FnOnce(&crate::AppService) -> SerializedReply + Send>;

enum PlaybackCommand {
    PlayOrToggle {
        seq: u64,
        track_id: i64,
        queue_query: Option<Box<LibraryQuery>>,
    },
    SeekOrPlay {
        seq: u64,
        track_id: i64,
        seconds: f64,
    },
    TogglePlayPause {
        seq: u64,
    },
    Stop {
        seq: u64,
    },
    PlayNext {
        seq: u64,
    },
    PlayPrevious {
        seq: u64,
    },
    Seek {
        seq: u64,
        seconds: f64,
        expected_gen: Option<u64>,
    },
    PreviewVolume {
        seq: u64,
        gain: f64,
    },
    CommitVolume {
        seq: u64,
        gain: f64,
    },
    ToggleMute {
        seq: u64,
    },
    CycleMode {
        seq: u64,
    },
    ResolvePlayingTrack {
        track_id: i64,
        force: bool,
    },
    RunSerialized {
        seq: u64,
        task: SerializedOp,
    },
    Shutdown,
}

struct InternalState {
    snapshot: PlaybackUiSnapshot,
    clock: PlaybackClock,
    cached_track: Option<TrackRow>,
    active_queue_query: Option<LibraryQuery>,
    queue_dirty: bool,
    pending_commands: usize,
    optimistic_seek: Option<(u64, f64)>,
    previewed_volume: Option<f64>,
    next_cmd_seq: u64,
    pending_resolve_id: Option<i64>,
    disposed: bool,
}

impl InternalState {
    fn next_seq(&mut self) -> u64 {
        self.next_cmd_seq = self.next_cmd_seq.wrapping_add(1).max(1);
        self.next_cmd_seq
    }

    fn playing_row_for(&self, track_id: Option<i64>) -> Option<TrackRow> {
        track_id.and_then(|id| {
            self.cached_track
                .as_ref()
                .filter(|row| row.id == id)
                .cloned()
        })
    }

    fn sync_clock(&mut self) {
        let state = &self.snapshot.player_state;
        self.clock.sync(
            state.track_id,
            self.snapshot.position_sec,
            state.duration,
            state.status == PlayerStatus::Playing,
            monotonic_ms(),
        );
    }
}

struct ControllerShared {
    app: Weak<AppInner>,
    player: AudioPlayer,
    repo: LibraryRepository,
    settings: SettingsService,
    state: Mutex<InternalState>,
    watch_tx: watch::Sender<PlaybackUiSnapshot>,
}

impl ControllerShared {
    fn publish_locked(&self, internal: &mut InternalState) {
        internal.sync_clock();
        self.watch_tx.send_replace(internal.snapshot.clone());
    }

    fn enqueue_command(
        &self,
        cmd_tx: &Sender<PlaybackCommand>,
        build: impl FnOnce(u64, bool) -> PlaybackCommand,
        optimistic_seek: Option<f64>,
    ) {
        let command = {
            let mut internal = lock(&self.state);
            if internal.disposed {
                return;
            }
            let had_prior_pending = internal.pending_commands > 0;
            let seq = internal.next_seq();
            internal.pending_commands += 1;
            internal.snapshot.committed = false;
            if let Some(seconds) = optimistic_seek {
                internal.optimistic_seek = Some((seq, seconds));
                internal.snapshot.position_sec = seconds;
            }
            self.publish_locked(&mut internal);
            build(seq, had_prior_pending)
        };
        if cmd_tx.send(command).is_err() {
            let mut internal = lock(&self.state);
            internal.pending_commands = internal.pending_commands.saturating_sub(1);
            if internal.pending_commands == 0 {
                internal.optimistic_seek = None;
                internal.snapshot.committed = true;
                internal.snapshot.player_state = self.player.state();
                internal.snapshot.position_sec = internal.snapshot.player_state.current_time;
            }
            self.publish_locked(&mut internal);
        }
    }
}

/// Non-blocking playback coordinator owned by [`crate::AppService`].
///
/// Methods return promptly without blocking UI callers on SQLite queries or audio-thread ACKs;
/// subscribers observe transitions via [`Self::subscribe`] or read [`Self::snapshot`].
pub struct PlaybackController {
    shared: Arc<ControllerShared>,
    cmd_tx: Sender<PlaybackCommand>,
    shutdown_tx: watch::Sender<bool>,
    threads: Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
}

impl std::fmt::Debug for PlaybackController {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlaybackController")
            .field("snapshot", &self.snapshot())
            .finish_non_exhaustive()
    }
}

impl PlaybackController {
    pub(crate) fn new(
        app: Weak<AppInner>,
        player: AudioPlayer,
        repo: LibraryRepository,
        settings: SettingsService,
    ) -> Self {
        let mut player_rx = player.subscribe();
        let initial_player_state = player_rx.borrow_and_update().clone();
        let initial_snapshot = PlaybackUiSnapshot {
            position_sec: initial_player_state.current_time,
            player_state: initial_player_state,
            playing_track: None,
            committed: true,
        };
        let (watch_tx, _) = watch::channel(initial_snapshot.clone());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (cmd_tx, cmd_rx) = mpsc::channel();

        let shared = Arc::new(ControllerShared {
            app,
            player,
            repo,
            settings,
            state: Mutex::new(InternalState {
                snapshot: initial_snapshot,
                clock: PlaybackClock::new(),
                cached_track: None,
                active_queue_query: None,
                queue_dirty: false,
                pending_commands: 0,
                optimistic_seek: None,
                previewed_volume: None,
                next_cmd_seq: 0,
                pending_resolve_id: None,
                disposed: false,
            }),
            watch_tx,
        });

        let ctrl_shared = Arc::clone(&shared);
        let ctrl_handle = thread::Builder::new()
            .name("rv-playback-ctrl".into())
            .spawn(move || run_command_worker(ctrl_shared, cmd_rx))
            .ok();

        let watch_shared = Arc::clone(&shared);
        let watch_cmd_tx = cmd_tx.clone();
        let watch_handle = thread::Builder::new()
            .name("rv-playback-watch".into())
            .spawn(move || run_watch_bridge(watch_shared, watch_cmd_tx, player_rx, shutdown_rx))
            .ok();

        let threads = match (ctrl_handle, watch_handle) {
            (Some(ctrl), Some(watch)) => Some((ctrl, watch)),
            _ => None,
        };

        Self {
            shared,
            cmd_tx,
            shutdown_tx,
            threads: Mutex::new(threads),
        }
    }

    /// Returns the latest playback UI snapshot.
    pub fn snapshot(&self) -> PlaybackUiSnapshot {
        lock(&self.shared.state).snapshot.clone()
    }

    /// Replaces the cached playback snapshot and publishes it to UI subscribers for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_preview_for_test(
        &self,
        player_state: PlayerStateSnapshot,
        playing_track: Option<TrackRow>,
    ) {
        let mut state = lock(&self.shared.state);
        state.cached_track = playing_track.clone();
        state.snapshot = PlaybackUiSnapshot {
            position_sec: player_state.current_time,
            committed: player_state.status != PlayerStatus::Loading,
            player_state,
            playing_track,
        };
        self.shared.publish_locked(&mut state);
    }

    /// Subscribes to subsequent [`PlaybackUiSnapshot`] updates.
    pub fn subscribe(&self) -> watch::Receiver<PlaybackUiSnapshot> {
        self.shared.watch_tx.subscribe()
    }

    /// Interpolates the current playback position at monotonic millisecond timestamp `now_ms`.
    pub fn position_at(&self, now_ms: u64) -> (Option<i64>, f64) {
        lock(&self.shared.state).clock.position_at(now_ms)
    }

    /// Returns `(track_id, position_sec)` interpolated at the current monotonic clock time.
    pub fn current_position(&self) -> (Option<i64>, f64) {
        self.position_at(monotonic_ms())
    }

    /// Toggles pause/resume if `track_id` is already loaded, or installs `queue_query` (when
    /// supplied or when no queue is installed yet) and plays `track_id` from the start.
    pub fn play_or_toggle_track(&self, track_id: i64, queue_query: Option<LibraryQuery>) {
        let queue_query = queue_query.map(Box::new);
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, _| PlaybackCommand::PlayOrToggle {
                seq,
                track_id,
                queue_query,
            },
            None,
        );
    }

    /// Seeks cleanly on `track_id` when it is currently loaded and resumes playback, or loads and
    /// plays `track_id` starting at `seconds` (in seconds, clamped to `>= 0.0`).
    pub fn seek_or_play_track(&self, track_id: i64, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let target = seconds.max(0.0);
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, _| PlaybackCommand::SeekOrPlay {
                seq,
                track_id,
                seconds: target,
            },
            Some(target),
        );
    }

    /// Toggles play/pause on the loaded track, or starts the active queue when idle.
    pub fn toggle_play_pause(&self) {
        self.shared.enqueue_command(
            &self.cmd_tx,
            |seq, _| PlaybackCommand::TogglePlayPause { seq },
            None,
        );
    }

    /// Stops playback and resets the current track position to idle.
    pub fn stop(&self) {
        self.shared
            .enqueue_command(&self.cmd_tx, |seq, _| PlaybackCommand::Stop { seq }, None);
    }

    /// Advances to the next queued track according to the active playback mode.
    pub fn play_next(&self) {
        self.shared.enqueue_command(
            &self.cmd_tx,
            |seq, _| PlaybackCommand::PlayNext { seq },
            None,
        );
    }

    /// Returns to the previous track in history or queue order.
    pub fn play_previous(&self) {
        self.shared.enqueue_command(
            &self.cmd_tx,
            |seq, _| PlaybackCommand::PlayPrevious { seq },
            None,
        );
    }

    /// Seeks within the currently loaded track (`seconds >= 0.0`).
    pub fn seek(&self, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let target = seconds.max(0.0);
        let baseline_gen = self.shared.player.playback_generation();
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, had_prior_pending| PlaybackCommand::Seek {
                seq,
                seconds: target,
                expected_gen: (!had_prior_pending).then_some(baseline_gen),
            },
            Some(target),
        );
    }

    /// Applies an immediate volume preview (`0.0..=1.0`) to the audio output without writing settings.
    pub fn preview_volume(&self, gain: f64) {
        if !gain.is_finite() {
            return;
        }
        let gain = clamp_unit(gain);
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, _| PlaybackCommand::PreviewVolume { seq, gain },
            None,
        );
    }

    /// Applies volume (`0.0..=1.0`) and persists it to `SettingsKey::Playback`.
    pub fn commit_volume(&self, gain: f64) {
        if !gain.is_finite() {
            return;
        }
        let gain = clamp_unit(gain);
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, _| PlaybackCommand::CommitVolume { seq, gain },
            None,
        );
    }

    /// Toggles output mute on the audio engine.
    pub fn toggle_mute(&self) {
        self.shared.enqueue_command(
            &self.cmd_tx,
            |seq, _| PlaybackCommand::ToggleMute { seq },
            None,
        );
    }

    /// Cycles [`PlaybackMode`] (`Sequential -> RepeatAll -> RepeatOne -> Shuffle`) and
    /// persists the updated mode to `SettingsKey::Playback`.
    pub fn cycle_mode(&self) {
        self.shared.enqueue_command(
            &self.cmd_tx,
            |seq, _| PlaybackCommand::CycleMode { seq },
            None,
        );
    }

    /// Sets temporary playback speed (`0.25..=4.0`) for lyrics tap-sync or audition without
    /// persisting to SQLite; automatically resets to `1.0` on track transition.
    pub fn set_playback_speed(&self, speed: f64) {
        self.shared.player.set_playback_speed(speed);
    }

    /// Returns the active temporary playback speed multiplier (`1.0` for normal playback).
    pub fn playback_speed(&self) -> f64 {
        self.shared.player.playback_speed()
    }

    /// Dismisses the active player error banner, if any.
    pub fn dismiss_error(&self) {
        self.shared.player.dismiss_error();
    }

    /// Runs an operation in FIFO order on the playback command worker thread.
    ///
    /// Keeps playback-related settings writes and resets ordered with queued transport and
    /// volume/mute commands so live gain adjustments are never overwritten by concurrent writes.
    pub fn run_serialized<T: Send + 'static>(
        &self,
        op: impl FnOnce(&crate::AppService) -> T + Send + 'static,
    ) -> futures::channel::oneshot::Receiver<T> {
        let (tx, rx) = futures::channel::oneshot::channel();
        self.shared.enqueue_command(
            &self.cmd_tx,
            move |seq, _| PlaybackCommand::RunSerialized {
                seq,
                task: Box::new(move |app| {
                    let result = op(app);
                    Box::new(move || {
                        let _ = tx.send(result);
                    })
                }),
            },
            None,
        );
        rx
    }

    /// Invalidates cached queue/track metadata when library mutations occur.
    pub(crate) fn on_library_changed(&self, reason: LibraryChangeReason, track_ids: &[i64]) {
        let refresh_track_id = {
            let mut internal = lock(&self.shared.state);
            if internal.disposed {
                return;
            }
            if internal.active_queue_query.is_none()
                && internal.cached_track.is_none()
                && internal.snapshot.player_state.track_id.is_none()
            {
                return;
            }
            if internal.active_queue_query.is_some()
                && !matches!(
                    reason,
                    LibraryChangeReason::Edit | LibraryChangeReason::Undo
                )
            {
                internal.queue_dirty = true;
            }
            let affected_cached = internal
                .cached_track
                .as_ref()
                .is_some_and(|row| track_ids.is_empty() || track_ids.contains(&row.id));
            if affected_cached {
                internal.cached_track = None;
            }
            internal.snapshot.player_state.track_id.filter(|active_id| {
                affected_cached || track_ids.is_empty() || track_ids.contains(active_id)
            })
        };

        if let Some(track_id) = refresh_track_id {
            let _ = self.cmd_tx.send(PlaybackCommand::ResolvePlayingTrack {
                track_id,
                force: true,
            });
        }
    }

    pub(crate) fn dispose(&self) {
        {
            let mut internal = lock(&self.shared.state);
            internal.disposed = true;
        }
        let _ = self.shutdown_tx.send(true);
        let _ = self.cmd_tx.send(PlaybackCommand::Shutdown);
        if let Some((ctrl, watch)) = lock(&self.threads).take() {
            let current = thread::current().id();
            if ctrl.thread().id() != current {
                let _ = ctrl.join();
            }
            if watch.thread().id() != current {
                let _ = watch.join();
            }
        }
    }
}

impl Drop for PlaybackController {
    fn drop(&mut self) {
        self.dispose();
    }
}

fn run_watch_bridge(
    shared: Arc<ControllerShared>,
    cmd_tx: Sender<PlaybackCommand>,
    mut player_rx: watch::Receiver<PlayerStateSnapshot>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    futures::executor::block_on(async {
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let changed = {
                let player_changed = Box::pin(player_rx.changed());
                let shutdown_changed = Box::pin(shutdown_rx.changed());
                match select(player_changed, shutdown_changed).await {
                    Either::Left((res, _)) => Some(res),
                    Either::Right(_) => None,
                }
            };
            match changed {
                Some(Ok(())) => {
                    let latest = player_rx.borrow_and_update().clone();
                    let need_resolve = {
                        let mut internal = lock(&shared.state);
                        if internal.disposed {
                            break;
                        }
                        let track_id = latest.track_id;
                        internal.snapshot.player_state = latest;
                        if track_id.is_none() {
                            internal.cached_track = None;
                        }
                        if internal.optimistic_seek.is_none() {
                            internal.snapshot.position_sec =
                                internal.snapshot.player_state.current_time;
                        }
                        let playing_row = internal.playing_row_for(track_id);
                        internal.snapshot.playing_track = playing_row.clone();
                        let missing = track_id.filter(|id| {
                            playing_row.is_none() && internal.pending_resolve_id != Some(*id)
                        });
                        if let Some(id) = missing {
                            internal.pending_resolve_id = Some(id);
                        }
                        shared.publish_locked(&mut internal);
                        missing
                    };
                    if let Some(track_id) = need_resolve {
                        let _ = cmd_tx.send(PlaybackCommand::ResolvePlayingTrack {
                            track_id,
                            force: false,
                        });
                    }
                }
                Some(Err(_)) | None => break,
            }
        }
    });
}

fn run_command_worker(shared: Arc<ControllerShared>, cmd_rx: Receiver<PlaybackCommand>) {
    while let Ok(command) = cmd_rx.recv() {
        match command {
            PlaybackCommand::Shutdown => break,
            PlaybackCommand::ResolvePlayingTrack { track_id, force } => {
                handle_resolve_playing_track(&shared, track_id, force);
            }
            PlaybackCommand::PlayOrToggle {
                seq,
                track_id,
                queue_query,
            } => {
                handle_play_or_toggle(&shared, track_id, queue_query.as_deref());
                finish_command(&shared, seq);
            }
            PlaybackCommand::SeekOrPlay {
                seq,
                track_id,
                seconds,
            } => {
                handle_seek_or_play(&shared, track_id, seconds);
                finish_command(&shared, seq);
            }
            PlaybackCommand::TogglePlayPause { seq } => {
                handle_toggle_play_pause(&shared);
                finish_command(&shared, seq);
            }
            PlaybackCommand::Stop { seq } => {
                shared.player.stop();
                lock(&shared.state).cached_track = None;
                finish_command(&shared, seq);
            }
            PlaybackCommand::PlayNext { seq } => {
                ensure_queue(&shared, None);
                shared.player.play_next(false);
                finish_command(&shared, seq);
            }
            PlaybackCommand::PlayPrevious { seq } => {
                ensure_queue(&shared, None);
                shared.player.play_previous();
                finish_command(&shared, seq);
            }
            PlaybackCommand::Seek {
                seq,
                seconds,
                expected_gen,
            } => {
                let target_gen =
                    expected_gen.unwrap_or_else(|| shared.player.playback_generation());
                shared.player.seek_if_generation(seconds, target_gen);
                finish_command(&shared, seq);
            }
            PlaybackCommand::PreviewVolume { seq, gain } => {
                let player_locked = shared.player.state().volume_locked;
                let ui_locked = {
                    let mut internal = lock(&shared.state);
                    internal.previewed_volume = Some(gain);
                    internal.snapshot.volume_locked()
                };
                // When hardware gain is locked to 0 dBFS, AudioPlayer records `saved_pcm_volume`
                // without altering the 1.0 hardware gain; skip if only a UI preview lock is active.
                if player_locked || !ui_locked {
                    shared.player.set_volume(gain);
                }
                finish_command(&shared, seq);
            }
            PlaybackCommand::CommitVolume { seq, gain } => {
                let player_locked = shared.player.state().volume_locked;
                let ui_locked = {
                    let mut internal = lock(&shared.state);
                    internal.previewed_volume = None;
                    internal.snapshot.volume_locked()
                };
                if player_locked || !ui_locked {
                    shared.player.set_volume(gain);
                }
                persist_playback_settings(&shared, |playback| {
                    playback.volume = gain;
                });
                finish_command(&shared, seq);
            }
            PlaybackCommand::ToggleMute { seq } => {
                shared.player.toggle_mute();
                finish_command(&shared, seq);
            }
            PlaybackCommand::CycleMode { seq } => {
                let next_mode = next_playback_mode(shared.player.state().mode);
                shared.player.set_mode(next_mode);
                persist_playback_settings(&shared, |playback| {
                    playback.mode = next_mode;
                });
                let preview_gain = {
                    let internal = lock(&shared.state);
                    (!internal.snapshot.volume_locked())
                        .then_some(internal.previewed_volume)
                        .flatten()
                };
                if let Some(preview_gain) = preview_gain {
                    shared.player.set_volume_preserving_mute(preview_gain);
                }
                finish_command(&shared, seq);
            }
            PlaybackCommand::RunSerialized { seq, task } => {
                let send_reply = shared
                    .app
                    .upgrade()
                    .map(|app| task(&crate::AppService::from_inner(app)));
                finish_command(&shared, seq);
                if let Some(send_reply) = send_reply {
                    send_reply();
                }
            }
        }
    }
}

fn ensure_queue(shared: &ControllerShared, requested_query: Option<&LibraryQuery>) {
    let query_to_load = {
        let mut internal = lock(&shared.state);
        if let Some(query) = requested_query {
            let changed = internal.active_queue_query.as_ref() != Some(query);
            let needs = changed || internal.queue_dirty || shared.player.state().queue.is_empty();
            if !needs {
                return;
            }
            internal.active_queue_query = Some(query.clone());
            internal.queue_dirty = false;
            query.clone()
        } else {
            let needs = internal.queue_dirty || shared.player.state().queue.is_empty();
            if !needs {
                return;
            }
            let fallback = internal
                .active_queue_query
                .get_or_insert_with(LibraryQuery::default)
                .clone();
            internal.queue_dirty = false;
            fallback
        }
    };

    if let Ok(ids) = shared.repo.query_track_ids(&query_to_load) {
        let queue: Vec<PlayerQueueItem> =
            ids.into_iter().map(|id| PlayerQueueItem { id }).collect();
        shared.player.set_shared_queue(Arc::new(queue));
    }
}

fn load_track_detail(shared: &ControllerShared, track_id: i64) -> Option<TrackDetail> {
    let tracks = shared
        .repo
        .get_tracks_with_options(&[track_id], TrackQueryOptions::table())
        .ok()?;
    let detail = tracks.into_iter().next();
    let mut internal = lock(&shared.state);
    if let Some(ref loaded) = detail {
        internal.cached_track = Some(loaded.row.clone());
    } else if internal
        .cached_track
        .as_ref()
        .is_some_and(|r| r.id == track_id)
    {
        internal.cached_track = None;
    }
    detail
}

fn load_track_row(shared: &ControllerShared, track_id: i64) -> Option<TrackRow> {
    load_track_detail(shared, track_id).map(|detail| detail.row)
}

fn resolve_track_source(repo: &LibraryRepository, detail: &TrackDetail) -> AudioTrackSource {
    let mut source = AudioTrackSource::from_track_detail(detail);
    source.integrated_lufs = repo
        .get_track_forensics(detail.row.id)
        .ok()
        .flatten()
        .and_then(|report| report.integrated_lufs);
    source
}

fn handle_play_or_toggle(
    shared: &ControllerShared,
    track_id: i64,
    queue_query: Option<&LibraryQuery>,
) {
    ensure_queue(shared, queue_query);
    let current = shared.player.state();
    if current.track_id == Some(track_id)
        && matches!(current.status, PlayerStatus::Playing | PlayerStatus::Paused)
    {
        shared.player.toggle_play_pause();
        return;
    }

    if let Some(detail) = load_track_detail(shared, track_id) {
        let source = resolve_track_source(&shared.repo, &detail);
        shared.player.load_and_play_at(source, 0.0);
    }
}

fn handle_seek_or_play(shared: &ControllerShared, track_id: i64, seconds: f64) {
    let current = shared.player.state();
    if current.track_id == Some(track_id)
        && matches!(current.status, PlayerStatus::Playing | PlayerStatus::Paused)
    {
        let target_gen = shared.player.playback_generation();
        shared
            .player
            .seek_and_play_if_generation(seconds, target_gen);
        return;
    }

    ensure_queue(shared, None);
    if let Some(detail) = load_track_detail(shared, track_id) {
        let source = resolve_track_source(&shared.repo, &detail);
        shared.player.load_and_play_at(source, seconds);
    }
}

fn handle_toggle_play_pause(shared: &ControllerShared) {
    let current = shared.player.state();
    if current.status == PlayerStatus::Idle && current.track_id.is_none() {
        ensure_queue(shared, None);
        shared.player.play_next(false);
    } else {
        shared.player.toggle_play_pause();
    }
}

fn handle_resolve_playing_track(shared: &ControllerShared, track_id: i64, force: bool) {
    let should_load = {
        let mut internal = lock(&shared.state);
        if internal.pending_resolve_id == Some(track_id) {
            internal.pending_resolve_id = None;
        }
        let still_active = internal.snapshot.player_state.track_id == Some(track_id);
        let already_cached = internal
            .cached_track
            .as_ref()
            .is_some_and(|row| row.id == track_id);
        still_active && (force || !already_cached)
    };
    if !should_load {
        return;
    }

    let loaded = load_track_row(shared, track_id);
    let mut internal = lock(&shared.state);
    if internal.snapshot.player_state.track_id == Some(track_id) {
        internal.snapshot.playing_track = loaded;
        shared.publish_locked(&mut internal);
    }
}

fn persist_playback_settings(
    shared: &ControllerShared,
    mutate: impl FnOnce(&mut rv_core::PlaybackSettings),
) {
    let Some(app) = shared.app.upgrade() else {
        return;
    };
    let Ok(mut playback) = shared.settings.get_playback() else {
        return;
    };
    mutate(&mut playback);
    let _ = crate::AppService::from_inner(app).set_settings(SettingsPatch {
        playback: Some(Some(playback)),
        ..Default::default()
    });
}

fn finish_command(shared: &ControllerShared, cmd_seq: u64) {
    let state = shared.player.state();
    if let Some(track_id) = state.track_id {
        let cached_matches = {
            let internal = lock(&shared.state);
            internal
                .cached_track
                .as_ref()
                .is_some_and(|row| row.id == track_id)
        };
        if !cached_matches {
            let _ = load_track_row(shared, track_id);
        }
    }

    let mut internal = lock(&shared.state);
    let refreshed = shared.player.state();
    let track_id = refreshed.track_id;
    if track_id.is_none() {
        internal.cached_track = None;
    }
    internal.pending_commands = internal.pending_commands.saturating_sub(1);
    if internal
        .optimistic_seek
        .is_some_and(|(seq, _)| seq == cmd_seq)
    {
        internal.optimistic_seek = None;
    }
    internal.snapshot.player_state = refreshed;
    internal.snapshot.playing_track = internal.playing_row_for(track_id);
    if internal.optimistic_seek.is_none() {
        internal.snapshot.position_sec = internal.snapshot.player_state.current_time;
    }
    internal.snapshot.committed = internal.pending_commands == 0;
    shared.publish_locked(&mut internal);
}
