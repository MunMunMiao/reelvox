//! The oscilloscope tab: a real-time audio tap, the analyser, and the `⚙` configuration popover.

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, IntoElement, Render, SharedString, Subscription, Window, div};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, OscilloscopeAnalyzer, TrailLevel, TriggerMode, channel_labels,
    extract_channel_frames,
};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::{
    RealtimeTapDriver, SettingsRows, analyzer_header, meter_palette_swatch, schedule_realtime_frame,
};
use rv_ui_kit::components::{BlockSettingsSection, PlotCanvas};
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
    driver: RealtimeTapDriver,
    last_channels: usize,
    last_sample_rate: u32,
    analyzer: OscilloscopeAnalyzer,
    config_open: bool,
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
        let driver = RealtimeTapDriver::new(tab_id.clone(), &host, cx);
        let subscription =
            RealtimeTapDriver::subscribe(&host, cx, |view: &mut Self| &mut view.driver);
        Self {
            id: format!("oscilloscope-{tab_id}").into(),
            tab_id,
            host,
            state: state.sanitized(),
            driver,
            last_channels: 0,
            last_sample_rate: SAMPLE_RATE_FALLBACK,
            analyzer: OscilloscopeAnalyzer::new(),
            config_open: false,
            _events: subscription,
        }
    }

    fn animation_step(&mut self, dt_secs: f32) -> bool {
        let moving = self.tick(dt_secs);
        self.driver.step_animation(moving)
    }

    fn effective_sample_rate(&self) -> u32 {
        if self.driver.snapshot.sample_rate > 0 {
            self.driver.snapshot.sample_rate
        } else {
            self.last_sample_rate
        }
    }

    fn display_channels(&self) -> usize {
        if self.driver.snapshot.channels > 0 {
            self.driver.snapshot.channels
        } else if !self.analyzer.trails().is_empty() {
            self.last_channels
        } else {
            0
        }
    }

    /// Drain the tap, rebuild the lanes and feed the analyser. Returns whether another frame is
    /// needed (the signal is active or trails are still damping smoothly to rest).
    fn tick(&mut self, dt_secs: f32) -> bool {
        if !self.driver.is_visible() {
            return false;
        }
        let sample_rate = self.effective_sample_rate();
        let window_frames =
            (u64::from(sample_rate) * u64::from(self.state.time_window_ms) / 1_000) as usize;
        let max_frames = window_frames
            .saturating_mul(2)
            .clamp(MIN_SNAPSHOT_FRAMES, MAX_SNAPSHOT_FRAMES);
        self.driver.read_snapshot(self.state.tap_point, max_frames);
        if self.driver.snapshot.channels > 0 {
            self.last_channels = self.driver.snapshot.channels;
        }
        if self.driver.snapshot.sample_rate > 0 {
            self.last_sample_rate = self.driver.snapshot.sample_rate;
        }
        let active = self.driver.snapshot.is_signal_active();
        if active {
            if self.driver.last_seen_seq != Some(self.driver.snapshot.seq) {
                self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
                let channels = self.driver.snapshot.channels;
                let mode = self.effective_channel_mode();
                extract_channel_frames(
                    &self.driver.snapshot.samples,
                    channels,
                    mode,
                    &mut self.driver.lanes,
                );
                if self.state.view_mode == ScopeViewMode::XyVector && channels <= 1 {
                    // A mono source has no Lissajous plane: duplicate it so the plot stays finite.
                    let mono = self.driver.lanes.first().cloned().unwrap_or_default();
                    self.driver.lanes.clear();
                    self.driver.lanes.push(mono.clone());
                    self.driver.lanes.push(mono);
                }
                self.analyzer.update(
                    &self.driver.lanes,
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
            self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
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

    fn config_sections(&self, theme: &MonoTheme, cx: &Context<Self>) -> Vec<BlockSettingsSection> {
        let rows = SettingsRows::new(&self.host, cx);
        let opt = |suffix: &str| self.option_id(suffix);
        let display_section = rows
            .section("oscilloscope.config.sectionDisplay")
            .row(rows.drill_swatched(
                (self.select_id("palette"), "palette"),
                "oscilloscope.config.palette",
                &PALETTE_OPTIONS,
                self.state.palette,
                opt,
                |c| meter_palette_swatch(c, theme),
                |v, c, cx| v.edit(cx, |s| s.palette = c),
            ))
            .row(rows.segmented_table(
                self.select_id("view"),
                "oscilloscope.config.viewMode",
                &VIEW_OPTIONS,
                self.state.view_mode,
                opt,
                |v, m, cx| v.edit(cx, |s| s.view_mode = m),
            ))
            .row(rows.segmented_table(
                self.select_id("width"),
                "oscilloscope.config.lineWidth",
                &WIDTH_OPTIONS,
                self.state.line_width,
                opt,
                |v, w, cx| v.edit(cx, |s| s.line_width = w),
            ))
            .row(rows.segmented_table(
                self.select_id("trail"),
                "oscilloscope.config.trail",
                &TRAIL_OPTIONS,
                self.state.trail,
                opt,
                |v, t, cx| v.edit(cx, |s| s.trail = t),
            ))
            .row(rows.switch(
                self.option_id("grid"),
                "oscilloscope.config.showGrid",
                self.state.show_grid,
                |v, checked, cx| v.edit(cx, |s| s.show_grid = checked),
            ));

        let capture_section = rows
            .section("oscilloscope.config.sectionCapture")
            .row(rows.segmented_table(
                self.select_id("tap"),
                "oscilloscope.config.tapPoint",
                &TAP_OPTIONS,
                self.state.tap_point,
                opt,
                |v, t, cx| v.edit(cx, |s| s.tap_point = t),
            ))
            .row(rows.drill_table(
                (self.select_id("channel"), "channel"),
                "oscilloscope.config.channelMode",
                &CHANNEL_OPTIONS,
                self.state.channel_mode,
                opt,
                |v, m, cx| v.edit(cx, |s| s.channel_mode = m),
            ))
            .row(rows.drill_table(
                (self.select_id("trigger"), "trigger"),
                "oscilloscope.config.trigger",
                &TRIGGER_OPTIONS,
                self.state.trigger,
                opt,
                |v, t, cx| v.edit(cx, |s| s.trigger = t),
            ))
            .row(rows.drill(
                (self.select_id("time"), "time"),
                "oscilloscope.config.timeWindow",
                &TIME_WINDOWS_MS,
                self.state.time_window_ms,
                |ms| (self.option_id(&format!("time-{ms}")), format!("{ms} ms")),
                |v, ms, cx| v.edit(cx, |s| s.time_window_ms = ms),
            ))
            .row(rows.segmented_inline(
                self.select_id("gain"),
                "oscilloscope.config.verticalGain",
                &VERTICAL_GAINS,
                self.state.vertical_gain,
                |g| (self.option_id(&format!("gain-{g}")), format!("{g}×")),
                |v, g, cx| v.edit(cx, |s| s.vertical_gain = g),
            ));

        vec![display_section, capture_section]
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut OscilloscopeState)) {
        mutate(&mut self.state);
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
        let dt = self.driver.take_dt().clamp(MIN_TICK_SECS, MAX_TICK_SECS);
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);
        let theme = self.host.services().theme(cx);
        let palette = theme.meter_palette(self.state.palette);
        let readout = self.readout(cx);
        let rows = SettingsRows::new(&self.host, cx);
        let mut popover = rows
            .popover(
                (
                    format!("{}-config-popover", self.id),
                    format!("{}-config-btn", self.id),
                ),
                ("oscilloscope.config.open", "oscilloscope.config.title"),
                self.config_open,
                theme,
                |view, open, cx| {
                    view.config_open = open;
                    cx.notify();
                },
            )
            .reset(
                format!("{}-reset", self.id),
                rows.t("oscilloscope.config.reset"),
                rows.action(|view, cx| view.reset_to_defaults(cx)),
            );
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
        self.driver.reset_tick();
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
