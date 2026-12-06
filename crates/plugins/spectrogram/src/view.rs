//! The spectrogram tab: decode orchestration, GPU texture lifecycle, interaction state
//! machine, autonomous `⚙` configuration and the probe footer.

mod render_view;

use rv_ui_kit::components::{MonoProgress, MonoProgressSize};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, IntoElement, ParentElement, Render, RenderImage,
    SharedString, Subscription, Task, WeakEntity, Window, div, px,
};
use rv_audio::{
    DecodeCancelToken, PlayerStatus, SpectrogramChannelMode, SpectrogramData, SpectrogramFreqScale,
    SpectrogramTimeAlign,
};
use rv_core::{SpectrogramPaletteChoice, TrackIdsParams};
use rv_db::TrackQueryOptions;
use rv_plugin_api::realtime::analyzer_header;
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_plugin_api::{HostEvent, NowPlaying, PluginHost};
use rv_ui_kit::components::{
    AlertBanner, AlertTone, EmptyState, MonoButton, MonoButtonSize, MonoButtonVariant, PlotCanvas,
    PlotPoint, PlotPointerEvent, PlotRect, PlotScrollEvent,
};
use rv_ui_kit::theme::metrics;

use crate::colormap::{self, TextureParams};
use crate::render::{self, FrameData, RenderTrackInfo, TrackSlot, contains};
use crate::state::{
    CompareLayout, SpectrogramConfig, SpectrogramTabState, ViewportState, common_duration_sec,
    common_max_hz, effective_channel_mode, resolve_compare_pair,
};

const PLAYHEAD_TICK: Duration = Duration::from_millis(66);
const PROGRESS_TICK: Duration = Duration::from_millis(100);
const TRACK_TEXTURE_W: u32 = 640;
const TRACK_TEXTURE_H: u32 = 320;
const DRAG_THRESHOLD: f32 = 5.0;
const WIPE_HIT_RADIUS: f32 = 12.0;
const ZOOM_STEP: f32 = 1.18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextureSignature {
    data_revision: u64,
    track_count: usize,
    palette: SpectrogramPaletteChoice,
    floor_db: i32,
    ceiling_db: i32,
    freq_scale: SpectrogramFreqScale,
    channel_mode: SpectrogramChannelMode,
    cap_24khz: bool,
    light_plot: bool,
    max_hz_bits: u32,
    aligned_bits: u64,
    compare_layout: CompareLayout,
    time_align: SpectrogramTimeAlign,
    compare_pair: (usize, usize),
}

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

/// Mounted spectrogram tab.
pub struct SpectrogramView {
    pub(crate) tab_id: SharedString,
    id: SharedString,
    pub(crate) host: PluginHost,
    pub(crate) state: SpectrogramTabState,
    followed_track: Option<i64>,
    pub(crate) slots: Vec<TrackSlot>,
    diff_texture: Option<Arc<RenderImage>>,
    colorbar_texture: Option<Arc<RenderImage>>,
    texture_signature: Option<TextureSignature>,
    data_revision: u64,
    texture_generation: u64,
    pub(crate) viewport: ViewportState,
    pub(crate) wipe_pos: f32,
    drag: Option<DragState>,
    pub(crate) hover: Option<HoverData>,
    pub(crate) config_open: bool,
    playing_time: Option<(i64, f64)>,
    playhead_task: Option<Task<()>>,
    progress_task: Option<Task<()>>,
    progress: Arc<Mutex<HashMap<(u64, i64), f32>>>,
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
            .field("config", &self.state.config)
            .finish_non_exhaustive()
    }
}

impl SpectrogramView {
    pub(crate) fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let mut state: SpectrogramTabState = host.state(cx);
        state.config = state.config.sanitized();
        let playing = state
            .follow
            .then(|| host.services().now_playing(cx))
            .flatten();
        let slots = if state.follow {
            playing
                .as_ref()
                .map(|track| vec![TrackSlot::new(track.track_id, track.title.clone())])
                .unwrap_or_default()
        } else {
            state
                .track_ids
                .iter()
                .map(|id| TrackSlot::new(*id, String::new()))
                .collect()
        };
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx)
        });
        let release = cx.on_release(|view: &mut Self, cx| view.cancel_all(cx));
        let mut view = Self {
            id: format!("spectrogram-{tab_id}").into(),
            followed_track: state
                .follow
                .then(|| playing.as_ref().map(|track| track.track_id))
                .flatten(),
            tab_id,
            host,
            state,
            slots,
            diff_texture: None,
            colorbar_texture: None,
            texture_signature: None,
            data_revision: 0,
            texture_generation: 0,
            viewport: ViewportState::default(),
            wipe_pos: 0.5,
            drag: None,
            hover: None,
            config_open: false,
            playing_time: None,
            playhead_task: None,
            progress_task: None,
            progress: Arc::new(Mutex::new(HashMap::new())),
            load_generation: 0,
            last_title: None,
            canvas_size: Rc::new(Cell::new((0.0, 0.0))),
            focus: cx.focus_handle(),
            _events: subscription,
            _release: release,
        };
        view.load_meta(cx);
        view.restart_analysis(cx);
        view.sync_title(cx);
        view
    }

    /// Test hook: the track ids this tab currently displays.
    #[cfg(any(test, feature = "test-support"))]
    pub fn displayed_track_ids(&self, _cx: &App) -> Vec<i64> {
        self.slots.iter().map(|slot| slot.track_id).collect()
    }

    /// Test hook: the persisted tab state this view currently holds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn state_snapshot(&self, _cx: &App) -> SpectrogramTabState {
        self.state.clone()
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged { now_playing } => {
                if self.state.follow {
                    self.follow(now_playing.as_ref(), cx);
                }
                self.ensure_playhead(cx);
                cx.notify();
            }
            HostEvent::LibraryChanged { .. } => {
                self.load_meta(cx);
                self.restart_analysis(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    fn follow(&mut self, playing: Option<&NowPlaying>, cx: &mut Context<Self>) {
        let track_id = playing.map(|track| track.track_id);
        let present = self.slots.len() == usize::from(track_id.is_some());
        if self.followed_track == track_id && present {
            return;
        }
        self.followed_track = track_id;
        let slots = playing
            .map(|track| vec![TrackSlot::new(track.track_id, track.title.clone())])
            .unwrap_or_default();
        self.replace_slots(slots, cx);
    }

    fn replace_slots(&mut self, slots: Vec<TrackSlot>, cx: &mut Context<Self>) {
        self.cancel_all(cx);
        self.slots = slots;
        self.load_meta(cx);
        self.restart_analysis(cx);
        self.sync_title(cx);
    }

    fn cancel_all(&mut self, cx: &mut App) {
        for slot in &mut self.slots {
            slot.cancel.cancel();
        }
        self.drop_textures(cx);
        self.playhead_task = None;
        self.progress_task = None;
    }

    fn load_meta(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<i64> = self.slots.iter().map(|slot| slot.track_id).collect();
        if ids.is_empty() {
            return;
        }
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
                for detail in details {
                    if let Some(slot) = view
                        .slots
                        .iter_mut()
                        .find(|slot| slot.track_id == detail.row.id)
                    {
                        slot.title = detail.row.title.clone().unwrap_or_default();
                        slot.row = Some(detail.row);
                    }
                }
                view.sync_title(cx);
                cx.notify();
            },
        );
    }

    fn sync_title(&mut self, cx: &mut Context<Self>) {
        let title = if self.state.follow {
            self.host.t("spectrogram.tab.following", cx)
        } else if self.slots.len() > 1 {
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
            let (host, tab) = (self.host.clone(), self.tab_id.clone());
            cx.defer(move |cx| host.services().set_tab_title(&tab, Some(title), cx));
        }
    }

    fn restart_analysis(&mut self, cx: &mut Context<Self>) {
        self.load_generation = self.load_generation.wrapping_add(1);
        let generation = self.load_generation;
        for slot in &mut self.slots {
            slot.cancel.cancel();
            slot.cancel = DecodeCancelToken::new();
            slot.progress = 0.0;
            slot.data = None;
            slot.error = None;
        }
        if let Ok(mut map) = self.progress.lock() {
            map.clear();
        }
        self.drop_textures(cx);
        self.texture_signature = None;
        let (fft_size, window) = self.state.config.analysis_key();
        let app = self.host.services().app(cx);
        let progress = Arc::clone(&self.progress);
        for slot in &self.slots {
            let track_id = slot.track_id;
            let cancel = slot.cancel.clone();
            let app = Arc::clone(&app);
            let progress = Arc::clone(&progress);
            let on_progress = move |value: f32| {
                if let Ok(mut map) = progress.lock() {
                    map.insert((generation, track_id), value);
                }
            };
            let future = async move {
                app.analyze_spectrogram(track_id, fft_size, window, cancel, on_progress)
                    .await
            };
            spawn_task(&self.host, cx, future, move |view, result, cx| {
                if view.load_generation != generation {
                    return;
                }
                if let Some(slot) = view.slots.iter_mut().find(|slot| slot.track_id == track_id) {
                    match result {
                        Ok(data) => {
                            slot.progress = 1.0;
                            slot.data = Some(data);
                            slot.error = None;
                        }
                        Err(error) => {
                            slot.error = Some(error.message().to_owned());
                        }
                    }
                }
                view.data_revision = view.data_revision.wrapping_add(1);
                view.texture_signature = None;
                view.sync_title(cx);
                cx.notify();
            });
        }
    }

    pub(crate) fn edit(
        &mut self,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut SpectrogramConfig),
    ) {
        let before = self.state.config.analysis_key();
        let mut config = self.state.config;
        mutate(&mut config);
        self.state.config = config.sanitized();
        let after = self.state.config.analysis_key();
        self.host.set_state(&self.state, cx);
        if before != after {
            self.restart_analysis(cx);
        }
        cx.notify();
    }

    pub(crate) fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        let before = self.state.config.analysis_key();
        self.state.reset_config();
        let after = self.state.config.analysis_key();
        self.host.set_state(&self.state, cx);
        if before != after {
            self.restart_analysis(cx);
        }
        cx.notify();
    }

    fn swap_ab(&mut self, cx: &mut Context<Self>) {
        let (a, b) = (self.state.config.compare_a, self.state.config.compare_b);
        self.state.config.compare_a = b;
        self.state.config.compare_b = a;
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    pub(crate) fn aligned_duration(&self) -> f64 {
        if self.slots.len() >= 2 {
            let datas: Vec<&SpectrogramData> = self
                .slots
                .iter()
                .filter_map(|slot| slot.data.as_deref())
                .collect();
            common_duration_sec(&datas)
        } else {
            self.slots
                .first()
                .and_then(|slot| slot.data.as_ref())
                .map_or(0.0, |data| data.stats().duration_secs)
        }
    }

    fn track_time_scale(&self, track_index: usize, tracks: &[RenderTrackInfo]) -> f64 {
        let compare = tracks.len() >= 2;
        match self.state.config.time_align {
            SpectrogramTimeAlign::Normalized => tracks
                .get(track_index)
                .map_or(0.0, |track| track.duration_sec.max(0.0)),
            SpectrogramTimeAlign::Seconds if compare => self.aligned_duration().max(0.0),
            SpectrogramTimeAlign::Seconds => tracks
                .get(track_index)
                .map_or(0.0, |track| track.duration_sec.max(0.0)),
        }
    }

    fn max_hz(&self) -> f32 {
        let datas: Vec<&SpectrogramData> = self
            .slots
            .iter()
            .filter_map(|slot| slot.data.as_deref())
            .collect();
        common_max_hz(&datas, self.state.config.cap_24khz)
    }

    fn render_tracks(&self, cx: &App) -> Vec<RenderTrackInfo> {
        let mode = effective_channel_mode(&self.state.config, self.slots.len());
        self.slots
            .iter()
            .map(|slot| {
                let (lane_count, lane_labels, nyquist_hz, duration_sec) = match slot.data.as_deref()
                {
                    Some(data) => (
                        data.lane_count(mode).max(1),
                        data.lane_labels(mode),
                        data.nyquist_hz(),
                        data.stats().duration_secs,
                    ),
                    None => (1, vec![""], 0.0, 0.0),
                };
                RenderTrackInfo {
                    track_id: slot.track_id,
                    title: slot.display_title(&self.host, cx),
                    specs: slot.specs(self.state.config.show_diagnostics, &self.host, cx),
                    lane_count,
                    lane_labels,
                    nyquist_hz,
                    duration_sec,
                    textures: slot.textures.clone(),
                    status: slot.error.clone(),
                }
            })
            .collect()
    }

    fn build_frame(&self, cx: &App) -> FrameData {
        let theme = self.host.services().theme(cx);
        let config = self.state.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        FrameData {
            tracks: self.render_tracks(cx),
            overlay: theme.spectrogram_overlay(light_plot),
            config,
            viewport: self.viewport,
            wipe_pos: self.wipe_pos,
            max_hz: self.max_hz(),
            aligned_duration: self.aligned_duration(),
            playing: self.playing_time,
            hover: self.hover.map(|hover| (hover.time_norm as f32, hover.hz)),
            colorbar: self.colorbar_texture.clone(),
            diff_texture: self.diff_texture.clone(),
        }
    }

    fn texture_signature(&self, cx: &App) -> TextureSignature {
        let theme = self.host.services().theme(cx);
        let config = &self.state.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        let aligned = if compare {
            self.aligned_duration()
        } else {
            0.0
        };
        TextureSignature {
            data_revision: self.data_revision,
            track_count: self.slots.len(),
            palette: config.palette,
            floor_db: config.floor_db,
            ceiling_db: config.ceiling_db,
            freq_scale: config.freq_scale,
            channel_mode: effective_channel_mode(config, self.slots.len()),
            cap_24khz: config.cap_24khz,
            light_plot,
            max_hz_bits: self.max_hz().to_bits(),
            aligned_bits: aligned.to_bits(),
            compare_layout: config.compare_layout,
            time_align: config.time_align,
            compare_pair: resolve_compare_pair(config, self.slots.len()),
        }
    }

    fn ensure_textures(&mut self, cx: &mut Context<Self>) {
        let signature = self.texture_signature(cx);
        if self.texture_signature.as_ref() == Some(&signature) {
            return;
        }
        self.texture_signature = Some(signature);
        self.rebuild_textures(cx);
    }

    fn rebuild_textures(&mut self, cx: &mut Context<Self>) {
        self.texture_generation = self.texture_generation.wrapping_add(1);
        let generation = self.texture_generation;
        self.drop_textures(cx);
        let theme = self.host.services().theme(cx);
        let config = self.state.config;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_plot = config.is_light_plot(theme.is_dark, diff);
        let mode = effective_channel_mode(&config, self.slots.len());
        let max_hz = self.max_hz();
        let duration = self.aligned_duration();
        self.colorbar_texture = Some(render::build_colorbar_texture(
            config.palette,
            light_plot,
            diff,
        ));
        let host = self.host.clone();
        for slot in &self.slots {
            let Some(data) = slot.data.clone() else {
                continue;
            };
            let track_id = slot.track_id;
            let params = TextureParams {
                width: TRACK_TEXTURE_W,
                height: TRACK_TEXTURE_H,
                max_hz,
                total_duration_sec: compare.then_some(duration),
                config,
                light_theme: light_plot,
            };
            let host = host.clone();
            spawn_blocking(
                &host,
                cx,
                move || colormap::build_track_textures(&data, mode, &params),
                move |view, textures, cx| {
                    if view.texture_generation != generation {
                        for image in textures {
                            cx.drop_image(image, None);
                        }
                        return;
                    }
                    if let Some(slot) = view.slots.iter_mut().find(|slot| slot.track_id == track_id)
                    {
                        for old in std::mem::take(&mut slot.textures) {
                            cx.drop_image(old, None);
                        }
                        slot.textures = textures;
                    } else {
                        for image in textures {
                            cx.drop_image(image, None);
                        }
                    }
                    cx.notify();
                },
            );
        }
        if diff {
            let (a, b) = resolve_compare_pair(&config, self.slots.len());
            let data_a = self.slots.get(a).and_then(|slot| slot.data.clone());
            let data_b = self.slots.get(b).and_then(|slot| slot.data.clone());
            if let (Some(data_a), Some(data_b)) = (data_a, data_b) {
                let params = TextureParams {
                    width: TRACK_TEXTURE_W,
                    height: TRACK_TEXTURE_H,
                    max_hz,
                    total_duration_sec: Some(duration),
                    config,
                    light_theme: light_plot,
                };
                let host = self.host.clone();
                spawn_blocking(
                    &host,
                    cx,
                    move || colormap::build_diff_texture(&data_a, &data_b, mode, &params),
                    move |view, texture, cx| {
                        if view.texture_generation != generation {
                            cx.drop_image(texture, None);
                            return;
                        }
                        if let Some(old) = view.diff_texture.replace(texture) {
                            cx.drop_image(old, None);
                        }
                        cx.notify();
                    },
                );
            }
        }
    }

    fn drop_textures(&mut self, cx: &mut App) {
        for slot in &mut self.slots {
            for image in slot.textures.drain(..) {
                cx.drop_image(image, None);
            }
        }
        if let Some(image) = self.diff_texture.take() {
            cx.drop_image(image, None);
        }
        if let Some(image) = self.colorbar_texture.take() {
            cx.drop_image(image, None);
        }
    }

    fn is_loading(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.data.is_none() && slot.error.is_none())
    }

    fn sync_progress(&mut self) {
        let Ok(map) = self.progress.lock() else {
            return;
        };
        let generation = self.load_generation;
        for slot in &mut self.slots {
            if let Some(progress) = map.get(&(generation, slot.track_id)) {
                slot.progress = progress.clamp(0.0, 1.0);
            }
        }
    }

    fn average_progress(&self) -> f32 {
        if self.slots.is_empty() {
            return 0.0;
        }
        let total: f32 = self.slots.iter().map(|slot| slot.progress).sum();
        (total / self.slots.len() as f32).clamp(0.0, 1.0)
    }

    fn ensure_progress_task(&mut self, cx: &mut Context<Self>) {
        if !self.is_loading() {
            self.progress_task = None;
            return;
        }
        if self.progress_task.is_some() {
            return;
        }
        self.progress_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_TICK).await;
                let keep = this
                    .update(cx, |view, cx| {
                        view.sync_progress();
                        let keep = view.is_loading();
                        if !keep {
                            view.progress_task = None;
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

    fn ensure_playhead(&mut self, cx: &mut Context<Self>) {
        let snapshot = self.host.services().app(cx).transport().state();
        let visible = snapshot
            .track_id
            .is_some_and(|id| self.slots.iter().any(|slot| slot.track_id == id));
        let active = snapshot.status == PlayerStatus::Playing && visible;
        if !active {
            self.playhead_task = None;
            if !visible {
                self.playing_time = None;
            }
            return;
        }
        self.playing_time = snapshot.track_id.map(|id| (id, snapshot.current_time));
        if self.playhead_task.is_some() {
            return;
        }
        let app = self.host.services().app(cx);
        self.playhead_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            loop {
                cx.background_executor().timer(PLAYHEAD_TICK).await;
                let snapshot = app.transport().state();
                let keep = this
                    .update(cx, |view, cx| {
                        view.playing_time = snapshot.track_id.map(|id| (id, snapshot.current_time));
                        let active = snapshot.status == PlayerStatus::Playing
                            && snapshot.track_id.is_some_and(|id| {
                                view.slots.iter().any(|slot| slot.track_id == id)
                            });
                        if !active {
                            view.playhead_task = None;
                        }
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    fn hover_at(&self, point: PlotPoint, size: (f32, f32), cx: &App) -> Option<HoverData> {
        let tracks = self.render_tracks(cx);
        if tracks.is_empty() {
            return None;
        }
        let layout = render::compute_layout(size.0, size.1, &tracks, &self.state.config);
        let config = &self.state.config;
        let compare = tracks.len() >= 2;
        let wipe = compare && matches!(config.compare_layout, CompareLayout::Wipe);
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let (track_a, track_b) = resolve_compare_pair(config, tracks.len());
        let max_hz = self.max_hz().max(1.0);
        for slot in &layout {
            if !contains(slot.rect, point) {
                continue;
            }
            let track_index = if wipe {
                let split_x = slot.rect.x + self.wipe_pos * slot.rect.w;
                if point.x <= split_x { track_a } else { track_b }
            } else if diff {
                track_a
            } else {
                slot.track_index
            };
            let x_norm = ((point.x - slot.rect.x) / slot.rect.w).clamp(0.0, 1.0);
            let y_norm = ((slot.rect.bottom() - point.y) / slot.rect.h).clamp(0.0, 1.0);
            let (time_norm, y_frac) = self.viewport.screen_to_norm(x_norm, y_norm);
            let time_norm = f64::from(time_norm.clamp(0.0, 1.0));
            let total = self.track_time_scale(track_index, &tracks);
            let time_sec = time_norm * total;
            let hz = SpectrogramData::y_frac_to_hz(y_frac, max_hz, config.freq_scale);
            let lane_index = if wipe || diff { 0 } else { slot.lane_index };
            return Some(HoverData {
                time_norm,
                time_sec,
                hz,
                track_index,
                lane_index,
            });
        }
        None
    }

    fn set_hover(&mut self, point: Option<(PlotPoint, (f32, f32))>, cx: &mut Context<Self>) {
        let next = match point {
            Some((point, size)) => self.hover_at(point, size, cx),
            None => None,
        };
        if self.hover != next {
            self.hover = next;
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &PlotScrollEvent, cx: &mut Context<Self>) {
        let tracks = self.render_tracks(cx);
        let layout =
            render::compute_layout(event.size.0, event.size.1, &tracks, &self.state.config);
        // The wheel may sit in a gap between stacked tracks or on the axis gutter; the shared
        // viewport is the same, so anchor on the first plot instead of ignoring the gesture.
        let Some(slot) = layout
            .iter()
            .find(|slot| contains(slot.rect, event.point))
            .or_else(|| layout.first())
        else {
            return;
        };
        let x_norm = ((event.point.x - slot.rect.x) / slot.rect.w).clamp(0.0, 1.0);
        let y_norm = ((slot.rect.bottom() - event.point.y) / slot.rect.h).clamp(0.0, 1.0);
        let factor = if event.delta_y > 0.0 {
            ZOOM_STEP
        } else {
            1.0 / ZOOM_STEP
        };
        if event.shift {
            self.viewport.zoom_freq_at(y_norm, factor);
        } else {
            self.viewport.zoom_time_at(x_norm, factor);
        }
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &PlotPointerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if event.click_count >= 2 {
            self.drag = None;
            self.viewport.reset();
            cx.notify();
            return;
        }
        let tracks = self.render_tracks(cx);
        let layout =
            render::compute_layout(event.size.0, event.size.1, &tracks, &self.state.config);
        let config = self.state.config;
        let compare = tracks.len() >= 2;
        let wipe = compare && matches!(config.compare_layout, CompareLayout::Wipe);
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        for slot in &layout {
            if !contains(slot.rect, event.point) {
                continue;
            }
            if wipe {
                let split_x = slot.rect.x + self.wipe_pos * slot.rect.w;
                if (event.point.x - split_x).abs() <= WIPE_HIT_RADIUS {
                    self.drag = Some(DragState::Wipe { plot: slot.rect });
                    cx.notify();
                    return;
                }
            }
            let track_index = if diff {
                resolve_compare_pair(&config, tracks.len()).0
            } else {
                slot.track_index
            };
            let track_id = tracks
                .get(track_index)
                .map_or_else(|| tracks[slot.track_index].track_id, |track| track.track_id);
            self.drag = Some(DragState::Pointer {
                slot_track_id: track_id,
                slot_track_index: slot.track_index,
                plot: slot.rect,
                start: event.point,
                moved: false,
                start_pan: (self.viewport.time_pan, self.viewport.freq_pan),
            });
            cx.notify();
            return;
        }
    }

    fn on_mouse_move(&mut self, event: &PlotPointerEvent, cx: &mut Context<Self>) {
        match self.drag {
            Some(DragState::Wipe { plot }) => {
                let next = ((event.point.x - plot.x) / plot.w).clamp(0.05, 0.95);
                if (self.wipe_pos - next).abs() > 0.000_5 {
                    self.wipe_pos = next;
                    cx.notify();
                }
            }
            Some(DragState::Pointer {
                start,
                plot,
                start_pan,
                ..
            }) => {
                let dx = event.point.x - start.x;
                let dy = event.point.y - start.y;
                if !matches!(self.drag, Some(DragState::Pointer { moved: true, .. }))
                    && dx.hypot(dy) > DRAG_THRESHOLD
                    && let Some(DragState::Pointer { moved, .. }) = &mut self.drag
                {
                    *moved = true;
                }
                if matches!(self.drag, Some(DragState::Pointer { moved: true, .. }))
                    && self.viewport.is_zoomed()
                {
                    self.viewport.time_pan = start_pan.0;
                    self.viewport.freq_pan = start_pan.1;
                    self.viewport.pan_by(dx / plot.w, -dy / plot.h);
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn on_mouse_up(&mut self, event: &PlotPointerEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let DragState::Pointer {
            slot_track_id,
            slot_track_index,
            plot,
            start,
            moved,
            ..
        } = drag
        else {
            cx.notify();
            return;
        };
        let dx = event.point.x - start.x;
        let dy = event.point.y - start.y;
        if moved || dx.hypot(dy) > DRAG_THRESHOLD {
            cx.notify();
            return;
        }
        let tracks = self.render_tracks(cx);
        if tracks.is_empty() {
            return;
        }
        let config = self.state.config;
        let compare = tracks.len() >= 2;
        let mut track_id = slot_track_id;
        let mut target_index = slot_track_index;
        if compare {
            let (track_a, track_b) = resolve_compare_pair(&config, tracks.len());
            match config.compare_layout {
                CompareLayout::Wipe => {
                    let split_x = plot.x + self.wipe_pos * plot.w;
                    let index = if event.point.x <= split_x {
                        track_a
                    } else {
                        track_b
                    };
                    if let Some(track) = tracks.get(index) {
                        track_id = track.track_id;
                        target_index = index;
                    }
                }
                CompareLayout::Diff => {
                    if let Some(track) = tracks.get(track_a) {
                        track_id = track.track_id;
                        target_index = track_a;
                    }
                }
                _ => {}
            }
        }
        let x_norm = ((event.point.x - plot.x) / plot.w).clamp(0.0, 1.0);
        let (time_norm, _) = self.viewport.screen_to_norm(x_norm, 0.5);
        let total = self.track_time_scale(target_index, &tracks);
        if total <= 0.0 {
            return;
        }
        let seconds = f64::from(time_norm.clamp(0.0, 1.0)) * total;
        self.host
            .services()
            .seek_or_play_track(track_id, seconds.max(0.0), cx);
    }

    /// Test hook: evaluate hover readout at a canvas-local pixel coordinate.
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

    /// Test hook: current probe footer text.
    #[cfg(any(test, feature = "test-support"))]
    pub fn probe_text_for_test(&self, cx: &App) -> String {
        self.probe_text(cx)
    }

    /// Test hook: number of texture rebuilds triggered so far.
    #[cfg(any(test, feature = "test-support"))]
    pub fn texture_generation_for_test(&self) -> u64 {
        self.texture_generation
    }

    /// Test hook: whether every slot has finished loading its spectrogram data and textures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn all_slots_ready_for_test(&self) -> bool {
        !self.slots.is_empty()
            && self
                .slots
                .iter()
                .all(|slot| slot.data.is_some() && !slot.textures.is_empty())
    }
}
