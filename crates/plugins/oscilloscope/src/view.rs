//! The oscilloscope tab: a real-time audio tap, the analyser, and the `⚙` configuration popover.

use std::rc::Rc;
use std::time::Instant;

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, IntoElement, Render, SharedString, Subscription, Window, div};
use rv_audio::analysis::{
    ChannelMode, OscilloscopeAnalyzer, TrailLevel, TriggerMode, channel_labels,
    extract_channel_frames,
};
use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::realtime::{
    StartupPump, analyzer_header, meter_palette_swatch, schedule_realtime_frame,
};
use rv_plugin_api::{HostEvent, PluginHost, TabVisibility};
use rv_ui_kit::components::{
    BlockSettingsOption, BlockSettingsPopover, BlockSettingsRow, BlockSettingsSection,
    BlockSettingsSegment, PlotCanvas,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::render::{self, ScopeData};
use crate::state::{
    OscilloscopeState, ScopeLineWidth, ScopeViewMode, TIME_WINDOWS_MS, VERTICAL_GAINS,
};

const SAMPLE_RATE_FALLBACK: u32 = 48_000;
const MIN_SNAPSHOT_FRAMES: usize = 1_024;
const MAX_SNAPSHOT_FRAMES: usize = 16_384;
/// Points per trace; crisp on Retina panes while keeping multi-trail CPU path tessellation lean.
const MAX_SCOPE_POINTS: usize = 512;
const MIN_TICK_SECS: f32 = 1.0 / 240.0;
const MAX_TICK_SECS: f32 = 0.1;

const PALETTE_OPTIONS: [(MeterPaletteChoice, &str, &str); 3] = [
    (
        MeterPaletteChoice::Monochrome,
        "palette-monochrome",
        "oscilloscope.palette.monochrome",
    ),
    (
        MeterPaletteChoice::Classic,
        "palette-classic",
        "oscilloscope.palette.classic",
    ),
    (
        MeterPaletteChoice::DarkScope,
        "palette-darkscope",
        "oscilloscope.palette.darkScope",
    ),
];

const TAP_OPTIONS: [(TapPoint, &str, &str); 2] = [
    (TapPoint::PreFader, "tap-prefader", "oscilloscope.tap.pre"),
    (
        TapPoint::PostFader,
        "tap-postfader",
        "oscilloscope.tap.post",
    ),
];

const VIEW_OPTIONS: [(ScopeViewMode, &str, &str); 3] = [
    (
        ScopeViewMode::Overlay,
        "view-overlay",
        "oscilloscope.view.overlay",
    ),
    (
        ScopeViewMode::Split,
        "view-split",
        "oscilloscope.view.split",
    ),
    (
        ScopeViewMode::XyVector,
        "view-xyvector",
        "oscilloscope.view.xy",
    ),
];

const CHANNEL_OPTIONS: [(ChannelMode, &str, &str); 4] = [
    (ChannelMode::All, "channel-all", "oscilloscope.channel.all"),
    (
        ChannelMode::StereoLr,
        "channel-stereolr",
        "oscilloscope.channel.stereo",
    ),
    (
        ChannelMode::MonoMix,
        "channel-monomix",
        "oscilloscope.channel.mono",
    ),
    (
        ChannelMode::MidSide,
        "channel-midside",
        "oscilloscope.channel.midSide",
    ),
];

const TRIGGER_OPTIONS: [(TriggerMode, &str, &str); 3] = [
    (
        TriggerMode::Rising,
        "trigger-rising",
        "oscilloscope.trigger.rising",
    ),
    (
        TriggerMode::Falling,
        "trigger-falling",
        "oscilloscope.trigger.falling",
    ),
    (
        TriggerMode::FreeRun,
        "trigger-freerun",
        "oscilloscope.trigger.free",
    ),
];

const WIDTH_OPTIONS: [(ScopeLineWidth, &str, &str); 3] = [
    (
        ScopeLineWidth::Thin,
        "width-thin",
        "oscilloscope.width.thin",
    ),
    (
        ScopeLineWidth::Medium,
        "width-medium",
        "oscilloscope.width.medium",
    ),
    (
        ScopeLineWidth::Thick,
        "width-thick",
        "oscilloscope.width.thick",
    ),
];

const TRAIL_OPTIONS: [(TrailLevel, &str, &str); 3] = [
    (TrailLevel::Off, "trail-off", "oscilloscope.trail.off"),
    (TrailLevel::Light, "trail-light", "oscilloscope.trail.light"),
    (TrailLevel::Heavy, "trail-heavy", "oscilloscope.trail.heavy"),
];

pub struct OscilloscopeView {
    tab_id: SharedString,
    id: SharedString,
    host: PluginHost,
    state: OscilloscopeState,
    tap: AudioTap,
    visible: bool,
    lease: Option<AudioTapLease>,
    snapshot: AudioTapSnapshot,
    last_channels: usize,
    last_sample_rate: u32,
    last_seen_seq: Option<u64>,
    lanes: Vec<Vec<f32>>,
    analyzer: OscilloscopeAnalyzer,
    last_tick: Instant,
    config_open: bool,
    startup_pump: StartupPump,
    _events: Subscription,
}

impl std::fmt::Debug for OscilloscopeView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OscilloscopeView")
            .field("tab_id", &self.tab_id)
            .field("state", &self.state)
            .field("config_open", &self.config_open)
            .finish_non_exhaustive()
    }
}

impl OscilloscopeView {
    pub(crate) fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: OscilloscopeState = host.state(cx);
        let tap = host.services().app(cx).transport().audio_tap();
        let visible = host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible;
        let lease = visible.then(|| tap.subscribe());
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| match event {
            HostEvent::TabVisibilityChanged { tab_id, visibility } if tab_id == &view.tab_id => {
                view.visible = *visibility == TabVisibility::Visible;
                view.lease = view.visible.then(|| view.tap.subscribe());
                view.startup_pump = StartupPump::new();
                if view.visible {
                    view.startup_pump =
                        StartupPump::for_player(view.host.services().player(cx).status);
                    view.last_tick = Instant::now();
                    cx.notify();
                }
            }
            HostEvent::TabClosed { tab_id } if tab_id == &view.tab_id => {
                view.visible = false;
                view.lease = None;
                view.startup_pump = StartupPump::new();
            }
            HostEvent::PlayerChanged(player) if view.visible => {
                view.last_tick = Instant::now();
                view.startup_pump = StartupPump::for_player(player.status);
                cx.notify();
            }
            _ => {}
        });
        let startup_pump = if visible {
            StartupPump::for_player(host.services().player(cx).status)
        } else {
            StartupPump::new()
        };
        Self {
            id: format!("oscilloscope-{tab_id}").into(),
            tab_id,
            host,
            state: state.sanitized(),
            tap,
            visible,
            lease,
            snapshot: AudioTapSnapshot::default(),
            last_channels: 0,
            last_sample_rate: SAMPLE_RATE_FALLBACK,
            last_seen_seq: None,
            lanes: Vec::new(),
            analyzer: OscilloscopeAnalyzer::new(),
            last_tick: Instant::now(),
            config_open: false,
            startup_pump,
            _events: subscription,
        }
    }

    fn animation_step(&mut self, dt_secs: f32) -> bool {
        let moving = self.tick(dt_secs);
        self.visible && (self.startup_pump.step(self.snapshot.is_signal_active()) || moving)
    }

    fn effective_sample_rate(&self) -> u32 {
        if self.snapshot.sample_rate > 0 {
            self.snapshot.sample_rate
        } else {
            self.last_sample_rate
        }
    }

    fn display_channels(&self) -> usize {
        if self.snapshot.channels > 0 {
            self.snapshot.channels
        } else if !self.analyzer.trails().is_empty() {
            self.last_channels
        } else {
            0
        }
    }

    /// Drain the tap, rebuild the lanes and feed the analyser. Returns whether another frame is
    /// needed (the signal is active or trails are still damping smoothly to rest).
    fn tick(&mut self, dt_secs: f32) -> bool {
        if !self.visible {
            return false;
        }
        let sample_rate = self.effective_sample_rate();
        let window_frames =
            (u64::from(sample_rate) * u64::from(self.state.time_window_ms) / 1_000) as usize;
        let max_frames = window_frames
            .saturating_mul(2)
            .clamp(MIN_SNAPSHOT_FRAMES, MAX_SNAPSHOT_FRAMES);
        self.tap
            .read_snapshot(self.state.tap_point, max_frames, &mut self.snapshot);
        if self.snapshot.channels > 0 {
            self.last_channels = self.snapshot.channels;
        }
        if self.snapshot.sample_rate > 0 {
            self.last_sample_rate = self.snapshot.sample_rate;
        }
        let active = self.snapshot.is_signal_active();
        if active {
            if self.last_seen_seq != Some(self.snapshot.seq) {
                self.last_seen_seq = Some(self.snapshot.seq);
                let channels = self.snapshot.channels;
                let mode = self.effective_channel_mode();
                extract_channel_frames(&self.snapshot.samples, channels, mode, &mut self.lanes);
                if self.state.view_mode == ScopeViewMode::XyVector && channels <= 1 {
                    // A mono source has no Lissajous plane: duplicate it so the plot stays finite.
                    let mono = self.lanes.first().cloned().unwrap_or_default();
                    self.lanes.clear();
                    self.lanes.push(mono.clone());
                    self.lanes.push(mono);
                }
                self.analyzer.update(
                    &self.lanes,
                    self.effective_sample_rate(),
                    self.state.time_window_ms,
                    self.state.trigger,
                    self.state.trail,
                    MAX_SCOPE_POINTS,
                    true,
                    dt_secs,
                );
            }
        } else {
            self.last_seen_seq = Some(self.snapshot.seq);
            self.analyzer.update(
                &[],
                self.effective_sample_rate(),
                self.state.time_window_ms,
                self.state.trigger,
                self.state.trail,
                MAX_SCOPE_POINTS,
                false,
                dt_secs,
            );
        }
        !self.analyzer.is_settled(active)
    }

    fn effective_channel_mode(&self) -> ChannelMode {
        if self.state.view_mode == ScopeViewMode::XyVector {
            ChannelMode::StereoLr
        } else {
            self.state.channel_mode
        }
    }

    fn view_mode_key(&self) -> &'static str {
        VIEW_OPTIONS
            .iter()
            .find(|(mode, _, _)| *mode == self.state.view_mode)
            .map_or("oscilloscope.view.overlay", |(_, _, key)| key)
    }

    fn readout(&self, cx: &App) -> String {
        let mode = self.host.t(self.view_mode_key(), cx);
        let channels = self.display_channels();
        if self.state.view_mode == ScopeViewMode::XyVector {
            if channels <= 1 {
                format!("{mode} · 1ch")
            } else {
                format!("{mode} · {:+.2}", self.analyzer.latest_correlation())
            }
        } else {
            let lanes = channel_labels(channels, self.state.channel_mode).len();
            format!("{mode} · {}ms · {lanes}ch", self.state.time_window_ms)
        }
    }

    fn paint_data(&self, rem_size: gpui_kit::Pixels) -> ScopeData {
        ScopeData {
            trails: self.analyzer.trails().to_vec().into(),
            labels: channel_labels(self.display_channels(), self.effective_channel_mode()),
            view_mode: self.state.view_mode,
            gain: f32::from(self.state.vertical_gain),
            line_width: self.state.line_width.pixels(),
            show_grid: self.state.show_grid,
            correlation: self.analyzer.latest_correlation(),
            time_window_ms: self.state.time_window_ms,
            rem_size,
        }
    }

    fn option_id(&self, suffix: &str) -> String {
        format!("oscilloscope-{}-opt-{suffix}", self.tab_id)
    }

    fn select_id(&self, key: &str) -> String {
        format!("oscilloscope-{}-sel-{key}", self.tab_id)
    }

    fn current_label<T: Copy + PartialEq>(
        &self,
        entries: &[(T, &'static str, &'static str)],
        current: T,
        cx: &App,
    ) -> String {
        entries
            .iter()
            .find(|(value, _, _)| *value == current)
            .map_or_else(String::new, |(_, _, key)| self.host.t(key, cx))
    }

    fn segmented_choice<T: Copy + PartialEq + 'static>(
        &self,
        label_key: &'static str,
        trigger: &str,
        entries: &'static [(T, &'static str, &'static str)],
        current: T,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        let selected_index = entries
            .iter()
            .position(|(value, _, _)| *value == current)
            .unwrap_or(0);
        let segments = entries
            .iter()
            .map(|(_, id, key)| BlockSettingsSegment::new(self.option_id(id), self.host.t(key, cx)))
            .collect();
        BlockSettingsRow::segmented(
            self.select_id(trigger),
            self.host.t(label_key, cx),
            segments,
            selected_index,
            move |ix, _, cx| {
                if let Some((value, _, _)) = entries.get(ix) {
                    let value = *value;
                    let _ = pane.update(cx, |view, cx| apply(view, value, cx));
                }
            },
        )
    }

    fn drill_choice<T: Copy + PartialEq + 'static>(
        &self,
        label_key: &'static str,
        trigger: &'static str,
        entries: &'static [(T, &'static str, &'static str)],
        current: T,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        let apply = Rc::new(apply);
        let options = entries
            .iter()
            .map(|(value, id, key)| {
                let value = *value;
                let pane = pane.clone();
                let apply = Rc::clone(&apply);
                BlockSettingsOption::new(
                    self.option_id(id),
                    self.host.t(key, cx),
                    value == current,
                    move |_, cx| {
                        let _ = pane.update(cx, |view, cx| apply(view, value, cx));
                    },
                )
            })
            .collect();
        BlockSettingsRow::drill(
            self.select_id(trigger),
            trigger,
            self.host.t(label_key, cx),
            self.current_label(entries, current, cx),
            None,
            options,
        )
    }

    fn palette_row(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        let current = self.state.palette;
        let options = PALETTE_OPTIONS
            .iter()
            .map(|(value, id, key)| {
                let value = *value;
                let pane = pane.clone();
                BlockSettingsOption::new(
                    self.option_id(id),
                    self.host.t(key, cx),
                    value == current,
                    move |_, cx| {
                        let _ = pane.update(cx, |view, cx| view.set_palette(value, cx));
                    },
                )
                .swatch(Some(meter_palette_swatch(value, theme)))
            })
            .collect();
        BlockSettingsRow::drill(
            self.select_id("palette"),
            "palette",
            self.host.t("oscilloscope.config.palette", cx),
            self.current_label(&PALETTE_OPTIONS, current, cx),
            Some(meter_palette_swatch(current, theme)),
            options,
        )
    }

    fn time_row(&self, cx: &mut Context<Self>) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        let current = self.state.time_window_ms;
        let options = TIME_WINDOWS_MS
            .iter()
            .map(|&ms| {
                let pane = pane.clone();
                BlockSettingsOption::new(
                    self.option_id(&format!("time-{ms}")),
                    format!("{ms} ms"),
                    ms == current,
                    move |_, cx| {
                        let _ = pane.update(cx, |view, cx| view.set_time_window(ms, cx));
                    },
                )
            })
            .collect();
        BlockSettingsRow::drill(
            self.select_id("time"),
            "time",
            self.host.t("oscilloscope.config.timeWindow", cx),
            format!("{current} ms"),
            None,
            options,
        )
    }

    fn gain_row(&self, cx: &mut Context<Self>) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        let current = self.state.vertical_gain;
        let selected_index = VERTICAL_GAINS
            .iter()
            .position(|g| *g == current)
            .unwrap_or(0);
        let segments = VERTICAL_GAINS
            .iter()
            .map(|gain| {
                BlockSettingsSegment::new(
                    self.option_id(&format!("gain-{gain}")),
                    format!("{gain}×"),
                )
            })
            .collect();
        BlockSettingsRow::segmented_inline(
            self.select_id("gain"),
            self.host.t("oscilloscope.config.verticalGain", cx),
            segments,
            selected_index,
            move |ix, _, cx| {
                if let Some(&gain) = VERTICAL_GAINS.get(ix) {
                    let _ = pane.update(cx, |view, cx| view.set_vertical_gain(gain, cx));
                }
            },
        )
    }

    fn grid_row(&self, cx: &mut Context<Self>) -> BlockSettingsRow {
        let pane = cx.entity().downgrade();
        BlockSettingsRow::switch(
            self.option_id("grid"),
            self.host.t("oscilloscope.config.showGrid", cx),
            self.state.show_grid,
            move |checked, _, cx| {
                let _ = pane.update(cx, |view, cx| view.set_show_grid(checked, cx));
            },
        )
    }

    fn config_sections(
        &self,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> Vec<BlockSettingsSection> {
        let display_section =
            BlockSettingsSection::titled(self.host.t("oscilloscope.config.sectionDisplay", cx))
                .row(self.palette_row(theme, cx))
                .row(self.segmented_choice(
                    "oscilloscope.config.viewMode",
                    "view",
                    &VIEW_OPTIONS,
                    self.state.view_mode,
                    cx,
                    |view, view_mode, cx| view.set_view_mode(view_mode, cx),
                ))
                .row(self.segmented_choice(
                    "oscilloscope.config.lineWidth",
                    "width",
                    &WIDTH_OPTIONS,
                    self.state.line_width,
                    cx,
                    |view, line_width, cx| view.set_line_width(line_width, cx),
                ))
                .row(self.segmented_choice(
                    "oscilloscope.config.trail",
                    "trail",
                    &TRAIL_OPTIONS,
                    self.state.trail,
                    cx,
                    |view, trail, cx| view.set_trail(trail, cx),
                ))
                .row(self.grid_row(cx));

        let capture_section =
            BlockSettingsSection::titled(self.host.t("oscilloscope.config.sectionCapture", cx))
                .row(self.segmented_choice(
                    "oscilloscope.config.tapPoint",
                    "tap",
                    &TAP_OPTIONS,
                    self.state.tap_point,
                    cx,
                    |view, tap_point, cx| view.set_tap_point(tap_point, cx),
                ))
                .row(self.drill_choice(
                    "oscilloscope.config.channelMode",
                    "channel",
                    &CHANNEL_OPTIONS,
                    self.state.channel_mode,
                    cx,
                    |view, channel_mode, cx| view.set_channel_mode(channel_mode, cx),
                ))
                .row(self.drill_choice(
                    "oscilloscope.config.trigger",
                    "trigger",
                    &TRIGGER_OPTIONS,
                    self.state.trigger,
                    cx,
                    |view, trigger, cx| view.set_trigger(trigger, cx),
                ))
                .row(self.time_row(cx))
                .row(self.gain_row(cx));

        vec![display_section, capture_section]
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        self.last_seen_seq = None;
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn set_palette(&mut self, palette: MeterPaletteChoice, cx: &mut Context<Self>) {
        self.state.palette = palette;
        self.commit(cx);
    }

    fn set_tap_point(&mut self, tap_point: TapPoint, cx: &mut Context<Self>) {
        self.state.tap_point = tap_point;
        self.commit(cx);
    }

    fn set_view_mode(&mut self, view_mode: ScopeViewMode, cx: &mut Context<Self>) {
        self.state.view_mode = view_mode;
        self.commit(cx);
    }

    fn set_channel_mode(&mut self, channel_mode: ChannelMode, cx: &mut Context<Self>) {
        self.state.channel_mode = channel_mode;
        self.commit(cx);
    }

    fn set_trigger(&mut self, trigger: TriggerMode, cx: &mut Context<Self>) {
        self.state.trigger = trigger;
        self.commit(cx);
    }

    fn set_time_window(&mut self, time_window_ms: u32, cx: &mut Context<Self>) {
        self.state.time_window_ms = time_window_ms;
        self.commit(cx);
    }

    fn set_vertical_gain(&mut self, vertical_gain: u8, cx: &mut Context<Self>) {
        self.state.vertical_gain = vertical_gain;
        self.commit(cx);
    }

    fn set_line_width(&mut self, line_width: ScopeLineWidth, cx: &mut Context<Self>) {
        self.state.line_width = line_width;
        self.commit(cx);
    }

    fn set_trail(&mut self, trail: TrailLevel, cx: &mut Context<Self>) {
        self.state.trail = trail;
        self.commit(cx);
    }

    fn set_show_grid(&mut self, show_grid: bool, cx: &mut Context<Self>) {
        self.state.show_grid = show_grid;
        self.commit(cx);
    }

    fn reset_to_defaults(&mut self, cx: &mut Context<Self>) {
        self.state = OscilloscopeState::default();
        self.analyzer.clear();
        self.commit(cx);
    }
}

impl Render for OscilloscopeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(MIN_TICK_SECS, MAX_TICK_SECS);
        self.last_tick = now;
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);
        let theme = self.host.services().theme(cx);
        let palette = theme.meter_palette(self.state.palette);
        let readout = self.readout(cx);
        let pane = cx.entity().downgrade();

        let on_reset = {
            let pane = pane.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = pane.update(cx, |view, cx| view.reset_to_defaults(cx));
            }
        };
        let on_open_change = move |open: bool, _: &mut Window, cx: &mut App| {
            let _ = pane.update(cx, |view, cx| {
                view.config_open = open;
                cx.notify();
            });
        };
        let mut popover = BlockSettingsPopover::new(
            format!("{}-config-popover", self.id),
            format!("{}-config-btn", self.id),
            self.host.t("oscilloscope.config.open", cx),
            self.host.t("oscilloscope.config.title", cx),
            theme,
        )
        .open(self.config_open)
        .back_label(self.host.t("shell.blockSettings.back", cx))
        .reset(
            format!("{}-reset", self.id),
            self.host.t("oscilloscope.config.reset", cx),
            on_reset,
        )
        .on_open_change(on_open_change);
        if self.config_open {
            popover = popover.sections(self.config_sections(&theme, cx));
        }

        let header = analyzer_header(
            format!("{}-header", self.id),
            readout.clone(),
            format!("{}-readout", self.id),
            None,
            popover.into_any_element(),
            &theme,
            cx,
        );

        let data = self.paint_data(window.rem_size());
        let canvas = PlotCanvas::new(format!("{}-canvas", self.id), move |painter| {
            render::paint(painter, &data, &palette);
        })
        .bg(palette.bg)
        .a11y_label(readout);

        div()
            .id(self.id.clone())
            .test_support()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.bg)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(canvas))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl OscilloscopeView {
    /// Advance one analysis step without a vsync frame; returns whether more frames are needed.
    pub fn step_for_test(&mut self, cx: &mut Context<Self>) -> bool {
        self.step_dt_for_test(1.0 / 60.0, cx)
    }

    pub fn step_dt_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        let keep_animating = self.animation_step(dt_secs.clamp(MIN_TICK_SECS, MAX_TICK_SECS));
        self.last_tick = Instant::now();
        cx.notify();
        keep_animating
    }

    pub fn trails_for_test(&self) -> &[rv_audio::analysis::OscilloscopeFrame] {
        self.analyzer.trails()
    }

    pub fn latest_correlation(&self) -> f32 {
        self.analyzer.latest_correlation()
    }

    pub fn state_snapshot(&self, _cx: &App) -> OscilloscopeState {
        self.state.clone()
    }
}
