//! The spectrogram tab: decode orchestration, GPU texture lifecycle, interaction state
//! machine, and autonomous `⚙` configuration.

mod interaction;
mod render_view;
mod textures;

use self::textures::TextureSignature;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, IntoElement, ParentElement, Render, RenderImage,
    SharedString, Subscription, Task, WeakEntity, Window, div, px,
};
use rv_audio::{DecodeCancelToken, PlayerStatus, SpectrogramData};
use rv_core::TrackIdsParams;
use rv_db::TrackQueryOptions;
use rv_plugin_api::realtime::{analyzer_header, schedule_realtime_frame};
use rv_plugin_api::tasks::{TrackedTaskOptions, spawn_blocking, spawn_tracked_blocking};
use rv_plugin_api::{
    DEFAULT_KEEP_ALIVE_TTL, HostEvent, KeepAliveId, KeepAliveKind, NowPlaying, PlayerSnapshot,
    PluginHost, TabVisibility,
};
use rv_ui_kit::components::{
    AlertBanner, AlertTone, EmptyState, MonoButton, MonoButtonSize, MonoButtonVariant, PlotCanvas,
    PlotPoint, PlotPointerEvent, PlotRect, PlotScrollEvent,
};
use rv_ui_kit::theme::metrics;

use crate::render::{self, TrackSlot, contains};
use crate::state::{
    CompareLayout, LiveSpectrogramState, SpectrogramConfig, TrackSpectrogramState, ViewportState,
    resolve_compare_pair,
};

const PLAYHEAD_TICK: Duration = Duration::from_millis(66);
const TRACK_TEXTURE_W: u32 = 640;
const TRACK_TEXTURE_H: u32 = 320;
const DRAG_THRESHOLD: f32 = 5.0;
const WIPE_HIT_RADIUS: f32 = 12.0;
const ZOOM_STEP: f32 = 1.18;

#[derive(Clone, Copy, Debug)]
enum DragState {
    Wipe {
        plot: PlotRect,
    },
    Pointer {
        slot_track_id: i64,
        slot_track_index: usize,
        plot: PlotRect,
        start: PlotPoint,
        moved: bool,
        start_pan: (f32, f32),
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HoverData {
    pub(crate) time_norm: f64,
    pub(crate) time_sec: f64,
    pub(crate) hz: f32,
    pub(crate) track_index: usize,
    pub(crate) lane_index: usize,
}

pub(crate) enum SpectrogramSubject {
    Live { followed_track: Option<i64> },
    Track { track_ids: Vec<i64> },
}

/// Mounted spectrogram tab for `"spectrogram.live"` or `"spectrogram.track"`.
pub struct SpectrogramView {
    pub(crate) tab_id: SharedString,
    id: SharedString,
    pub(crate) host: PluginHost,
    pub(crate) subject: SpectrogramSubject,
    pub(crate) config: SpectrogramConfig,
    pub(crate) slots: Vec<TrackSlot>,
    diff_texture: Option<Arc<RenderImage>>,
    colorbar_texture: Option<Arc<RenderImage>>,
    texture_signature: Option<TextureSignature>,
    data_revision: u64,
    texture_generation: u64,
    last_reveal_tick: Instant,
    meta_pending: bool,
    pub(crate) viewport: ViewportState,
    pub(crate) wipe_pos: f32,
    drag: Option<DragState>,
    pub(crate) hover: Option<HoverData>,
    pub(crate) config_open: bool,
    visible: bool,
    playing_time: Option<(i64, f64)>,
    playhead_task: Option<Task<()>>,
    #[cfg(any(test, feature = "test-support"))]
    decode_gate: Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>,
    snapshot_task: Option<Task<()>>,
    keep_alive: Option<KeepAliveId>,
    lease_progress_task: Option<Task<()>>,
    snapshots: Arc<Mutex<HashMap<(u64, i64), Arc<SpectrogramData>>>>,
    load_generation: u64,
    last_title: Option<String>,
    canvas_size: Rc<Cell<(f32, f32)>>,
    focus: FocusHandle,
    _events: Subscription,
    _release: Subscription,
}

impl std::fmt::Debug for SpectrogramView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SpectrogramView")
            .field("tab_id", &self.tab_id)
            .field("slots", &self.slots.len())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SpectrogramView {
    pub(crate) fn live(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: LiveSpectrogramState = host.state(cx);
        let config = state.config.sanitized();
        let player = host.services().player(cx);
        let slots = player
            .track
            .as_ref()
            .map(|track| vec![TrackSlot::new(track.track_id, track.title.clone())])
            .unwrap_or_default();
        let subject = SpectrogramSubject::Live {
            followed_track: player.track_id(),
        };
        Self::new_with_subject(tab_id, host, subject, config, slots, None, &player, cx)
    }

    pub(crate) fn track(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: TrackSpectrogramState = host.state(cx);
        let config = state.config.sanitized();
        let player = host.services().player(cx);
        let slots = state
            .track_ids
            .iter()
            .map(|id| TrackSlot::new(*id, String::new()))
            .collect();
        let last_title = host
            .services()
            .tab(&tab_id, cx)
            .and_then(|record| record.title);
        let subject = SpectrogramSubject::Track {
            track_ids: state.track_ids,
        };
        Self::new_with_subject(
            tab_id, host, subject, config, slots, last_title, &player, cx,
        )
    }

    fn new_with_subject(
        tab_id: SharedString,
        host: PluginHost,
        subject: SpectrogramSubject,
        config: SpectrogramConfig,
        slots: Vec<TrackSlot>,
        last_title: Option<String>,
        player: &PlayerSnapshot,
        cx: &mut Context<Self>,
    ) -> Self {
        let visible = host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible;
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx)
        });
        let release = cx.on_release(|view: &mut Self, cx| view.cancel_all(cx));
        let mut view = Self {
            id: format!("spectrogram-{tab_id}").into(),
            tab_id,
            host,
            subject,
            config,
            slots,
            diff_texture: None,
            colorbar_texture: None,
            texture_signature: None,
            data_revision: 0,
            texture_generation: 0,
            last_reveal_tick: Instant::now(),
            meta_pending: false,
            viewport: ViewportState::default(),
            wipe_pos: 0.5,
            drag: None,
            hover: None,
            config_open: false,
            visible,
            playing_time: None,
            playhead_task: None,
            #[cfg(any(test, feature = "test-support"))]
            decode_gate: None,
            snapshot_task: None,
            keep_alive: None,
            lease_progress_task: None,
            snapshots: Arc::new(Mutex::new(HashMap::new())),
            load_generation: 0,
            last_title,
            canvas_size: Rc::new(Cell::new((0.0, 0.0))),
            focus: cx.focus_handle(),
            _events: subscription,
            _release: release,
        };
        view.load_meta(cx);
        view.restart_analysis(cx);
        if view.visible {
            view.host.services().app(cx).prewarm_spectrogram_worker();
        }
        view.sync_title(cx);
        view.sync_playhead(player, cx);
        view
    }

    /// Test hook: the track ids this tab currently displays.
    #[cfg(any(test, feature = "test-support"))]
    pub fn displayed_track_ids(&self, _cx: &App) -> Vec<i64> {
        self.slots.iter().map(|slot| slot.track_id).collect()
    }

    /// Test hook: the spectrogram configuration this view currently holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn config_snapshot(&self, _cx: &App) -> SpectrogramConfig {
        self.config
    }

    /// Test hook: persisted live state snapshot when mounted as `"spectrogram.live"`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn live_state_snapshot(&self, _cx: &App) -> Option<LiveSpectrogramState> {
        matches!(self.subject, SpectrogramSubject::Live { .. }).then_some(LiveSpectrogramState {
            config: self.config,
        })
    }

    /// Test hook: persisted track-set state snapshot when mounted as `"spectrogram.track"`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn track_state_snapshot(&self, _cx: &App) -> Option<TrackSpectrogramState> {
        match &self.subject {
            SpectrogramSubject::Track { track_ids } => Some(TrackSpectrogramState {
                track_ids: track_ids.clone(),
                config: self.config,
            }),
            SpectrogramSubject::Live { .. } => None,
        }
    }

    fn persist_state(&self, cx: &mut App) {
        match &self.subject {
            SpectrogramSubject::Live { .. } => {
                self.host.set_state(
                    &LiveSpectrogramState {
                        config: self.config,
                    },
                    cx,
                );
            }
            SpectrogramSubject::Track { track_ids } => {
                self.host.set_state(
                    &TrackSpectrogramState {
                        track_ids: track_ids.clone(),
                        config: self.config,
                    },
                    cx,
                );
            }
        }
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(player) => {
                if matches!(self.subject, SpectrogramSubject::Live { .. }) {
                    self.follow(player.track.as_ref(), cx);
                }
                self.sync_playhead(player, cx);
                cx.notify();
            }
            HostEvent::TabVisibilityChanged { tab_id, visibility } if tab_id == &self.tab_id => {
                let became_visible = !self.visible && *visibility == TabVisibility::Visible;
                self.visible = *visibility == TabVisibility::Visible;
                if self.visible {
                    if became_visible {
                        self.host.services().app(cx).prewarm_spectrogram_worker();
                    }
                    self.ensure_playhead(cx);
                    cx.notify();
                } else {
                    self.playhead_task = None;
                }
            }
            HostEvent::TabClosed { tab_id } if tab_id == &self.tab_id => self.cancel_all(cx),
            HostEvent::LibraryChanged { .. } => {
                self.refresh_meta(true, cx);
            }
            _ => {}
        }
    }

    fn follow(&mut self, playing: Option<&NowPlaying>, cx: &mut Context<Self>) {
        let track_id = playing.map(|track| track.track_id);
        let present = self.slots.len() == usize::from(track_id.is_some());
        let SpectrogramSubject::Live { followed_track } = &mut self.subject else {
            return;
        };
        if *followed_track == track_id && present {
            return;
        }
        *followed_track = track_id;
        let slots = playing
            .map(|track| vec![TrackSlot::new(track.track_id, track.title.clone())])
            .unwrap_or_default();
        self.replace_slots(slots, cx);
    }

    fn replace_slots(&mut self, slots: Vec<TrackSlot>, cx: &mut Context<Self>) {
        self.cancel_all(cx);
        self.slots = slots;
        self.viewport.reset();
        self.hover = None;
        self.playing_time = None;
        self.load_meta(cx);
        self.restart_analysis(cx);
        self.sync_title(cx);
    }

    fn cancel_all(&mut self, cx: &mut App) {
        self.load_generation = self.load_generation.wrapping_add(1);
        for slot in &mut self.slots {
            slot.cancel.cancel();
        }
        if let Ok(mut map) = self.snapshots.lock() {
            map.clear();
        }
        self.snapshot_task = None;
        self.drop_textures(cx);
        self.playhead_task = None;
        self.release_analysis_lease(cx);
    }

    fn release_analysis_lease(&mut self, cx: &mut App) {
        self.lease_progress_task = None;
        if let Some(lease) = self.keep_alive.take() {
            self.host.services().release_keep_alive(lease, cx);
        }
    }

    fn load_meta(&mut self, cx: &mut Context<Self>) {
        self.refresh_meta(false, cx);
    }

    fn refresh_meta(&mut self, restart_if_audio_changed: bool, cx: &mut Context<Self>) {
        let ids: Vec<i64> = self.slots.iter().map(|slot| slot.track_id).collect();
        if ids.is_empty() {
            self.meta_pending = false;
            return;
        }
        self.meta_pending = true;
        let generation = self.load_generation;
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                app.get_tracks_with_options(&TrackIdsParams { ids }, TrackQueryOptions::table())
                    .inspect_err(|error| {
                        tracing::warn!(?error, "could not load spectrogram tracks")
                    })
                    .unwrap_or_default()
            },
            move |view, details, cx| {
                view.meta_pending = false;
                let mut duration_updated = false;
                let mut needs_restart = false;
                for detail in details {
                    if let Some(slot) = view
                        .slots
                        .iter_mut()
                        .find(|slot| slot.track_id == detail.row.id)
                    {
                        let changed = slot
                            .row
                            .as_ref()
                            .is_some_and(|prev| audio_identity_changed(prev, &detail.row));
                        if restart_if_audio_changed && (changed || slot.error.is_some()) {
                            needs_restart = true;
                        }
                        slot.title = detail.row.title.clone().unwrap_or_default();
                        duration_updated |= slot.is_partial && detail.row.duration_ms > 0;
                        slot.row = Some(detail.row);
                    }
                }
                if restart_if_audio_changed && view.load_generation == generation && needs_restart {
                    view.restart_analysis(cx);
                    view.sync_title(cx);
                    cx.notify();
                    return;
                }
                for slot in &mut view.slots {
                    if slot.is_partial
                        && let Some(data) = &slot.data
                    {
                        let expected = slot.expected_duration_sec();
                        let raw_cov = if expected > 0.0 {
                            (data.stats().duration_secs / expected) as f32
                        } else {
                            1.0
                        }
                        .clamp(0.0, 1.0);
                        slot.target_reveal = slot.target_reveal.max(raw_cov);
                    }
                }
                if duration_updated {
                    view.texture_signature = None;
                    view.ensure_textures(cx);
                }
                view.sync_title(cx);
                cx.notify();
            },
        );
    }

    fn sync_title(&mut self, cx: &mut Context<Self>) {
        if matches!(self.subject, SpectrogramSubject::Live { .. }) {
            return;
        }
        let title = if self.slots.len() > 1 {
            self.host.t_args(
                "spectrogram.tab.count",
                &[("count", &self.slots.len().to_string())],
                cx,
            )
        } else if let Some(slot) = self.slots.first() {
            if slot.data.is_none() && slot.row.is_none() && slot.title.is_empty() {
                return;
            }
            slot.display_title(&self.host, cx)
        } else {
            return;
        };
        if self.last_title.as_deref() != Some(title.as_str()) {
            self.last_title = Some(title.clone());
            let host = self.host.clone();
            cx.defer(move |cx| host.set_title(Some(title), cx));
        }
    }

    fn restart_analysis(&mut self, cx: &mut Context<Self>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        self.last_reveal_tick = Instant::now();
        for slot in &mut self.slots {
            slot.cancel.cancel();
            slot.cancel = DecodeCancelToken::new();
            slot.data = None;
            slot.is_partial = false;
            slot.saw_partial = false;
            slot.target_reveal = 0.0;
            slot.visual_reveal = 0.0;
            slot.error = None;
            slot.lane_buffers.clear();
        }
        if let Ok(mut map) = self.snapshots.lock() {
            map.clear();
        }
        self.snapshot_task = None;
        self.drop_textures(cx);
        self.release_analysis_lease(cx);
        if self.slots.is_empty() {
            return;
        }

        let (fft_size, window) = self.config.analysis_key();
        let services = self.host.services();
        let app = services.app(cx);
        let lease = services.acquire_keep_alive(
            &self.tab_id,
            KeepAliveKind::BackgroundWork,
            DEFAULT_KEEP_ALIVE_TTL,
            cx,
        );
        self.keep_alive = Some(lease);
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::channel(1);
        let host = self.host.clone();
        self.lease_progress_task = Some(cx.spawn(async move |_, cx| {
            while progress_rx.recv().await.is_some() {
                if !cx.update(|cx| {
                    host.services()
                        .renew_keep_alive(lease, DEFAULT_KEEP_ALIVE_TTL, cx)
                }) {
                    break;
                }
            }
        }));

        let (snap_tx, mut snap_rx) = tokio::sync::mpsc::channel::<()>(1);
        self.snapshot_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while snap_rx.recv().await.is_some() {
                let keep = this
                    .update(cx, |view, cx| {
                        view.drain_snapshots(generation, cx);
                        let keep = view.is_loading();
                        if !keep {
                            view.snapshot_task = None;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));

        for slot in &self.slots {
            let track_id = slot.track_id;
            let cancel = slot.cancel.clone();
            let cancel_for_host = cancel.clone();
            let app = app.clone();
            let progress_tx = progress_tx.clone();
            let snapshots = self.snapshots.clone();
            let snap_tx = snap_tx.clone();
            #[cfg(any(test, feature = "test-support"))]
            let slot_gate = self
                .decode_gate
                .take()
                .map(|pair| Arc::new(Mutex::new(Some(pair))));
            #[cfg(any(test, feature = "test-support"))]
            let saw_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let on_progress = {
                #[cfg(any(test, feature = "test-support"))]
                let slot_gate = slot_gate.clone();
                #[cfg(any(test, feature = "test-support"))]
                let saw_done = saw_done.clone();
                move |value: f32| {
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        if value >= 1.0 {
                            saw_done.store(true, std::sync::atomic::Ordering::Release);
                        } else if value >= 0.5
                            && let Some(gate) = slot_gate
                                .as_ref()
                                .and_then(|g| g.lock().ok().and_then(|mut opt| opt.take()))
                        {
                            let _ = gate.0.send(());
                            let _ = gate.1.recv();
                        }
                    }
                    let _ = value;
                    let _ = progress_tx.try_send(());
                }
            };
            let on_snapshot = {
                let cancel = cancel.clone();
                move |snapshot: Arc<SpectrogramData>| {
                    if cancel.is_cancelled() {
                        return;
                    }
                    if let Ok(mut map) = snapshots.lock() {
                        map.insert((generation, track_id), snapshot);
                    }
                    let _ = snap_tx.try_send(());
                    #[cfg(any(test, feature = "test-support"))]
                    if !saw_done.load(std::sync::atomic::Ordering::Acquire)
                        && let Some(gate) = slot_gate
                            .as_ref()
                            .and_then(|g| g.lock().ok().and_then(|mut opt| opt.take()))
                    {
                        let _ = gate.0.send(());
                        let _ = gate.1.recv();
                    }
                }
            };
            spawn_tracked_blocking(
                &self.host,
                cx,
                TrackedTaskOptions {
                    cancel: Some(Box::new(move || cancel_for_host.cancel())),
                    keep_alive: Some(lease),
                },
                move || {
                    app.analyze_spectrogram_streaming_blocking(
                        track_id,
                        fft_size,
                        window,
                        &cancel,
                        on_progress,
                        on_snapshot,
                    )
                },
                move |view, result, cx| {
                    let result = result
                        .map_err(|error| error.to_string())
                        .and_then(|result| result.map_err(|error| error.message().to_owned()));
                    let _ = view.update(cx, |view, cx| {
                        view.analysis_finished(generation, track_id, result, cx);
                    });
                },
            );
        }
    }

    fn drain_snapshots(&mut self, generation: u64, cx: &mut Context<Self>) {
        if self.load_generation != generation {
            if let Ok(mut map) = self.snapshots.lock() {
                map.retain(|(gen_id, _), _| *gen_id == self.load_generation);
            }
            return;
        }
        let pending: Vec<(i64, Arc<SpectrogramData>)> = {
            let Ok(mut map) = self.snapshots.lock() else {
                return;
            };
            let keys: Vec<(u64, i64)> = map
                .keys()
                .copied()
                .filter(|(gen_id, _)| *gen_id == generation)
                .collect();
            let mut batch = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(snapshot) = map.remove(&key) {
                    batch.push((key.1, snapshot));
                }
            }
            map.retain(|(gen_id, _), _| *gen_id == generation);
            batch
        };
        if pending.is_empty() {
            return;
        }
        let mut changed = false;
        for (track_id, partial) in pending {
            if let Some(slot) = self
                .slots
                .iter_mut()
                .find(|slot| slot.track_id == track_id && (slot.data.is_none() || slot.is_partial))
            {
                slot.saw_partial = true;
                slot.is_partial = true;
                slot.data = Some(partial);
                if slot.row.is_some() || !self.meta_pending {
                    let expected = slot.expected_duration_sec();
                    let decoded = slot
                        .data
                        .as_ref()
                        .map_or(0.0, |data| data.stats().duration_secs);
                    let raw_cov = if expected > 0.0 {
                        (decoded / expected) as f32
                    } else {
                        1.0
                    }
                    .clamp(0.0, 1.0);
                    slot.target_reveal = slot.target_reveal.max(raw_cov);
                }
                changed = true;
            }
        }
        if changed {
            self.data_revision = self.data_revision.wrapping_add(1);
            self.texture_signature = None;
            self.ensure_textures(cx);
            cx.notify();
        }
    }

    fn analysis_finished(
        &mut self,
        generation: u64,
        track_id: i64,
        result: Result<Arc<SpectrogramData>, String>,
        cx: &mut Context<Self>,
    ) {
        if self.load_generation != generation {
            return;
        }
        if let Ok(mut map) = self.snapshots.lock() {
            map.remove(&(generation, track_id));
        }
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.track_id == track_id) {
            match result {
                Ok(data) => {
                    slot.data = Some(data);
                    slot.is_partial = false;
                    slot.error = None;
                    slot.target_reveal = 1.0;
                    if !slot.saw_partial {
                        slot.visual_reveal = 1.0;
                    }
                }
                Err(error) => {
                    slot.is_partial = false;
                    slot.error = Some(error);
                    slot.target_reveal = slot.visual_reveal;
                }
            }
        }
        if !self.is_loading() {
            self.snapshot_task = None;
            self.release_analysis_lease(cx);
            if self.visible {
                self.host.services().app(cx).prewarm_spectrogram_worker();
            }
        }
        self.data_revision = self.data_revision.wrapping_add(1);
        self.texture_signature = None;
        self.ensure_textures(cx);
        self.sync_title(cx);
        cx.notify();
    }

    pub(crate) fn edit(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut SpectrogramConfig),
    ) {
        let before = self.config.analysis_key();
        let mut config = self.config;
        mutate(&mut config);
        self.config = config.sanitized();
        let after = self.config.analysis_key();
        self.persist_state(cx);
        if before != after {
            self.restart_analysis(cx);
        }
        cx.notify();
    }

    pub(crate) fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        let before = self.config.analysis_key();
        self.config = SpectrogramConfig::default();
        let after = self.config.analysis_key();
        self.persist_state(cx);
        if before != after {
            self.restart_analysis(cx);
        }
        cx.notify();
    }

    fn swap_ab(&mut self, cx: &mut Context<Self>) {
        let (a, b) = (self.config.compare_a, self.config.compare_b);
        self.config.compare_a = b;
        self.config.compare_b = a;
        self.persist_state(cx);
        cx.notify();
    }

    fn is_loading(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| (slot.data.is_none() || slot.is_partial) && slot.error.is_none())
    }

    fn step_reveal(&mut self) -> bool {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_reveal_tick)
            .as_secs_f32()
            .clamp(1.0 / 120.0, 0.05);
        self.last_reveal_tick = now;

        for slot in &mut self.slots {
            if slot.visual_reveal < slot.target_reveal {
                if slot.is_partial {
                    let delta = ((slot.target_reveal - slot.visual_reveal)
                        * (1.0 - (-dt * 20.0).exp()))
                    .max(dt * 0.45);
                    slot.visual_reveal = (slot.visual_reveal + delta).min(slot.target_reveal);
                } else if slot.target_reveal >= 1.0 {
                    let delta =
                        ((1.0 - slot.visual_reveal) * (1.0 - (-dt * 28.0).exp())).max(dt * 4.5);
                    slot.visual_reveal = (slot.visual_reveal + delta).min(1.0);
                    if 1.0 - slot.visual_reveal < 0.002 {
                        slot.visual_reveal = 1.0;
                    }
                }
            }
        }

        self.is_loading()
            || self
                .slots
                .iter()
                .any(|slot| slot.visual_reveal < slot.target_reveal)
    }

    fn ensure_playhead(&mut self, cx: &mut Context<Self>) {
        let player = self.host.services().player(cx);
        self.sync_playhead(&player, cx);
    }

    fn update_playing_time(&mut self, player: &PlayerSnapshot) -> bool {
        self.playing_time = player
            .track_id()
            .filter(|id| {
                matches!(player.status, PlayerStatus::Playing | PlayerStatus::Paused)
                    && self.slots.iter().any(|slot| slot.track_id == *id)
            })
            .map(|id| (id, player.current_time));
        self.visible && self.playing_time.is_some() && player.status == PlayerStatus::Playing
    }

    fn sync_playhead(&mut self, player: &PlayerSnapshot, cx: &mut Context<Self>) {
        if !self.update_playing_time(player) {
            self.playhead_task = None;
            return;
        }
        if self.playhead_task.is_some() {
            return;
        }
        self.playhead_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(PLAYHEAD_TICK).await;
                let keep = this
                    .update(cx, |view, cx| {
                        let player = view.host.services().player(cx);
                        let keep = view.update_playing_time(&player);
                        if !keep {
                            view.playhead_task = None;
                        }
                        cx.notify();
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// Test hook: evaluate hover readout at a canvas-local pixel coordinate.
    #[cfg(any(test, feature = "test-support"))]
    pub fn playhead_for_test(&self) -> (Option<(i64, f64)>, bool) {
        (self.playing_time, self.playhead_task.is_some())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn time_viewport_for_test(&self) -> (f32, f32) {
        (self.viewport.time_zoom, self.viewport.time_pan)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn gate_decode_for_test(
        &mut self,
        ready: std::sync::mpsc::Sender<()>,
        resume: std::sync::mpsc::Receiver<()>,
    ) {
        self.decode_gate = Some((ready, resume));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn decode_token_for_test(&self) -> Option<DecodeCancelToken> {
        self.keep_alive?;
        self.slots.first().map(|slot| slot.cancel.clone())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_hover_for_test(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) {
        self.set_hover(Some((PlotPoint { x, y }, (width, height))), cx);
    }

    /// Test hook: current hover readout text (empty when not hovered).
    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_text_for_test(&self, cx: &App) -> String {
        self.probe_text(cx)
    }

    /// Test hook: number of texture rebuilds triggered so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn texture_generation_for_test(&self) -> u64 {
        self.texture_generation
    }

    /// Test hook: whether at least one slot (or diff overlay) currently has a texture ready.
    #[cfg(any(test, feature = "test-support"))]
    pub fn has_any_texture_for_test(&self) -> bool {
        self.slots.iter().any(|slot| !slot.textures.is_empty()) || self.diff_texture.is_some()
    }

    /// Test hook: whether any slot is still waiting on initial or progressive spectrogram data.
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_loading_for_test(&self) -> bool {
        self.is_loading()
    }

    /// Test hook: whether every slot has finished loading its spectrogram data, textures, and reveal.
    #[cfg(any(test, feature = "test-support"))]
    pub fn all_slots_ready_for_test(&self) -> bool {
        !self.slots.is_empty()
            && self.slots.iter().all(|slot| {
                slot.data.is_some()
                    && !slot.is_partial
                    && !slot.textures.is_empty()
                    && slot.visual_reveal >= 1.0
            })
    }

    /// Test hook: current smooth reveal fraction (`0.0..=1.0`) of the first track slot.
    #[cfg(any(test, feature = "test-support"))]
    pub fn visual_reveal_for_test(&self) -> f32 {
        self.slots.first().map_or(0.0, |slot| slot.visual_reveal)
    }
}

fn audio_identity_changed(prev: &rv_core::TrackRow, next: &rv_core::TrackRow) -> bool {
    prev.path != next.path
        || prev.size_bytes != next.size_bytes
        || prev.mtime != next.mtime
        || prev.cue_start_ms != next.cue_start_ms
        || prev.cue_end_ms != next.cue_end_ms
        || prev.missing != next.missing
}

#[cfg(test)]
mod tests {
    use super::audio_identity_changed;
    use rv_core::TrackRow;

    fn sample_row() -> TrackRow {
        TrackRow {
            id: 1,
            title: Some("Title".into()),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            album_artist: None,
            codec: "flac".into(),
            container: "flac".into(),
            duration_ms: 180_000,
            bitrate: Some(900_000),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: Some(2024),
            track_no: Some(1),
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: None,
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 1024,
            mtime: 100,
            added_at: String::new(),
            writable: true,
            path: "/music/a.flac".into(),
        }
    }

    #[test]
    fn audio_identity_ignores_tag_edits_and_detects_file_or_cue_changes() {
        let base = sample_row();
        let mut tag_edited = base.clone();
        tag_edited.title = Some("Edited Title".into());
        tag_edited.artist = Some("Edited Artist".into());
        tag_edited.has_cover = true;
        tag_edited.cover_hash = Some("abc".into());
        assert!(!audio_identity_changed(&base, &tag_edited));

        for mutate in [
            |r: &mut TrackRow| r.path = "/music/b.flac".into(),
            |r: &mut TrackRow| r.size_bytes = 2048,
            |r: &mut TrackRow| r.mtime = 200,
            |r: &mut TrackRow| r.cue_start_ms = Some(1_000),
            |r: &mut TrackRow| r.cue_end_ms = Some(2_000),
            |r: &mut TrackRow| r.missing = true,
        ] {
            let mut changed = base.clone();
            mutate(&mut changed);
            assert!(audio_identity_changed(&base, &changed));
        }
    }
}
