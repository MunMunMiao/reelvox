//! The spectrum tab: live tap reads, header readout, `⚙` configuration and canvas paint.

use rv_ui_kit::components::MonoSwitch;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, WeakEntity, Window, div, px,
};
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, FreqScale, SpectrumAnalyzer, SpectrumPeakMode, SpectrumSlope,
    WindowKind, extract_channel_frames, freq_to_note,
};
use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::realtime::{
    StartupPump, analyzer_config_popover, analyzer_header, config_row, schedule_realtime_frame,
};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::{
    MonoButton, MonoButtonSize, PlotCanvas, PlotPoint, compact_select_end,
};
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics};

use crate::render::{self, PaintData};
use crate::state::{SpectrumDisplayMode, SpectrumState};

/// Real-time state owned by one mounted spectrum tab.
pub struct SpectrumView {
    tab_id: SharedString,
    id: SharedString,
    host: PluginHost,
    state: SpectrumState,
    tap: AudioTap,
    _lease: AudioTapLease,
    snapshot: AudioTapSnapshot,
    channel_frames: Vec<Vec<f32>>,
    analyzer: SpectrumAnalyzer,
    last_tick: Instant,
    hover_point: Option<PlotPoint>,
    plot_size: Rc<Cell<(f32, f32)>>,
    config_open: bool,
    startup_pump: StartupPump,
    _events: Subscription,
}

impl std::fmt::Debug for SpectrumView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SpectrumView")
            .field("tab_id", &self.tab_id)
            .field("state", &self.state)
            .field("config_open", &self.config_open)
            .finish_non_exhaustive()
    }
}

impl SpectrumView {
    pub(crate) fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state = host.state::<SpectrumState>(cx).sanitized();
        let tap = host.services().app(cx).transport().audio_tap();
        let lease = tap.subscribe();
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            if matches!(event, HostEvent::PlayerChanged { .. }) {
                view.last_tick = Instant::now();
                view.startup_pump.arm();
                cx.notify();
            }
        });
        Self {
            id: format!("spectrum-{tab_id}").into(),
            tab_id,
            host,
            state,
            tap,
            _lease: lease,
            snapshot: AudioTapSnapshot::default(),
            channel_frames: Vec::new(),
            analyzer: SpectrumAnalyzer::new(2048),
            last_tick: Instant::now(),
            hover_point: None,
            plot_size: Rc::new(Cell::new((0.0, 0.0))),
            config_open: false,
            startup_pump: StartupPump::new(),
            _events: subscription,
        }
    }

    /// One analysis tick: drain the tap, split channels, run the FFT and return whether the
    /// analyser still has motion worth another frame.
    fn tick(&mut self, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.0, 0.25);
        let max_frames = usize::from(self.state.fft_size).max(2);
        self.tap
            .read_snapshot(self.state.tap_point, max_frames, &mut self.snapshot);
        let active = self.snapshot.signal_active && !self.snapshot.samples.is_empty();
        if self.snapshot.channels == 0 {
            self.channel_frames.clear();
        } else {
            extract_channel_frames(
                &self.snapshot.samples,
                self.snapshot.channels,
                self.state.channel_mode,
                &mut self.channel_frames,
            );
        }
        self.analyzer.update(
            &self.channel_frames,
            self.sample_rate(),
            active,
            dt,
            self.state.analyzer_config(),
        );
        self.startup_pump.step(!self.analyzer.is_settled(active))
    }

    fn sample_rate(&self) -> u32 {
        if self.snapshot.sample_rate == 0 {
            48_000
        } else {
            self.snapshot.sample_rate
        }
    }

    fn edit(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut SpectrumState)) {
        let mut state = self.state.clone();
        mutate(&mut state);
        self.state = state.sanitized();
        self.analyzer.reset_peaks();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        self.state = SpectrumState::default();
        self.analyzer.reset_peaks();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn set_hover(&mut self, point: Option<PlotPoint>, cx: &mut Context<Self>) {
        if self.hover_point != point {
            self.hover_point = point;
            cx.notify();
        }
    }

    fn summary(&self, cx: &App) -> String {
        let scale = self.host.t(scale_parts(self.state.freq_scale).0, cx);
        format!(
            "{} · {} · FFT {}",
            self.state.band_count, scale, self.state.fft_size
        )
    }

    fn readout(&self, cx: &App) -> String {
        self.hover_point
            .and_then(|point| self.cursor_readout(point))
            .unwrap_or_else(|| self.summary(cx))
    }

    fn cursor_readout(&self, point: PlotPoint) -> Option<String> {
        let (width, height) = self.plot_size.get();
        let plot = render::plot_rect(width, height, self.state.show_grid);
        if point.x < plot.x || point.x > plot.right() || point.y < plot.y || point.y > plot.bottom()
        {
            return None;
        }
        let norm = ((point.x - plot.x) / plot.w).clamp(0.0, 1.0);
        let frequency =
            SpectrumAnalyzer::bin_norm_to_freq(norm, self.sample_rate(), self.state.freq_scale);
        let bands = usize::from(self.state.band_count).max(1);
        let band = ((norm * bands as f32) as usize).min(bands - 1);
        let level = self
            .analyzer
            .series()
            .iter()
            .filter_map(|series| series.levels.get(band))
            .copied()
            .fold(0.0f32, f32::max);
        let db = self.state.range_db as f32 * (level - 1.0);
        let frequency_text = if frequency >= 1_000.0 {
            format!("{:.2} kHz", frequency / 1_000.0)
        } else {
            format!("{frequency:.1} Hz")
        };
        let note = freq_to_note(frequency)
            .map(|note| format!(" · {note}"))
            .unwrap_or_default();
        Some(format!("{frequency_text}{note} · {db:.1} dB"))
    }

    fn paint_data(&self, palette: MeterPalette, idle_hint: String) -> PaintData {
        PaintData {
            series: self
                .analyzer
                .series()
                .iter()
                .map(|series| (series.levels.clone(), series.caps.clone()))
                .collect(),
            display_mode: self.state.display_mode,
            bands: usize::from(self.state.band_count),
            freq_scale: self.state.freq_scale,
            range_db: self.state.range_db,
            show_grid: self.state.show_grid,
            peak_hold: self.state.peak_hold != SpectrumPeakMode::Off,
            palette,
            hover: self.hover_point,
            active: self.snapshot.signal_active && !self.snapshot.samples.is_empty(),
            sample_rate: self.sample_rate(),
            idle_hint,
        }
    }

    fn config_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let view = cx.entity().downgrade();
        let theme = self.host.services().theme(cx);
        let tab = self.tab_id.as_ref();
        let mut rows = Vec::new();

        let palette = [
            MeterPaletteChoice::Monochrome,
            MeterPaletteChoice::Classic,
            MeterPaletteChoice::DarkScope,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = palette_parts(value);
            choice(
                format!("spectrum-{tab}-opt-palette-{slug}"),
                self.host.t(key, cx),
                value,
                self.state.palette,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-palette"),
            self.host.t(palette_parts(self.state.palette).0, cx),
            palette,
            |this, value, cx| this.edit(cx, move |state| state.palette = value),
            self.host.t("spectrum.config.palette", cx),
            theme,
            cx,
        ));

        let tap_point = [TapPoint::PreFader, TapPoint::PostFader]
            .into_iter()
            .map(|value| {
                let (key, slug) = tap_parts(value);
                choice(
                    format!("spectrum-{tab}-opt-tap-{slug}"),
                    self.host.t(key, cx),
                    value,
                    self.state.tap_point,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-tap"),
            self.host.t(tap_parts(self.state.tap_point).0, cx),
            tap_point,
            |this, value, cx| this.edit(cx, move |state| state.tap_point = value),
            self.host.t("spectrum.config.tap", cx),
            theme,
            cx,
        ));

        let display = [
            SpectrumDisplayMode::Bars,
            SpectrumDisplayMode::Curve,
            SpectrumDisplayMode::SegmentedLed,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = display_parts(value);
            choice(
                format!("spectrum-{tab}-opt-mode-{slug}"),
                self.host.t(key, cx),
                value,
                self.state.display_mode,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-mode"),
            self.host.t(display_parts(self.state.display_mode).0, cx),
            display,
            |this, value, cx| this.edit(cx, move |state| state.display_mode = value),
            self.host.t("spectrum.config.display", cx),
            theme,
            cx,
        ));

        let bands = crate::state::BAND_CHOICES
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrum-{tab}-opt-bands-{value}"),
                    value.to_string(),
                    value,
                    self.state.band_count,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-bands"),
            self.state.band_count.to_string(),
            bands,
            |this, value, cx| this.edit(cx, move |state| state.band_count = value),
            self.host.t("spectrum.config.bands", cx),
            theme,
            cx,
        ));

        let channels = [
            ChannelMode::MonoMix,
            ChannelMode::StereoLr,
            ChannelMode::MidSide,
            ChannelMode::All,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = channel_parts(value);
            choice(
                format!("spectrum-{tab}-opt-channels-{slug}"),
                self.host.t(key, cx),
                value,
                self.state.channel_mode,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-channels"),
            self.host.t(channel_parts(self.state.channel_mode).0, cx),
            channels,
            |this, value, cx| this.edit(cx, move |state| state.channel_mode = value),
            self.host.t("spectrum.config.channels", cx),
            theme,
            cx,
        ));

        let scales = [FreqScale::Log, FreqScale::Linear]
            .into_iter()
            .map(|value| {
                let (key, slug) = scale_parts(value);
                choice(
                    format!("spectrum-{tab}-opt-scale-{slug}"),
                    self.host.t(key, cx),
                    value,
                    self.state.freq_scale,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-scale"),
            self.host.t(scale_parts(self.state.freq_scale).0, cx),
            scales,
            |this, value, cx| this.edit(cx, move |state| state.freq_scale = value),
            self.host.t("spectrum.config.scale", cx),
            theme,
            cx,
        ));

        let fft = crate::state::FFT_CHOICES
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrum-{tab}-opt-fft-{value}"),
                    value.to_string(),
                    value,
                    self.state.fft_size,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-fft"),
            self.state.fft_size.to_string(),
            fft,
            |this, value, cx| this.edit(cx, move |state| state.fft_size = value),
            self.host.t("spectrum.config.fft", cx),
            theme,
            cx,
        ));

        let windows = [WindowKind::Hann, WindowKind::BlackmanHarris]
            .into_iter()
            .map(|value| {
                let (key, slug) = window_parts(value);
                choice(
                    format!("spectrum-{tab}-opt-window-{slug}"),
                    self.host.t(key, cx),
                    value,
                    self.state.window_kind,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-window"),
            self.host.t(window_parts(self.state.window_kind).0, cx),
            windows,
            |this, value, cx| this.edit(cx, move |state| state.window_kind = value),
            self.host.t("spectrum.config.window", cx),
            theme,
            cx,
        ));

        let ranges = crate::state::RANGE_CHOICES
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrum-{tab}-opt-range-{value}"),
                    format!("-{value} dB"),
                    value,
                    self.state.range_db,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-range"),
            format!("-{} dB", self.state.range_db),
            ranges,
            |this, value, cx| this.edit(cx, move |state| state.range_db = value),
            self.host.t("spectrum.config.range", cx),
            theme,
            cx,
        ));

        let slopes = [
            SpectrumSlope::Flat0,
            SpectrumSlope::Pink3,
            SpectrumSlope::Master4_5,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = slope_parts(value);
            choice(
                format!("spectrum-{tab}-opt-slope-{slug}"),
                self.host.t(key, cx),
                value,
                self.state.slope,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-slope"),
            self.host.t(slope_parts(self.state.slope).0, cx),
            slopes,
            |this, value, cx| this.edit(cx, move |state| state.slope = value),
            self.host.t("spectrum.config.slope", cx),
            theme,
            cx,
        ));

        let smoothing = [FalloffSpeed::Fast, FalloffSpeed::Medium, FalloffSpeed::Slow]
            .into_iter()
            .map(|value| {
                let (key, slug) = smoothing_parts(value);
                choice(
                    format!("spectrum-{tab}-opt-smoothing-{slug}"),
                    self.host.t(key, cx),
                    value,
                    self.state.smoothing,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-smoothing"),
            self.host.t(smoothing_parts(self.state.smoothing).0, cx),
            smoothing,
            |this, value, cx| this.edit(cx, move |state| state.smoothing = value),
            self.host.t("spectrum.config.smoothing", cx),
            theme,
            cx,
        ));

        let peaks = [
            SpectrumPeakMode::Off,
            SpectrumPeakMode::Decay,
            SpectrumPeakMode::Infinite,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = peak_parts(value);
            choice(
                format!("spectrum-{tab}-opt-peak-{slug}"),
                self.host.t(key, cx),
                value,
                self.state.peak_hold,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrum-{tab}-peak"),
            self.host.t(peak_parts(self.state.peak_hold).0, cx),
            peaks,
            |this, value, cx| this.edit(cx, move |state| state.peak_hold = value),
            self.host.t("spectrum.config.peak", cx),
            theme,
            cx,
        ));

        let grid_label = self.host.t("spectrum.config.grid", cx);
        let grid_view = view;
        let grid = MonoSwitch::new(
            SharedString::from(format!("spectrum-{tab}-toggle-grid")),
            theme,
        )
        .small()
        .checked(self.state.show_grid)
        .accessibility_label(SharedString::from(grid_label.clone()))
        .on_change(move |checked, _, cx| {
            let checked = *checked;
            let _ = grid_view.update(cx, |this, cx| {
                this.edit(cx, move |state| state.show_grid = checked);
            });
        });
        rows.push(config_row(grid_label, grid, &theme, cx));

        rows
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        self.last_tick = Instant::now();
        let keep = self.tick(dt_secs);
        cx.notify();
        keep
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn peak_band_index(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        let mut best_level = 0.0f32;
        for series in self.analyzer.series() {
            for (band, level) in series.levels.iter().enumerate() {
                if *level > best_level {
                    best_level = *level;
                    best = Some(band);
                }
            }
        }
        if best_level > 0.002 { best } else { None }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn state_snapshot(&self, _cx: &App) -> SpectrumState {
        self.state.clone()
    }
}

impl Render for SpectrumView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let palette = theme.meter_palette(self.state.palette);

        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        let keep_animating = self.tick(dt);
        schedule_realtime_frame(keep_animating, window);

        let readout = self.readout(cx);
        let view = cx.entity().downgrade();

        let toggle_view = view.clone();
        let toggle = move |_: &mut Window, cx: &mut App| {
            let _ = toggle_view.update(cx, |this, cx| {
                this.config_open = !this.config_open;
                cx.notify();
            });
        };
        let header = analyzer_header(
            format!("spectrum-{}-header", self.tab_id),
            readout.clone(),
            format!("spectrum-{}-readout", self.tab_id),
            None,
            format!("spectrum-{}-config-btn", self.tab_id),
            self.host.t("spectrum.config.title", cx),
            self.config_open,
            toggle,
            &theme,
            cx,
        );

        let data = self.paint_data(palette, self.host.t("spectrum.idle", cx));
        let plot_size = Rc::clone(&self.plot_size);
        let hover_view = view.clone();
        let canvas = PlotCanvas::new(format!("spectrum-{}-canvas", self.tab_id), move |painter| {
            plot_size.set(painter.size());
            render::paint(painter, &data);
        })
        .bg(palette.bg)
        .a11y_label(SharedString::from(readout))
        .on_hover(move |point, _, cx| {
            let _ = hover_view.update(cx, |this, cx| this.set_hover(point, cx));
        });

        let mut root = div()
            .id(self.id.clone())
            .test_support()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(theme.bg_panel)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .relative()
                    .child(canvas),
            );

        if self.config_open {
            let rows = self.config_rows(cx);
            let reset_view = view.clone();
            let close_view = view;
            let popover = analyzer_config_popover(
                format!("spectrum-{}-config-popover", self.tab_id),
                self.host.t("spectrum.config.title", cx),
                format!("spectrum-{}-reset", self.tab_id),
                self.host.t("spectrum.config.reset", cx),
                move |_, cx| {
                    let _ = reset_view.update(cx, |this, cx| this.reset_defaults(cx));
                },
                move |_, cx| {
                    let _ = close_view.update(cx, |this, cx| {
                        this.config_open = false;
                        cx.notify();
                    });
                },
                rows,
                &theme,
                cx,
            );
            root = root.child(popover);
        }

        root
    }
}

fn select_row<T, F>(
    view: WeakEntity<SpectrumView>,
    trigger_id: String,
    current_label: String,
    options: Vec<(String, String, T, bool)>,
    on_select: F,
    label: String,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement
where
    T: Copy + 'static,
    F: Fn(&mut SpectrumView, T, &mut Context<SpectrumView>) + 'static,
{
    let trigger = MonoButton::new(SharedString::from(trigger_id), current_label)
        .size(MonoButtonSize::Xs)
        .build(&theme, cx);
    let control = compact_select_end(trigger, options, theme, move |value, cx| {
        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
    });
    config_row(label, control, &theme, cx)
}

fn choice<T: Copy + PartialEq>(
    id: String,
    label: String,
    value: T,
    current: T,
) -> (String, String, T, bool) {
    (id, label, value, value == current)
}

fn palette_parts(value: MeterPaletteChoice) -> (&'static str, &'static str) {
    match value {
        MeterPaletteChoice::Monochrome => ("spectrum.palette.monochrome", "monochrome"),
        MeterPaletteChoice::Classic => ("spectrum.palette.classic", "classic"),
        MeterPaletteChoice::DarkScope => ("spectrum.palette.darkScope", "darkScope"),
    }
}

fn tap_parts(value: TapPoint) -> (&'static str, &'static str) {
    match value {
        TapPoint::PreFader => ("spectrum.tap.preFader", "preFader"),
        TapPoint::PostFader => ("spectrum.tap.postFader", "postFader"),
    }
}

fn display_parts(value: SpectrumDisplayMode) -> (&'static str, &'static str) {
    match value {
        SpectrumDisplayMode::Bars => ("spectrum.display.bars", "bars"),
        SpectrumDisplayMode::Curve => ("spectrum.display.curve", "curve"),
        SpectrumDisplayMode::SegmentedLed => ("spectrum.display.segmentedLed", "segmentedLed"),
    }
}

fn channel_parts(value: ChannelMode) -> (&'static str, &'static str) {
    match value {
        ChannelMode::MonoMix => ("spectrum.channel.monoMix", "monoMix"),
        ChannelMode::StereoLr => ("spectrum.channel.stereoLr", "stereoLr"),
        ChannelMode::MidSide => ("spectrum.channel.midSide", "midSide"),
        ChannelMode::All => ("spectrum.channel.all", "all"),
    }
}

fn scale_parts(value: FreqScale) -> (&'static str, &'static str) {
    match value {
        FreqScale::Log => ("spectrum.scale.log", "log"),
        FreqScale::Linear => ("spectrum.scale.linear", "linear"),
    }
}

fn window_parts(value: WindowKind) -> (&'static str, &'static str) {
    match value {
        WindowKind::Hann | WindowKind::Hamming => ("spectrum.window.hann", "hann"),
        WindowKind::BlackmanHarris => ("spectrum.window.blackmanHarris", "blackmanHarris"),
    }
}

fn slope_parts(value: SpectrumSlope) -> (&'static str, &'static str) {
    match value {
        SpectrumSlope::Flat0 => ("spectrum.slope.flat", "flat"),
        SpectrumSlope::Pink3 => ("spectrum.slope.pink", "pink"),
        SpectrumSlope::Master4_5 => ("spectrum.slope.master", "master"),
    }
}

fn smoothing_parts(value: FalloffSpeed) -> (&'static str, &'static str) {
    match value {
        FalloffSpeed::Fast => ("spectrum.smoothing.fast", "fast"),
        FalloffSpeed::Medium => ("spectrum.smoothing.medium", "medium"),
        FalloffSpeed::Slow => ("spectrum.smoothing.slow", "slow"),
    }
}

fn peak_parts(value: SpectrumPeakMode) -> (&'static str, &'static str) {
    match value {
        SpectrumPeakMode::Off => ("spectrum.peak.off", "off"),
        SpectrumPeakMode::Decay => ("spectrum.peak.decay", "decay"),
        SpectrumPeakMode::Infinite => ("spectrum.peak.infinite", "infinite"),
    }
}
