//! The spectrum tab: live tap reads, header readout, `⚙` configuration and canvas paint.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Window,
    div, px,
};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, FreqScale, LatchResetMode, SpectrumAnalyzer, SpectrumPeakMode,
    SpectrumSlope, WindowKind, extract_channel_frames, freq_to_note,
};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::{
    RealtimeTapDriver, SettingsRows, analyzer_header, meter_palette_swatch, schedule_realtime_frame,
};
use rv_ui_kit::components::{BlockSettingsSection, PlotCanvas, PlotPoint};
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics};

use crate::render::{self, PaintData};
use crate::state::{SpectrumDisplayMode, SpectrumState};

/// Real-time state owned by one mounted spectrum tab.
pub struct SpectrumView {
    tab_id: SharedString,
    id: SharedString,
    host: PluginHost,
    state: SpectrumState,
    driver: RealtimeTapDriver,
    last_voice_id: u64,
    last_sample_rate: u32,
    analyzer: SpectrumAnalyzer,
    hover_point: Option<PlotPoint>,
    plot_size: Rc<Cell<(f32, f32)>>,
    config_open: bool,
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
        let driver = RealtimeTapDriver::new(tab_id.clone(), &host, cx);
        let subscription =
            RealtimeTapDriver::subscribe(&host, cx, |view: &mut Self| &mut view.driver);
        Self {
            id: format!("spectrum-{tab_id}").into(),
            tab_id,
            host,
            state,
            driver,
            last_voice_id: 0,
            last_sample_rate: 48_000,
            analyzer: SpectrumAnalyzer::new(2048),
            hover_point: None,
            plot_size: Rc::new(Cell::new((0.0, 0.0))),
            config_open: false,
            _events: subscription,
        }
    }

    fn animation_step(&mut self, dt_secs: f32) -> bool {
        let moving = self.tick(dt_secs);
        self.driver.step_animation(moving)
    }

    /// One analysis tick: drain the tap, split channels, run the FFT and return whether the
    /// analyser still has motion worth another frame.
    fn tick(&mut self, dt_secs: f32) -> bool {
        if !self.driver.is_visible() {
            return false;
        }
        let dt = dt_secs.clamp(0.0, 0.25);
        let max_frames = usize::from(self.state.fft_size).max(2);
        self.driver.read_snapshot(self.state.tap_point, max_frames);
        if self.driver.snapshot.sample_rate > 0 {
            self.last_sample_rate = self.driver.snapshot.sample_rate;
        }
        let config = self.state.analyzer_config();

        let voice_id = self.driver.snapshot.voice_id;
        if voice_id != 0 && self.last_voice_id != voice_id {
            if self.last_voice_id != 0 && self.state.latch_reset == LatchResetMode::OnTrackChange {
                self.analyzer.release_latches();
            }
            self.last_voice_id = voice_id;
        }

        let active = self.driver.snapshot.is_signal_active();
        if active {
            if self.driver.last_seen_seq != Some(self.driver.snapshot.seq) {
                self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
                extract_channel_frames(
                    &self.driver.snapshot.samples,
                    self.driver.snapshot.channels,
                    self.state.channel_mode,
                    &mut self.driver.lanes,
                );
                self.analyzer
                    .update(&self.driver.lanes, self.sample_rate(), true, dt, config);
            } else {
                // Advance attack/release ballistics on intermediate 60/120 Hz frames without re-running FFT.
                self.analyzer
                    .update(&[], self.sample_rate(), true, dt, config);
            }
        } else {
            self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
            self.analyzer
                .update(&[], self.sample_rate(), false, dt, config);
        }
        !self.analyzer.is_settled(active, config.peak_mode)
    }

    fn sample_rate(&self) -> u32 {
        if self.driver.snapshot.sample_rate > 0 {
            self.driver.snapshot.sample_rate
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
        self.driver.invalidate_seq();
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
        self.driver.invalidate_seq();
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
        let scale_key = SCALE_ENTRIES
            .iter()
            .find(|(v, _, _)| *v == self.state.freq_scale)
            .map_or("spectrum.scale.log", |(_, _, key)| key);
        format!(
            "{} · {} · FFT {}",
            self.state.band_count,
            self.host.t(scale_key, cx),
            self.state.fft_size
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
            active: self.driver.snapshot.is_signal_active(),
            sample_rate: self.sample_rate(),
        }
    }

    fn config_sections(&self, theme: MonoTheme, cx: &Context<Self>) -> Vec<BlockSettingsSection> {
        let tab = self.tab_id.as_ref();
        let rows = SettingsRows::new(&self.host, cx);
        let id = |group: &str| format!("spectrum-{tab}-{group}");
        let opt =
            |group: &'static str| move |slug: &str| format!("spectrum-{tab}-opt-{group}-{slug}");

        let display_section = rows
            .section("spectrum.config.sectionDisplay")
            .row(rows.drill_swatched(
                (id("palette"), "palette"),
                "spectrum.config.palette",
                PALETTE_ENTRIES,
                self.state.palette,
                opt("palette"),
                |c| meter_palette_swatch(c, &theme),
                |v, c, cx| v.edit(cx, |s| s.palette = c),
            ))
            .row(rows.segmented_table(
                id("mode"),
                "spectrum.config.display",
                DISPLAY_ENTRIES,
                self.state.display_mode,
                opt("mode"),
                |v, m, cx| v.edit(cx, |s| s.display_mode = m),
            ))
            .row(rows.segmented_inline(
                id("bands"),
                "spectrum.config.bands",
                &crate::state::BAND_CHOICES,
                self.state.band_count,
                |b| (format!("spectrum-{tab}-opt-bands-{b}"), b.to_string()),
                |v, b, cx| v.edit(cx, |s| s.band_count = b),
            ))
            .row(rows.switch(
                format!("spectrum-{tab}-toggle-grid"),
                "spectrum.config.grid",
                self.state.show_grid,
                |v, checked, cx| v.edit(cx, |s| s.show_grid = checked),
            ));

        let analysis_section = rows
            .section("spectrum.config.sectionAnalysis")
            .row(rows.segmented_table(
                id("tap"),
                "spectrum.config.tap",
                TAP_ENTRIES,
                self.state.tap_point,
                opt("tap"),
                |v, t, cx| v.edit(cx, |s| s.tap_point = t),
            ))
            .row(rows.drill_table(
                (id("channels"), "channels"),
                "spectrum.config.channels",
                CHANNEL_ENTRIES,
                self.state.channel_mode,
                opt("channels"),
                |v, m, cx| v.edit(cx, |s| s.channel_mode = m),
            ))
            .row(rows.segmented_table(
                id("scale"),
                "spectrum.config.scale",
                SCALE_ENTRIES,
                self.state.freq_scale,
                opt("scale"),
                |v, sc, cx| v.edit(cx, |s| s.freq_scale = sc),
            ))
            .row(rows.segmented_inline(
                id("fft"),
                "spectrum.config.fft",
                &crate::state::FFT_CHOICES,
                self.state.fft_size,
                |n| (format!("spectrum-{tab}-opt-fft-{n}"), n.to_string()),
                |v, n, cx| v.edit(cx, |s| s.fft_size = n),
            ))
            .row(rows.drill_table(
                (id("window"), "window"),
                "spectrum.config.window",
                WINDOW_ENTRIES,
                self.state.window_kind,
                opt("window"),
                |v, w, cx| v.edit(cx, |s| s.window_kind = w),
            ))
            .row(rows.segmented_inline(
                id("range"),
                "spectrum.config.range",
                &crate::state::RANGE_CHOICES,
                self.state.range_db,
                |r| (format!("spectrum-{tab}-opt-range-{r}"), format!("-{r}")),
                |v, r, cx| v.edit(cx, |s| s.range_db = r),
            ))
            .row(rows.drill_table(
                (id("slope"), "slope"),
                "spectrum.config.slope",
                SLOPE_ENTRIES,
                self.state.slope,
                opt("slope"),
                |v, sl, cx| v.edit(cx, |s| s.slope = sl),
            ));

        let ballistics_section = rows
            .section("spectrum.config.sectionBallistics")
            .row(rows.segmented_table(
                id("smoothing"),
                "spectrum.config.smoothing",
                SMOOTHING_ENTRIES,
                self.state.smoothing,
                opt("smoothing"),
                |v, sm, cx| v.edit(cx, |s| s.smoothing = sm),
            ))
            .row(rows.drill_table(
                (id("peak"), "peak"),
                "spectrum.config.peak",
                PEAK_ENTRIES,
                self.state.peak_hold,
                opt("peak"),
                |v, p, cx| v.edit(cx, |s| s.peak_hold = p),
            ))
            .row(rows.drill_table(
                (id("latchreset"), "latchreset"),
                "spectrum.config.latchReset",
                LATCH_RESET_ENTRIES,
                self.state.latch_reset,
                opt("latchreset"),
                |v, l, cx| v.edit(cx, |s| s.latch_reset = l),
            ));

        vec![display_section, analysis_section, ballistics_section]
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        self.driver.reset_tick();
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

        let dt = self.driver.take_dt();
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);

        let readout = self.readout(cx);
        let view = cx.entity().downgrade();
        let rows = SettingsRows::new(&self.host, cx);
        let mut popover = rows
            .popover(
                (
                    format!("spectrum-{}-config-popover", self.tab_id),
                    format!("spectrum-{}-config-btn", self.tab_id),
                ),
                ("spectrum.config.title", "spectrum.config.title"),
                self.config_open,
                theme,
                |this, open, cx| {
                    this.config_open = open;
                    cx.notify();
                },
            )
            .reset(
                format!("spectrum-{}-reset", self.tab_id),
                rows.t("spectrum.config.reset"),
                rows.action(|this, cx| this.reset_defaults(cx)),
            );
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

const PALETTE_ENTRIES: &[(MeterPaletteChoice, &str, &str)] = &[
    (
        MeterPaletteChoice::Monochrome,
        "monochrome",
        "spectrum.palette.monochrome",
    ),
    (
        MeterPaletteChoice::Classic,
        "classic",
        "spectrum.palette.classic",
    ),
    (
        MeterPaletteChoice::DarkScope,
        "darkScope",
        "spectrum.palette.darkScope",
    ),
];
const TAP_ENTRIES: &[(TapPoint, &str, &str)] = &[
    (TapPoint::PreFader, "preFader", "spectrum.tap.preFader"),
    (TapPoint::PostFader, "postFader", "spectrum.tap.postFader"),
];
const DISPLAY_ENTRIES: &[(SpectrumDisplayMode, &str, &str)] = &[
    (SpectrumDisplayMode::Bars, "bars", "spectrum.display.bars"),
    (
        SpectrumDisplayMode::Curve,
        "curve",
        "spectrum.display.curve",
    ),
    (
        SpectrumDisplayMode::SegmentedLed,
        "segmentedLed",
        "spectrum.display.segmentedLed",
    ),
];
const CHANNEL_ENTRIES: &[(ChannelMode, &str, &str)] = &[
    (ChannelMode::MonoMix, "monoMix", "spectrum.channel.monoMix"),
    (
        ChannelMode::StereoLr,
        "stereoLr",
        "spectrum.channel.stereoLr",
    ),
    (ChannelMode::MidSide, "midSide", "spectrum.channel.midSide"),
    (ChannelMode::All, "all", "spectrum.channel.all"),
];
const SCALE_ENTRIES: &[(FreqScale, &str, &str)] = &[
    (FreqScale::Log, "log", "spectrum.scale.log"),
    (FreqScale::Linear, "linear", "spectrum.scale.linear"),
];
const WINDOW_ENTRIES: &[(WindowKind, &str, &str)] = &[
    (WindowKind::Hann, "hann", "spectrum.window.hann"),
    (
        WindowKind::BlackmanHarris,
        "blackmanHarris",
        "spectrum.window.blackmanHarris",
    ),
];
const SLOPE_ENTRIES: &[(SpectrumSlope, &str, &str)] = &[
    (SpectrumSlope::Flat0, "flat", "spectrum.slope.flat"),
    (SpectrumSlope::Pink3, "pink", "spectrum.slope.pink"),
    (SpectrumSlope::Master4_5, "master", "spectrum.slope.master"),
];
const SMOOTHING_ENTRIES: &[(FalloffSpeed, &str, &str)] = &[
    (FalloffSpeed::Fast, "fast", "spectrum.smoothing.fast"),
    (FalloffSpeed::Medium, "medium", "spectrum.smoothing.medium"),
    (FalloffSpeed::Slow, "slow", "spectrum.smoothing.slow"),
];
const PEAK_ENTRIES: &[(SpectrumPeakMode, &str, &str)] = &[
    (SpectrumPeakMode::Off, "off", "spectrum.peak.off"),
    (SpectrumPeakMode::Decay, "decay", "spectrum.peak.decay"),
    (
        SpectrumPeakMode::Infinite,
        "infinite",
        "spectrum.peak.infinite",
    ),
];
const LATCH_RESET_ENTRIES: &[(LatchResetMode, &str, &str)] = &[
    (
        LatchResetMode::OnTrackChange,
        "onTrackChange",
        "spectrum.latchReset.onTrackChange",
    ),
    (
        LatchResetMode::Manual,
        "manual",
        "spectrum.latchReset.manual",
    ),
];
