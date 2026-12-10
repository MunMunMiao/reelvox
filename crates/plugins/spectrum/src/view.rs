//! The spectrum tab: live tap reads, header readout, `⚙` configuration and canvas paint.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    WeakEntity, Window, div, px,
};
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, FreqScale, LatchResetMode, SpectrumAnalyzer, SpectrumPeakMode,
    SpectrumSlope, WindowKind, extract_channel_frames, freq_to_note,
};
use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::realtime::{
    StartupPump, analyzer_header, meter_palette_swatch, schedule_realtime_frame,
};
use rv_plugin_api::{HostEvent, PluginHost, TabVisibility};
use rv_ui_kit::components::{
    BlockSettingsOption, BlockSettingsPopover, BlockSettingsRow, BlockSettingsSection,
    BlockSettingsSegment, PlotCanvas, PlotPoint,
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
    visible: bool,
    lease: Option<AudioTapLease>,
    snapshot: AudioTapSnapshot,
    last_voice_id: u64,
    last_sample_rate: u32,
    last_seen_seq: Option<u64>,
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
            id: format!("spectrum-{tab_id}").into(),
            tab_id,
            host,
            state,
            tap,
            visible,
            lease,
            snapshot: AudioTapSnapshot::default(),
            last_voice_id: 0,
            last_sample_rate: 48_000,
            last_seen_seq: None,
            channel_frames: Vec::new(),
            analyzer: SpectrumAnalyzer::new(2048),
            last_tick: Instant::now(),
            hover_point: None,
            plot_size: Rc::new(Cell::new((0.0, 0.0))),
            config_open: false,
            startup_pump,
            _events: subscription,
        }
    }

    fn animation_step(&mut self, dt_secs: f32) -> bool {
        let moving = self.tick(dt_secs);
        self.visible && (self.startup_pump.step(self.snapshot.is_signal_active()) || moving)
    }

    /// One analysis tick: drain the tap, split channels, run the FFT and return whether the
    /// analyser still has motion worth another frame.
    fn tick(&mut self, dt_secs: f32) -> bool {
        if !self.visible {
            return false;
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let max_frames = usize::from(self.state.fft_size).max(2);
        self.tap
            .read_snapshot(self.state.tap_point, max_frames, &mut self.snapshot);
        if self.snapshot.sample_rate > 0 {
            self.last_sample_rate = self.snapshot.sample_rate;
        }
        let config = self.state.analyzer_config();

        let voice_id = self.snapshot.voice_id;
        if voice_id != 0 && self.last_voice_id != voice_id {
            if self.last_voice_id != 0 && self.state.latch_reset == LatchResetMode::OnTrackChange {
                self.analyzer.release_latches();
            }
            self.last_voice_id = voice_id;
        }

        let active = self.snapshot.is_signal_active();
        if active {
            if self.last_seen_seq != Some(self.snapshot.seq) {
                self.last_seen_seq = Some(self.snapshot.seq);
                extract_channel_frames(
                    &self.snapshot.samples,
                    self.snapshot.channels,
                    self.state.channel_mode,
                    &mut self.channel_frames,
                );
                self.analyzer
                    .update(&self.channel_frames, self.sample_rate(), true, dt, config);
            } else {
                // Advance attack/release ballistics on intermediate 60/120 Hz frames without re-running FFT.
                self.analyzer
                    .update(&[], self.sample_rate(), true, dt, config);
            }
        } else {
            self.last_seen_seq = Some(self.snapshot.seq);
            self.analyzer
                .update(&[], self.sample_rate(), false, dt, config);
        }
        !self.analyzer.is_settled(active, config.peak_mode)
    }

    fn sample_rate(&self) -> u32 {
        if self.snapshot.sample_rate > 0 {
            self.snapshot.sample_rate
        } else {
            self.last_sample_rate
        }
    }

    fn edit(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut SpectrumState)) {
        let previous = self.state.clone();
        let mut state = self.state.clone();
        mutate(&mut state);
        self.state = state.sanitized();
        let dsp_changed = previous.tap_point != self.state.tap_point
            || previous.band_count != self.state.band_count
            || previous.channel_mode != self.state.channel_mode
            || previous.freq_scale != self.state.freq_scale
            || previous.fft_size != self.state.fft_size
            || previous.window_kind != self.state.window_kind
            || previous.range_db != self.state.range_db
            || previous.slope != self.state.slope
            || previous.peak_hold != self.state.peak_hold;
        if dsp_changed {
            self.analyzer.reset_peaks();
        }
        self.last_seen_seq = None;
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn reset_peaks(&mut self, cx: &mut Context<Self>) {
        self.analyzer.reset_peaks();
        cx.notify();
    }

    fn reset_defaults(&mut self, cx: &mut Context<Self>) {
        self.state = SpectrumState::default();
        self.analyzer.reset_peaks();
        self.last_seen_seq = None;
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

    fn paint_data(&self, palette: MeterPalette) -> PaintData {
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
            peak_mode: self.state.peak_hold,
            palette,
            hover: self.hover_point,
            #[cfg(any(test, feature = "test-support"))]
            active: self.snapshot.is_signal_active(),
            sample_rate: self.sample_rate(),
        }
    }

    fn config_sections(
        &self,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> Vec<BlockSettingsSection> {
        let view = cx.entity().downgrade();
        let tab = self.tab_id.as_ref();

        // Section 1: Display
        let palette_row = BlockSettingsRow::drill(
            format!("spectrum-{tab}-palette"),
            "palette",
            self.host.t("spectrum.config.palette", cx),
            self.host.t(palette_parts(self.state.palette).0, cx),
            Some(meter_palette_swatch(self.state.palette, &theme)),
            [
                MeterPaletteChoice::Monochrome,
                MeterPaletteChoice::Classic,
                MeterPaletteChoice::DarkScope,
            ]
            .into_iter()
            .map(|value| {
                let (key, slug) = palette_parts(value);
                let view = view.clone();
                BlockSettingsOption::new(
                    format!("spectrum-{tab}-opt-palette-{slug}"),
                    self.host.t(key, cx),
                    self.state.palette == value,
                    move |_, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.edit(cx, move |state| state.palette = value);
                        });
                    },
                )
                .swatch(Some(meter_palette_swatch(value, &theme)))
            })
            .collect(),
        );

        let display_choices = [
            SpectrumDisplayMode::Bars,
            SpectrumDisplayMode::Curve,
            SpectrumDisplayMode::SegmentedLed,
        ];
        let display_row = segmented_row(
            view.clone(),
            format!("spectrum-{tab}-mode"),
            self.host.t("spectrum.config.display", cx),
            &display_choices,
            self.state.display_mode,
            |v| {
                let (key, slug) = display_parts(v);
                (
                    format!("spectrum-{tab}-opt-mode-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.display_mode = value),
        );

        let bands_row = segmented_inline_row(
            view.clone(),
            format!("spectrum-{tab}-bands"),
            self.host.t("spectrum.config.bands", cx),
            &crate::state::BAND_CHOICES,
            self.state.band_count,
            |v| (format!("spectrum-{tab}-opt-bands-{v}"), v.to_string()),
            |this, value, cx| this.edit(cx, move |state| state.band_count = value),
        );

        let grid_view = view.clone();
        let grid_row = BlockSettingsRow::switch(
            format!("spectrum-{tab}-toggle-grid"),
            self.host.t("spectrum.config.grid", cx),
            self.state.show_grid,
            move |checked, _, cx| {
                let _ = grid_view.update(cx, |this, cx| {
                    this.edit(cx, move |state| state.show_grid = checked);
                });
            },
        );

        let display_section =
            BlockSettingsSection::titled(self.host.t("spectrum.config.sectionDisplay", cx))
                .row(palette_row)
                .row(display_row)
                .row(bands_row)
                .row(grid_row);

        // Section 2: Signal & Analysis
        let tap_row = segmented_row(
            view.clone(),
            format!("spectrum-{tab}-tap"),
            self.host.t("spectrum.config.tap", cx),
            &[TapPoint::PreFader, TapPoint::PostFader],
            self.state.tap_point,
            |v| {
                let (key, slug) = tap_parts(v);
                (
                    format!("spectrum-{tab}-opt-tap-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.tap_point = value),
        );

        let channels_row = drill_row(
            view.clone(),
            format!("spectrum-{tab}-channels"),
            "channels",
            self.host.t("spectrum.config.channels", cx),
            self.host.t(channel_parts(self.state.channel_mode).0, cx),
            &[
                ChannelMode::MonoMix,
                ChannelMode::StereoLr,
                ChannelMode::MidSide,
                ChannelMode::All,
            ],
            self.state.channel_mode,
            |v| {
                let (key, slug) = channel_parts(v);
                (
                    format!("spectrum-{tab}-opt-channels-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.channel_mode = value),
        );

        let scale_row = segmented_row(
            view.clone(),
            format!("spectrum-{tab}-scale"),
            self.host.t("spectrum.config.scale", cx),
            &[FreqScale::Log, FreqScale::Linear],
            self.state.freq_scale,
            |v| {
                let (key, slug) = scale_parts(v);
                (
                    format!("spectrum-{tab}-opt-scale-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.freq_scale = value),
        );

        let fft_row = segmented_inline_row(
            view.clone(),
            format!("spectrum-{tab}-fft"),
            self.host.t("spectrum.config.fft", cx),
            &crate::state::FFT_CHOICES,
            self.state.fft_size,
            |v| (format!("spectrum-{tab}-opt-fft-{v}"), v.to_string()),
            |this, value, cx| this.edit(cx, move |state| state.fft_size = value),
        );

        let window_row = drill_row(
            view.clone(),
            format!("spectrum-{tab}-window"),
            "window",
            self.host.t("spectrum.config.window", cx),
            self.host.t(window_parts(self.state.window_kind).0, cx),
            &[WindowKind::Hann, WindowKind::BlackmanHarris],
            self.state.window_kind,
            |v| {
                let (key, slug) = window_parts(v);
                (
                    format!("spectrum-{tab}-opt-window-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.window_kind = value),
        );

        let range_row = segmented_inline_row(
            view.clone(),
            format!("spectrum-{tab}-range"),
            self.host.t("spectrum.config.range", cx),
            &crate::state::RANGE_CHOICES,
            self.state.range_db,
            |v| (format!("spectrum-{tab}-opt-range-{v}"), format!("-{v}")),
            |this, value, cx| this.edit(cx, move |state| state.range_db = value),
        );

        let slope_row = drill_row(
            view.clone(),
            format!("spectrum-{tab}-slope"),
            "slope",
            self.host.t("spectrum.config.slope", cx),
            self.host.t(slope_parts(self.state.slope).0, cx),
            &[
                SpectrumSlope::Flat0,
                SpectrumSlope::Pink3,
                SpectrumSlope::Master4_5,
            ],
            self.state.slope,
            |v| {
                let (key, slug) = slope_parts(v);
                (
                    format!("spectrum-{tab}-opt-slope-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.slope = value),
        );

        let analysis_section =
            BlockSettingsSection::titled(self.host.t("spectrum.config.sectionAnalysis", cx))
                .row(tap_row)
                .row(channels_row)
                .row(scale_row)
                .row(fft_row)
                .row(window_row)
                .row(range_row)
                .row(slope_row);

        // Section 3: Ballistics
        let smoothing_row = segmented_row(
            view.clone(),
            format!("spectrum-{tab}-smoothing"),
            self.host.t("spectrum.config.smoothing", cx),
            &[FalloffSpeed::Fast, FalloffSpeed::Medium, FalloffSpeed::Slow],
            self.state.smoothing,
            |v| {
                let (key, slug) = smoothing_parts(v);
                (
                    format!("spectrum-{tab}-opt-smoothing-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.smoothing = value),
        );

        let peak_row = drill_row(
            view.clone(),
            format!("spectrum-{tab}-peak"),
            "peak",
            self.host.t("spectrum.config.peak", cx),
            self.host.t(peak_parts(self.state.peak_hold).0, cx),
            &[
                SpectrumPeakMode::Off,
                SpectrumPeakMode::Decay,
                SpectrumPeakMode::Infinite,
            ],
            self.state.peak_hold,
            |v| {
                let (key, slug) = peak_parts(v);
                (
                    format!("spectrum-{tab}-opt-peak-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.peak_hold = value),
        );

        let latch_row = drill_row(
            view,
            format!("spectrum-{tab}-latchreset"),
            "latchreset",
            self.host.t("spectrum.config.latchReset", cx),
            self.host.t(latch_reset_parts(self.state.latch_reset).0, cx),
            &[LatchResetMode::OnTrackChange, LatchResetMode::Manual],
            self.state.latch_reset,
            |v| {
                let (key, slug) = latch_reset_parts(v);
                (
                    format!("spectrum-{tab}-opt-latchreset-{slug}"),
                    self.host.t(key, cx),
                )
            },
            |this, value, cx| this.edit(cx, move |state| state.latch_reset = value),
        );

        let ballistics_section =
            BlockSettingsSection::titled(self.host.t("spectrum.config.sectionBallistics", cx))
                .row(smoothing_row)
                .row(peak_row)
                .row(latch_row);

        vec![display_section, analysis_section, ballistics_section]
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        self.last_tick = Instant::now();
        let keep = self.animation_step(dt_secs);
        cx.notify();
        keep
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn peak_caps_for_test(&self) -> f32 {
        self.analyzer
            .series()
            .iter()
            .flat_map(|series| &series.caps)
            .copied()
            .fold(0.0, f32::max)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn is_idle_for_test(&self, cx: &App) -> bool {
        let theme = self.host.services().theme(cx);
        render::is_idle(&self.paint_data(theme.meter_palette(self.state.palette)))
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
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);

        let readout = self.readout(cx);
        let view = cx.entity().downgrade();

        let title = self.host.t("spectrum.config.title", cx);
        let reset_label = self.host.t("spectrum.config.reset", cx);
        let back_label = self.host.t("shell.blockSettings.back", cx);
        let reset_view = view.clone();
        let toggle_view = view.clone();
        let mut popover = BlockSettingsPopover::new(
            format!("spectrum-{}-config-popover", self.tab_id),
            format!("spectrum-{}-config-btn", self.tab_id),
            title.clone(),
            title,
            theme,
        )
        .open(self.config_open)
        .back_label(back_label)
        .reset(
            format!("spectrum-{}-reset", self.tab_id),
            reset_label,
            move |_, cx| {
                let _ = reset_view.update(cx, |this, cx| this.reset_defaults(cx));
            },
        )
        .on_open_change(move |open, _, cx| {
            let _ = toggle_view.update(cx, |this, cx| {
                this.config_open = open;
                cx.notify();
            });
        });
        if self.config_open {
            popover = popover.sections(self.config_sections(theme, cx));
        }
        let header = analyzer_header(
            format!("spectrum-{}-header", self.tab_id),
            readout.clone(),
            format!("spectrum-{}-readout", self.tab_id),
            None,
            popover.into_any_element(),
            &theme,
            cx,
        );

        let data = self.paint_data(palette);
        let plot_size = Rc::clone(&self.plot_size);
        let hover_view = view.clone();
        let click_view = view;
        let rem_size = window.rem_size();
        let canvas = PlotCanvas::new(format!("spectrum-{}-canvas", self.tab_id), move |painter| {
            plot_size.set(painter.size());
            render::paint(painter, &data, rem_size);
        })
        .bg(palette.bg)
        .a11y_label(SharedString::from(readout))
        .on_hover(move |point, _, cx| {
            let _ = hover_view.update(cx, |this, cx| this.set_hover(point, cx));
        })
        .on_click(move |_, cx| {
            let _ = click_view.update(cx, |this, cx| this.reset_peaks(cx));
        });

        div()
            .id(self.id.clone())
            .test_support()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(theme.bg)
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
            )
    }
}

fn segmented_row<T, F>(
    view: WeakEntity<SpectrumView>,
    id: String,
    label: String,
    choices: &[T],
    current: T,
    describe: impl Fn(T) -> (String, String),
    on_select: F,
) -> BlockSettingsRow
where
    T: Copy + PartialEq + 'static,
    F: Fn(&mut SpectrumView, T, &mut Context<SpectrumView>) + 'static,
{
    segmented_row_inner(
        view, id, label, choices, current, false, describe, on_select,
    )
}

fn segmented_inline_row<T, F>(
    view: WeakEntity<SpectrumView>,
    id: String,
    label: String,
    choices: &[T],
    current: T,
    describe: impl Fn(T) -> (String, String),
    on_select: F,
) -> BlockSettingsRow
where
    T: Copy + PartialEq + 'static,
    F: Fn(&mut SpectrumView, T, &mut Context<SpectrumView>) + 'static,
{
    segmented_row_inner(view, id, label, choices, current, true, describe, on_select)
}

fn segmented_row_inner<T, F>(
    view: WeakEntity<SpectrumView>,
    id: String,
    label: String,
    choices: &[T],
    current: T,
    inline: bool,
    describe: impl Fn(T) -> (String, String),
    on_select: F,
) -> BlockSettingsRow
where
    T: Copy + PartialEq + 'static,
    F: Fn(&mut SpectrumView, T, &mut Context<SpectrumView>) + 'static,
{
    let values: Vec<T> = choices.to_vec();
    let selected_index = values.iter().position(|v| *v == current).unwrap_or(0);
    let segments = values
        .iter()
        .copied()
        .map(|value| {
            let (seg_id, seg_label) = describe(value);
            BlockSettingsSegment::new(seg_id, seg_label)
        })
        .collect();
    let on_select = move |ix: usize, _: &mut Window, cx: &mut App| {
        if let Some(&value) = values.get(ix) {
            let _ = view.update(cx, |this, cx| on_select(this, value, cx));
        }
    };
    if inline {
        BlockSettingsRow::segmented_inline(id, label, segments, selected_index, on_select)
    } else {
        BlockSettingsRow::segmented(id, label, segments, selected_index, on_select)
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "drill helper mirrors exact stable ids and localized option descriptions"
)]
fn drill_row<T, F>(
    view: WeakEntity<SpectrumView>,
    trigger_id: String,
    subpage_key: &'static str,
    label: String,
    current_label: String,
    choices: &[T],
    current: T,
    describe: impl Fn(T) -> (String, String),
    on_select: F,
) -> BlockSettingsRow
where
    T: Copy + PartialEq + 'static,
    F: Fn(&mut SpectrumView, T, &mut Context<SpectrumView>) + 'static,
{
    let on_select = Rc::new(on_select);
    let options = choices
        .iter()
        .copied()
        .map(|value| {
            let (opt_id, opt_label) = describe(value);
            let view = view.clone();
            let on_select = Rc::clone(&on_select);
            BlockSettingsOption::new(opt_id, opt_label, value == current, move |_, cx| {
                let _ = view.update(cx, |this, cx| on_select(this, value, cx));
            })
        })
        .collect();
    BlockSettingsRow::drill(trigger_id, subpage_key, label, current_label, None, options)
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

fn latch_reset_parts(value: LatchResetMode) -> (&'static str, &'static str) {
    match value {
        LatchResetMode::OnTrackChange => ("spectrum.latchReset.onTrackChange", "onTrackChange"),
        LatchResetMode::Manual => ("spectrum.latchReset.manual", "manual"),
    }
}
