//! The oscilloscope tab: a real-time audio tap, the analyser, and the `⚙` configuration popover.

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, Render, SharedString, Subscription, Window, div,
};
use rv_audio::analysis::{
    ChannelMode, OscilloscopeAnalyzer, TrailLevel, TriggerMode, channel_labels,
    extract_channel_frames,
};
use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::realtime::{
    StartupPump, analyzer_config_popover, analyzer_header, config_row, schedule_realtime_frame,
};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, PlotCanvas, compact_select_end};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::render::{self, ScopeData};
use crate::state::{
    OscilloscopeState, ScopeLineWidth, ScopeViewMode, TIME_WINDOWS_MS, VERTICAL_GAINS,
};

const SAMPLE_RATE_FALLBACK: u32 = 48_000;
const MIN_SNAPSHOT_FRAMES: usize = 1_024;
const MAX_SNAPSHOT_FRAMES: usize = 16_384;
/// Points per trace; plenty for a 2× HiDPI pane and cheap to redraw.
const MAX_SCOPE_POINTS: usize = 1_024;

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
    _lease: AudioTapLease,
    snapshot: AudioTapSnapshot,
    lanes: Vec<Vec<f32>>,
    analyzer: OscilloscopeAnalyzer,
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
        let lease = tap.subscribe();
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            if matches!(event, HostEvent::PlayerChanged { .. }) {
                view.startup_pump.arm();
                cx.notify();
            }
        });
        Self {
            id: format!("oscilloscope-{tab_id}").into(),
            tab_id,
            host,
            state: state.sanitized(),
            tap,
            _lease: lease,
            snapshot: AudioTapSnapshot::default(),
            lanes: Vec::new(),
            analyzer: OscilloscopeAnalyzer::new(),
            config_open: false,
            startup_pump: StartupPump::new(),
            _events: subscription,
        }
    }

    /// Drain the tap, rebuild the lanes and feed the analyser. Returns whether another frame is
    /// needed (the signal is still active).
    fn tick(&mut self) -> bool {
        let sample_rate = if self.snapshot.sample_rate > 0 {
            self.snapshot.sample_rate
        } else {
            SAMPLE_RATE_FALLBACK
        };
        let window_frames =
            (u64::from(sample_rate) * u64::from(self.state.time_window_ms) / 1_000) as usize;
        let max_frames = window_frames
            .saturating_mul(2)
            .clamp(MIN_SNAPSHOT_FRAMES, MAX_SNAPSHOT_FRAMES);
        self.tap
            .read_snapshot(self.state.tap_point, max_frames, &mut self.snapshot);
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
        let active = self.snapshot.signal_active;
        self.analyzer.update(
            &self.lanes,
            sample_rate,
            self.state.time_window_ms,
            self.state.trigger,
            self.state.trail,
            MAX_SCOPE_POINTS,
            active,
        );
        self.startup_pump.step(!self.analyzer.is_settled(active))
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
        if self.state.view_mode == ScopeViewMode::XyVector {
            if self.snapshot.channels <= 1 {
                format!("{mode} · 1ch")
            } else {
                format!("{mode} · {:+.2}", self.analyzer.latest_correlation())
            }
        } else {
            let lanes = channel_labels(self.snapshot.channels, self.state.channel_mode).len();
            format!("{mode} · {}ms · {lanes}ch", self.state.time_window_ms)
        }
    }

    fn paint_data(&self, cx: &App) -> ScopeData {
        ScopeData {
            trails: self.analyzer.trails().to_vec().into(),
            labels: channel_labels(self.snapshot.channels, self.effective_channel_mode()),
            view_mode: self.state.view_mode,
            gain: f32::from(self.state.vertical_gain),
            line_width: self.state.line_width.pixels(),
            show_grid: self.state.show_grid,
            active: self.snapshot.signal_active,
            correlation: self.analyzer.latest_correlation(),
            time_window_ms: self.state.time_window_ms,
            idle: SharedString::from(self.host.t("oscilloscope.idle", cx)),
        }
    }

    fn option_id(&self, suffix: &str) -> String {
        format!("oscilloscope-{}-opt-{suffix}", self.tab_id)
    }

    fn select_id(&self, key: &str) -> String {
        format!("oscilloscope-{}-sel-{key}", self.tab_id)
    }

    fn options<T: Copy + PartialEq>(
        &self,
        entries: &[(T, &'static str, &'static str)],
        current: T,
        cx: &App,
    ) -> Vec<(String, String, T, bool)> {
        entries
            .iter()
            .map(|(value, id, key)| {
                (
                    self.option_id(id),
                    self.host.t(key, cx),
                    *value,
                    *value == current,
                )
            })
            .collect()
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

    fn select<T: Copy + 'static>(
        &mut self,
        key: &str,
        current_label: String,
        options: Vec<(String, String, T, bool)>,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let pane = cx.entity().downgrade();
        compact_select_end(
            MonoButton::new(SharedString::from(self.select_id(key)), current_label)
                .size(MonoButtonSize::Xs)
                .build(theme, cx),
            options,
            *theme,
            move |value, cx| {
                let _ = pane.update(cx, |view, cx| apply(view, value, cx));
            },
        )
        .into_any_element()
    }

    fn choice_row<T: Copy + PartialEq + 'static>(
        &mut self,
        label_key: &'static str,
        trigger: &str,
        entries: &[(T, &'static str, &'static str)],
        current: T,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let label = self.host.t(label_key, cx);
        let current_label = self.current_label(entries, current, cx);
        let options = self.options(entries, current, cx);
        let control = self.select(trigger, current_label, options, theme, cx, apply);
        config_row(label, control, theme, cx)
    }

    fn time_row(&mut self, theme: &MonoTheme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.state.time_window_ms;
        let options = TIME_WINDOWS_MS
            .iter()
            .map(|ms| {
                (
                    self.option_id(&format!("time-{ms}")),
                    format!("{ms} ms"),
                    *ms,
                    *ms == current,
                )
            })
            .collect();
        let control = self.select(
            "time",
            format!("{current} ms"),
            options,
            theme,
            cx,
            |view, ms, cx| view.set_time_window(ms, cx),
        );
        let label = self.host.t("oscilloscope.config.timeWindow", cx);
        config_row(label, control, theme, cx)
    }

    fn gain_row(&mut self, theme: &MonoTheme, cx: &mut Context<Self>) -> AnyElement {
        let current = self.state.vertical_gain;
        let options = VERTICAL_GAINS
            .iter()
            .map(|gain| {
                (
                    self.option_id(&format!("gain-{gain}")),
                    format!("{gain}×"),
                    *gain,
                    *gain == current,
                )
            })
            .collect();
        let control = self.select(
            "gain",
            format!("{current}×"),
            options,
            theme,
            cx,
            |view, gain, cx| view.set_vertical_gain(gain, cx),
        );
        let label = self.host.t("oscilloscope.config.verticalGain", cx);
        config_row(label, control, theme, cx)
    }

    fn grid_row(&self, theme: &MonoTheme, cx: &mut Context<Self>) -> AnyElement {
        let pane = cx.entity().downgrade();
        let label = self.host.t("oscilloscope.config.showGrid", cx);
        let checkbox = MonoSwitch::new(SharedString::from(self.option_id("grid")), *theme)
            .small()
            .checked(self.state.show_grid)
            .accessibility_label(label.clone())
            .cursor_pointer()
            .on_change(move |checked, _, cx| {
                let _ = pane.update(cx, |view, cx| view.set_show_grid(*checked, cx));
            });
        config_row(label, checkbox, theme, cx)
    }

    fn config_rows(&mut self, theme: &MonoTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let palette = self.state.palette;
        let tap_point = self.state.tap_point;
        let view_mode = self.state.view_mode;
        let channel_mode = self.state.channel_mode;
        let trigger = self.state.trigger;
        let line_width = self.state.line_width;
        let trail = self.state.trail;
        vec![
            self.choice_row(
                "oscilloscope.config.palette",
                "palette",
                &PALETTE_OPTIONS,
                palette,
                theme,
                cx,
                |view, palette, cx| view.set_palette(palette, cx),
            ),
            self.choice_row(
                "oscilloscope.config.tapPoint",
                "tap",
                &TAP_OPTIONS,
                tap_point,
                theme,
                cx,
                |view, tap_point, cx| view.set_tap_point(tap_point, cx),
            ),
            self.choice_row(
                "oscilloscope.config.viewMode",
                "view",
                &VIEW_OPTIONS,
                view_mode,
                theme,
                cx,
                |view, view_mode, cx| view.set_view_mode(view_mode, cx),
            ),
            self.choice_row(
                "oscilloscope.config.channelMode",
                "channel",
                &CHANNEL_OPTIONS,
                channel_mode,
                theme,
                cx,
                |view, channel_mode, cx| view.set_channel_mode(channel_mode, cx),
            ),
            self.choice_row(
                "oscilloscope.config.trigger",
                "trigger",
                &TRIGGER_OPTIONS,
                trigger,
                theme,
                cx,
                |view, trigger, cx| view.set_trigger(trigger, cx),
            ),
            self.time_row(theme, cx),
            self.gain_row(theme, cx),
            self.choice_row(
                "oscilloscope.config.lineWidth",
                "width",
                &WIDTH_OPTIONS,
                line_width,
                theme,
                cx,
                |view, line_width, cx| view.set_line_width(line_width, cx),
            ),
            self.choice_row(
                "oscilloscope.config.trail",
                "trail",
                &TRAIL_OPTIONS,
                trail,
                theme,
                cx,
                |view, trail, cx| view.set_trail(trail, cx),
            ),
            self.grid_row(theme, cx),
        ]
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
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
        schedule_realtime_frame(self.tick(), window);
        let theme = self.host.services().theme(cx);
        let palette = theme.meter_palette(self.state.palette);
        let readout = self.readout(cx);
        let pane = cx.entity().downgrade();

        let toggle = {
            let pane = pane.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = pane.update(cx, |view, cx| {
                    view.config_open = !view.config_open;
                    cx.notify();
                });
            }
        };
        let header = analyzer_header(
            format!("{}-header", self.id),
            readout.clone(),
            format!("{}-readout", self.id),
            None,
            format!("{}-config-btn", self.id),
            self.host.t("oscilloscope.config.open", cx),
            self.config_open,
            toggle,
            &theme,
            cx,
        );

        let data = self.paint_data(cx);
        let canvas = PlotCanvas::new(format!("{}-canvas", self.id), move |painter| {
            render::paint(painter, &data, &palette);
        })
        .bg(palette.bg)
        .a11y_label(readout);

        let popover = self.config_open.then(|| {
            let title = self.host.t("oscilloscope.config.title", cx);
            let reset_label = self.host.t("oscilloscope.config.reset", cx);
            let rows = self.config_rows(&theme, cx);
            let on_reset = {
                let pane = pane.clone();
                move |_: &mut Window, cx: &mut App| {
                    let _ = pane.update(cx, |view, cx| view.reset_to_defaults(cx));
                }
            };
            let on_close = {
                let pane = pane.clone();
                move |_: &mut Window, cx: &mut App| {
                    let _ = pane.update(cx, |view, cx| {
                        view.config_open = false;
                        cx.notify();
                    });
                }
            };
            analyzer_config_popover(
                format!("{}-config-popover", self.id),
                title,
                format!("{}-reset", self.id),
                reset_label,
                on_reset,
                on_close,
                rows,
                &theme,
                cx,
            )
        });

        div()
            .id(self.id.clone())
            .test_support()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.bg_panel)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(div().flex_1().min_h_0().w_full().child(canvas))
            .when_some(popover, |this, popover| this.child(popover))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl OscilloscopeView {
    /// Advance one analysis step without a vsync frame; returns whether more frames are needed.
    pub fn step_for_test(&mut self, cx: &mut Context<Self>) -> bool {
        let keep_animating = self.tick();
        cx.notify();
        keep_animating
    }

    pub fn latest_correlation(&self) -> f32 {
        self.analyzer.latest_correlation()
    }

    pub fn state_snapshot(&self, _cx: &App) -> OscilloscopeState {
        self.state.clone()
    }
}
