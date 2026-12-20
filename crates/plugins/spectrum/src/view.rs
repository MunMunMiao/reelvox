//! The spectrum tab: live tap reads, header readout, `•••` cascading menu, and canvas paint.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, IntoElement, ParentElement, Render, SharedString, Styled, Subscription,
    WeakEntity, Window, div,
};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    FalloffSpeed, FreqScale, LatchResetMode, SpectrumAnalyzer, SpectrumPeakMode,
    extract_channel_frames, freq_to_note,
};
use rv_components::{
    OverflowMenuButton, PaneFooter, PaneHeader, PaneHeaderDensity, PlotCanvas, PlotPoint,
    StatusDot, StatusDotSize,
};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::{
    AnalyzerMenuBuilder, RealtimeTapDriver, meter_palette_stops, schedule_realtime_frame,
};
use rv_ui_kit::theme::{MeterPalette, MonoTheme, metrics, mono_font_family};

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
    _events: Subscription,
}

rv_core::impl_debug_non_exhaustive!(SpectrumView, tab_id, state);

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

    fn overflow_menu(
        &self,
        theme: MonoTheme,
        view: WeakEntity<Self>,
        cx: &Context<Self>,
    ) -> OverflowMenuButton {
        let host = self.host.clone();
        let trigger_id = format!("spectrum-{}-config-btn", self.tab_id);
        let label = self.host.t("spectrum.config.title", cx);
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
            let opt = |group: &'static str| {
                let tab = tab.clone();
                move |slug: &str| format!("spectrum-{tab}-opt-{group}-{slug}")
            };
            let fft_tab = tab.clone();

            menu.item(builder.action_item(
                format!("spectrum-{tab}-reset-peaks"),
                "spectrum.menu.resetPeaks",
                None,
                false,
                |v, _, cx| v.reset_peaks(cx),
            ))
            .separator()
            .submenu(builder.choice_table_submenu(
                "spectrum.config.display",
                DISPLAY_ENTRIES,
                state.display_mode,
                opt("mode"),
                |v, m, cx| v.edit(cx, |s| s.display_mode = m),
            ))
            .submenu(builder.choice_submenu(
                "spectrum.config.fft",
                &crate::state::FFT_CHOICES,
                state.fft_size,
                move |n| (format!("spectrum-{fft_tab}-opt-fft-{n}"), n.to_string()),
                |v, n, cx| v.edit(cx, |s| s.fft_size = n),
            ))
            .submenu(builder.choice_table_submenu(
                "spectrum.config.smoothing",
                SMOOTHING_ENTRIES,
                state.smoothing,
                opt("smoothing"),
                |v, sm, cx| v.edit(cx, |s| s.smoothing = sm),
            ))
            .submenu(builder.choice_table_submenu(
                "spectrum.config.tap",
                TAP_ENTRIES,
                state.tap_point,
                opt("tap"),
                |v, t, cx| v.edit(cx, |s| s.tap_point = t),
            ))
            .item(builder.toggle(
                format!("spectrum-{tab}-toggle-peak"),
                "spectrum.config.peak",
                state.peak_hold != SpectrumPeakMode::Off,
                |v, checked, cx| {
                    v.edit(cx, |s| {
                        s.peak_hold = if checked {
                            SpectrumPeakMode::Decay
                        } else {
                            SpectrumPeakMode::Off
                        };
                    });
                },
            ))
            .item(builder.toggle(
                format!("spectrum-{tab}-toggle-grid"),
                "spectrum.config.grid",
                state.show_grid,
                |v, checked, cx| v.edit(cx, |s| s.show_grid = checked),
            ))
            .submenu(builder.swatched_table_submenu(
                "spectrum.config.palette",
                PALETTE_ENTRIES,
                state.palette,
                opt("palette"),
                move |choice| meter_palette_stops(choice, &menu_theme),
                |v, c, cx| v.edit(cx, |s| s.palette = c),
            ))
        })
    }

    fn footer_summary(&self, cx: &App) -> SharedString {
        let display_key = DISPLAY_ENTRIES
            .iter()
            .find(|(v, _, _)| *v == self.state.display_mode)
            .map_or("spectrum.display.bars", |(_, _, k)| k);
        SharedString::from(format!(
            "{} · -{} dB · FFT {}",
            self.host.t(display_key, cx),
            self.state.range_db,
            self.state.fft_size,
        ))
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
        render::is_idle(&self.paint_data(darkroom_meter_palette(self.state.palette, theme)))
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn reset_defaults_for_test(&mut self, cx: &mut Context<Self>) {
        self.state = SpectrumState::default();
        self.analyzer.reset_peaks();
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }
}

impl Render for SpectrumView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.host.services().theme(cx);
        let palette = darkroom_meter_palette(self.state.palette, theme);

        let dt = self.driver.take_dt();
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);

        let readout = SharedString::from(self.readout(cx));
        let signal_active = self.driver.snapshot.is_signal_active();
        let status_color = if signal_active { theme.ok } else { theme.fg_3 };
        let view = cx.entity().downgrade();
        let overflow = self.overflow_menu(theme, view.clone(), cx);
        let header = PaneHeader::new(format!("spectrum-{}-header", self.tab_id), theme)
            .density(PaneHeaderDensity::Compact)
            .leading(
                StatusDot::new(format!("spectrum-{}-status-dot", self.tab_id), status_color)
                    .size(StatusDotSize::Sm),
            )
            .leading(
                div()
                    .id(format!("spectrum-{}-readout", self.tab_id))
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
        let footer = PaneFooter::new(format!("spectrum-{}-footer", self.tab_id), theme).leading(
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
        .a11y_label(readout)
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
            .child(div().flex_1().min_h_0().min_w_0().relative().child(canvas))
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
        SpectrumDisplayMode::FilledArea,
        "filledArea",
        "spectrum.display.filledArea",
    ),
];
const SCALE_ENTRIES: &[(FreqScale, &str, &str)] = &[
    (FreqScale::Log, "log", "spectrum.scale.log"),
    (FreqScale::Linear, "linear", "spectrum.scale.linear"),
];
const SMOOTHING_ENTRIES: &[(FalloffSpeed, &str, &str)] = &[
    (FalloffSpeed::Fast, "fast", "spectrum.smoothing.fast"),
    (FalloffSpeed::Medium, "medium", "spectrum.smoothing.medium"),
    (FalloffSpeed::Slow, "slow", "spectrum.smoothing.slow"),
];
