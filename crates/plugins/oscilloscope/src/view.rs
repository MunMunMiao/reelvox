//! The oscilloscope tab: a real-time audio tap, the analyser, and the `•••` cascading menu.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, IntoElement, Render, SharedString, Subscription, WeakEntity, Window, div,
};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, OscilloscopeAnalyzer, TriggerMode, channel_labels, extract_channel_frames,
};
use rv_components::{
    OverflowMenuButton, PaneFooter, PaneHeader, PaneHeaderDensity, PlotCanvas, StatusDot,
    StatusDotSize,
};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::{
    AnalyzerMenuBuilder, RealtimeTapDriver, meter_palette_stops, schedule_realtime_frame,
};
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics, mono_font_family};

use crate::render::{self, ScopeData};
use crate::state::{OscilloscopeState, ScopeViewMode, TIME_WINDOWS_MS, VERTICAL_GAINS};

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

const TRIGGER_OPTIONS: [(TriggerMode, &str, &str); 2] = [
    (
        TriggerMode::Rising,
        "trigger-rising",
        "oscilloscope.trigger.rising",
    ),
    (
        TriggerMode::FreeRun,
        "trigger-freerun",
        "oscilloscope.trigger.free",
    ),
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
    _events: Subscription,
}

rv_core::impl_debug_non_exhaustive!(OscilloscopeView, tab_id, state);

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

    fn commit(&mut self, cx: &mut Context<Self>) {
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn edit(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut OscilloscopeState)) {
        mutate(&mut self.state);
        self.commit(cx);
    }

    fn overflow_menu(
        &self,
        theme: MonoTheme,
        view: WeakEntity<Self>,
        cx: &Context<Self>,
    ) -> OverflowMenuButton {
        let host = self.host.clone();
        let trigger_id = format!("{}-config-btn", self.id);
        let label = self.host.t("oscilloscope.config.open", cx);
        OverflowMenuButton::new(trigger_id, label, theme, move |menu, _, cx| {
            let Some(entity) = view.upgrade() else {
                return menu;
            };
            let (tab, state) = {
                let this = entity.read(cx);
                (this.tab_id.to_string(), this.state.clone())
            };
            let builder = AnalyzerMenuBuilder::new(&host, view.clone(), cx);
            let menu_theme = builder.theme();
            let opt = {
                let tab = tab.clone();
                move |suffix: &str| format!("oscilloscope-{tab}-opt-{suffix}")
            };
            let time_tab = tab.clone();
            let gain_tab = tab.clone();

            menu.submenu(builder.choice_submenu(
                "oscilloscope.config.timeWindow",
                &TIME_WINDOWS_MS,
                state.time_window_ms,
                move |ms| {
                    (
                        format!("oscilloscope-{time_tab}-opt-time-{ms}"),
                        format!("{ms} ms"),
                    )
                },
                |v, ms, cx| v.edit(cx, |s| s.time_window_ms = ms),
            ))
            .submenu(builder.choice_table_submenu(
                "oscilloscope.config.trigger",
                &TRIGGER_OPTIONS,
                state.trigger,
                opt.clone(),
                |v, t, cx| v.edit(cx, |s| s.trigger = t),
            ))
            .submenu(builder.choice_table_submenu(
                "oscilloscope.config.viewMode",
                &VIEW_OPTIONS,
                state.view_mode,
                opt.clone(),
                |v, m, cx| v.edit(cx, |s| s.view_mode = m),
            ))
            .submenu(builder.choice_submenu(
                "oscilloscope.config.verticalGain",
                &VERTICAL_GAINS,
                state.vertical_gain,
                move |g| {
                    (
                        format!("oscilloscope-{gain_tab}-opt-gain-{g}"),
                        format!("{g}×"),
                    )
                },
                |v, g, cx| v.edit(cx, |s| s.vertical_gain = g),
            ))
            .submenu(builder.choice_table_submenu(
                "oscilloscope.config.tapPoint",
                &TAP_OPTIONS,
                state.tap_point,
                opt.clone(),
                |v, t, cx| v.edit(cx, |s| s.tap_point = t),
            ))
            .submenu(builder.swatched_table_submenu(
                "oscilloscope.config.palette",
                &PALETTE_OPTIONS,
                state.palette,
                opt,
                move |choice| meter_palette_stops(choice, &menu_theme),
                |v, c, cx| v.edit(cx, |s| s.palette = c),
            ))
        })
    }
    fn footer_summary(&self, cx: &App) -> SharedString {
        let trigger_key = TRIGGER_OPTIONS
            .iter()
            .find(|(t, _, _)| *t == self.state.trigger)
            .map_or("oscilloscope.trigger.rising", |(_, _, k)| k);
        SharedString::from(format!(
            "{} ms · {}× · {}",
            self.state.time_window_ms,
            self.state.vertical_gain,
            self.host.t(trigger_key, cx),
        ))
    }
}

impl Render for OscilloscopeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = self.driver.take_dt().clamp(MIN_TICK_SECS, MAX_TICK_SECS);
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);
        let theme = self.host.services().theme(cx);
        let palette = darkroom_meter_palette(self.state.palette, theme);
        let readout = SharedString::from(self.readout(cx));
        let signal_active = self.driver.snapshot.is_signal_active();
        let status_color = if signal_active { theme.ok } else { theme.fg_3 };
        let overflow = self.overflow_menu(theme, cx.weak_entity(), cx);

        let header = PaneHeader::new(format!("{}-header", self.id), theme)
            .density(PaneHeaderDensity::Compact)
            .leading(
                StatusDot::new(format!("{}-status-dot", self.id), status_color)
                    .size(StatusDotSize::Sm),
            )
            .leading(
                div()
                    .id(format!("{}-readout", self.id))
                    .test_support()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(mono_font_family(cx))
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .text_start(cx)
                    .test_text(readout.clone())
                    .child(readout.clone()),
            )
            .trailing(overflow);

        let footer_text = self.footer_summary(cx);
        let footer = PaneFooter::new(format!("{}-footer", self.id), theme).leading(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(mono_font_family(cx))
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_3)
                .text_start(cx)
                .test_text(footer_text.clone())
                .child(footer_text),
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
            .child(footer)
    }
}

fn darkroom_meter_palette(choice: MeterPaletteChoice, theme: MonoTheme) -> MeterPalette {
    let mut dark = theme.meter_palette(MeterPaletteChoice::DarkScope);
    dark.bg = theme.brand_tile_bg;
    match choice {
        MeterPaletteChoice::DarkScope => dark,
        MeterPaletteChoice::Monochrome => MeterPalette {
            bg: theme.brand_tile_bg,
            track: dark.track,
            grid: dark.grid,
            axis: dark.axis,
            label: dark.label,
            level_low: theme.viewer_fg.opacity(0.74),
            level_mid: theme.accent,
            level_warn: dark.level_warn,
            level_clip: dark.level_clip,
            rms_marker: theme.viewer_fg,
            peak_cap: theme.accent,
            series: [
                theme.accent,
                theme.viewer_fg.opacity(0.85),
                dark.series[1],
                dark.series[0],
                dark.series[3],
                dark.series[5],
            ],
        },
        MeterPaletteChoice::Classic => {
            let classic = theme.meter_palette(MeterPaletteChoice::Classic);
            MeterPalette {
                bg: theme.brand_tile_bg,
                track: dark.track,
                grid: dark.grid,
                axis: dark.axis,
                label: dark.label,
                rms_marker: dark.rms_marker,
                peak_cap: dark.peak_cap,
                ..classic
            }
        }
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

    pub fn reset_to_defaults_for_test(&mut self, cx: &mut Context<Self>) {
        self.state = OscilloscopeState::default();
        self.analyzer.clear();
        self.commit(cx);
    }
}
