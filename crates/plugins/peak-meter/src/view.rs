//! The peak-meter pane: live tap reads, ballistics, header readout, and the `•••` cascading menu.

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt, TestTextExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{Context, IntoElement, Render, SharedString, Subscription, WeakEntity, Window, div};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, LatchResetMode, PeakHoldMode, PeakMeterEngine, channel_labels,
    extract_channel_frames,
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

use crate::render::{MeterFrame, paint_meter};
use crate::state::{MeterBarStyle, MeterOrientation, PeakMeterState};

/// Frames copied out of the shared tap window per tick (~11 ms at 44.1/48 kHz so peaks never smear).
const SNAPSHOT_FRAMES: usize = 512;
/// Lanes shown before the device reports its channel count.
const DEFAULT_CHANNELS: usize = 2;
/// Hard cap on lanes so an exotic device layout cannot crowd the pane.
const MAX_LANES: usize = 16;
/// Shortest tick: preserves accurate 120–240 Hz frame deltas without freezing ballistics.
const MIN_TICK_SECS: f32 = 1.0 / 240.0;
/// Longest tick: a stalled UI must not drop the meter instantly.
const MAX_TICK_SECS: f32 = 0.1;

/// One mounted peak-meter tab.
pub struct PeakMeterView {
    tab_id: SharedString,
    host: PluginHost,
    state: PeakMeterState,
    driver: RealtimeTapDriver,
    last_voice_id: u64,
    last_channels: usize,
    engine: PeakMeterEngine,
    _events: Subscription,
}

rv_core::impl_debug_non_exhaustive!(PeakMeterView, tab_id, state);

impl PeakMeterView {
    pub(crate) fn new(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: PeakMeterState = host.state(cx);
        let driver = RealtimeTapDriver::new(tab_id.clone(), &host, cx);
        let subscription =
            RealtimeTapDriver::subscribe(&host, cx, |view: &mut Self| &mut view.driver);
        Self {
            tab_id,
            host,
            state,
            driver,
            last_voice_id: 0,
            last_channels: 0,
            engine: PeakMeterEngine::new(DEFAULT_CHANNELS),
            _events: subscription,
        }
    }

    fn device_channels(&self) -> usize {
        if self.driver.snapshot.channels > 0 {
            self.driver.snapshot.channels
        } else if self.last_channels > 0 {
            self.last_channels
        } else {
            DEFAULT_CHANNELS
        }
    }

    fn lane_labels(&self) -> Vec<&'static str> {
        let mut labels = channel_labels(self.device_channels(), self.state.channel_mode);
        labels.truncate(MAX_LANES);
        labels
    }

    fn animation_step(&mut self, dt_secs: f32) -> bool {
        let moving = self.advance(dt_secs);
        self.driver.step_animation(moving)
    }

    /// Read one tap snapshot, re-extract the lanes, and run the ballistics for `dt_secs`.
    /// Returns whether the meter still has motion and should keep requesting frames.
    fn advance(&mut self, dt_secs: f32) -> bool {
        if !self.driver.is_visible() {
            return false;
        }
        self.driver
            .read_snapshot(self.state.tap_point, SNAPSHOT_FRAMES);
        let floor_db = -(self.state.range_db as f32);

        let voice_id = self.driver.snapshot.voice_id;
        if voice_id != 0 && self.last_voice_id != voice_id {
            if self.last_voice_id != 0 && self.state.latch_reset == LatchResetMode::OnTrackChange {
                self.engine.release_latches();
            }
            self.last_voice_id = voice_id;
        }
        if self.driver.snapshot.channels > 0 {
            self.last_channels = self.driver.snapshot.channels;
        }

        let active = self.driver.snapshot.is_signal_active();
        let samples = if active {
            if self.driver.last_seen_seq != Some(self.driver.snapshot.seq) {
                self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
                let device_channels = self.device_channels();
                let lane_count = self.lane_labels().len().clamp(1, MAX_LANES);
                if self.engine.channels().len() != lane_count {
                    self.engine.resize(lane_count);
                }
                extract_channel_frames(
                    &self.driver.snapshot.samples,
                    device_channels,
                    self.state.channel_mode,
                    &mut self.driver.lanes,
                );
                self.driver.lanes.truncate(lane_count);
                self.driver.lanes.as_slice()
            } else {
                &[]
            }
        } else {
            self.driver.last_seen_seq = Some(self.driver.snapshot.seq);
            &[]
        };
        self.engine.update(
            samples,
            active,
            dt_secs,
            floor_db,
            self.state.peak_hold,
            self.state.falloff,
        );
        let settled = self
            .engine
            .is_settled(active, floor_db, self.state.peak_hold);
        if settled && self.driver.snapshot.channels == 0 {
            let has_latched = self
                .engine
                .channels()
                .iter()
                .any(|channel| channel.clipped || channel.hold_db > floor_db + 0.05);
            if !has_latched {
                self.last_channels = 0;
                let idle_lanes = self.lane_labels().len().clamp(1, MAX_LANES);
                if self.engine.channels().len() != idle_lanes {
                    self.engine.resize(idle_lanes);
                }
            }
        }
        !settled
    }

    fn update_state(&mut self, cx: &mut Context<Self>, apply: impl FnOnce(&mut PeakMeterState)) {
        apply(&mut self.state);
        self.state = self.state.clone().sanitized();
        let lane_count = self.lane_labels().len().clamp(1, MAX_LANES);
        if self.engine.channels().len() != lane_count {
            self.engine.resize(lane_count);
        }
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn reset_hold_and_clip(&mut self, cx: &mut Context<Self>) {
        self.engine.reset_hold_and_clip();
        if !self.driver.snapshot.is_signal_active() && self.driver.snapshot.channels == 0 {
            let floor_db = -(self.state.range_db as f32);
            if self
                .engine
                .is_settled(false, floor_db, self.state.peak_hold)
            {
                self.last_channels = 0;
                let idle_lanes = self.lane_labels().len().clamp(1, MAX_LANES);
                if self.engine.channels().len() != idle_lanes {
                    self.engine.resize(idle_lanes);
                }
            }
        }
        cx.notify();
    }

    fn readout(&self, frame: &MeterFrame) -> String {
        let mut text = String::new();
        for (label, channel) in frame.labels.iter().zip(&frame.channels) {
            if !text.is_empty() {
                text.push_str("  ");
            }
            text.push_str(label);
            text.push(' ');
            if channel.clipped {
                text.push_str("CLIP");
            } else {
                format_db_into(&mut text, channel.peak_db);
            }
        }
        if !text.is_empty() {
            text.push_str(" dBFS");
        }
        text
    }

    fn overflow_menu(
        &self,
        theme: MonoTheme,
        trigger_id: String,
        view: WeakEntity<Self>,
        cx: &Context<Self>,
    ) -> OverflowMenuButton {
        let host = self.host.clone();
        let label = self.host.t("peakMeter.config.title", cx);
        OverflowMenuButton::new(trigger_id, label, theme, move |menu, _, cx| {
            let Some(entity) = view.upgrade() else {
                return menu;
            };
            let (tab, state, any_clipped) = {
                let this = entity.read(cx);
                (
                    this.tab_id.to_string(),
                    this.state.clone(),
                    this.engine.channels().iter().any(|channel| channel.clipped),
                )
            };
            let builder = AnalyzerMenuBuilder::new(&host, view.clone(), cx);
            let menu_theme = builder.theme();
            let opt = |group: &'static str| {
                let tab = tab.clone();
                move |slug: &str| option_id(&tab, group, slug)
            };
            let range_labels: [(i32, String, String); 4] = [48, 60, 72, 90].map(|range| {
                let db = range.to_string();
                (
                    range,
                    option_id(&tab, "range", &db),
                    host.t_args("peakMeter.range.value", &[("db", &db)], cx),
                )
            });

            menu.item(builder.action_item(
                format!("{}-clear-clip", base_id(&tab)),
                "peakMeter.menu.clearClip",
                None,
                !any_clipped,
                |v, _, cx| v.reset_hold_and_clip(cx),
            ))
            .separator()
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.tapPoint",
                TAP_ENTRIES,
                state.tap_point,
                opt("tap"),
                |v, t, cx| v.update_state(cx, |s| s.tap_point = t),
            ))
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.channelMode",
                CHANNEL_ENTRIES,
                state.channel_mode,
                opt("channel"),
                |v, m, cx| v.update_state(cx, |s| s.channel_mode = m),
            ))
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.barStyle",
                BAR_ENTRIES,
                state.bar_style,
                opt("bar"),
                |v, b, cx| v.update_state(cx, |s| s.bar_style = b),
            ))
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.orientation",
                ORIENTATION_ENTRIES,
                state.orientation,
                opt("orientation"),
                |v, o, cx| v.update_state(cx, |s| s.orientation = o),
            ))
            .submenu(builder.choice_submenu(
                "peakMeter.config.range",
                &[48, 60, 72, 90],
                state.range_db,
                move |range| {
                    range_labels
                        .iter()
                        .find(|(r, _, _)| *r == range)
                        .map_or_else(
                            || (String::new(), format!("{range} dB")),
                            |(_, id, label)| (id.clone(), label.clone()),
                        )
                },
                |v, range, cx| v.update_state(cx, |s| s.range_db = range),
            ))
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.peakHold",
                HOLD_ENTRIES,
                state.peak_hold,
                opt("hold"),
                |v, h, cx| v.update_state(cx, |s| s.peak_hold = h),
            ))
            .submenu(builder.choice_table_submenu(
                "peakMeter.config.falloff",
                FALLOFF_ENTRIES,
                state.falloff,
                opt("falloff"),
                |v, f, cx| v.update_state(cx, |s| s.falloff = f),
            ))
            .item(builder.toggle(
                format!("{}-opt-showticks", base_id(&tab)),
                "peakMeter.config.showTicks",
                state.show_ticks,
                |v, checked, cx| v.update_state(cx, |s| s.show_ticks = checked),
            ))
            .submenu(builder.swatched_table_submenu(
                "peakMeter.config.palette",
                PALETTE_ENTRIES,
                state.palette,
                opt("palette"),
                move |choice| meter_palette_stops(choice, &menu_theme),
                |v, c, cx| v.update_state(cx, |s| s.palette = c),
            ))
        })
    }

    fn footer_summary(&self, cx: &gpui_kit::App) -> SharedString {
        let hold_key = HOLD_ENTRIES
            .iter()
            .find(|(v, _, _)| *v == self.state.peak_hold)
            .map_or("peakMeter.hold.hold1_5s", |(_, _, k)| k);
        let tap_key = TAP_ENTRIES
            .iter()
            .find(|(v, _, _)| *v == self.state.tap_point)
            .map_or("peakMeter.tap.preFader", |(_, _, k)| k);
        SharedString::from(format!(
            "-{} dB · {} · {}",
            self.state.range_db,
            self.host.t(hold_key, cx),
            self.host.t(tap_key, cx),
        ))
    }

    fn view(&mut self, theme: MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_id = self.tab_id.clone();
        let root_id = format!("peak-meter-{tab_id}");
        let readout_id = format!("peak-meter-{tab_id}-readout");
        let canvas_id = format!("peak-meter-{tab_id}-canvas");
        let config_btn_id = format!("peak-meter-{tab_id}-config-btn");
        let palette = darkroom_meter_palette(self.state.palette, theme);

        let frame = MeterFrame {
            state: self.state.clone(),
            channels: self.engine.channels().to_vec(),
            labels: self.lane_labels(),
            palette,
            rem_size: metrics::app_rem_size(cx),
        };
        let readout = SharedString::from(self.readout(&frame));
        let any_clipped = frame.channels.iter().any(|channel| channel.clipped);
        let signal_active = self.driver.snapshot.is_signal_active();
        let status_color = if any_clipped {
            theme.err
        } else if signal_active {
            theme.ok
        } else {
            theme.fg_3
        };
        let overflow = self.overflow_menu(theme, config_btn_id, cx.weak_entity(), cx);
        let header = PaneHeader::new(format!("peak-meter-{tab_id}-header"), theme)
            .density(PaneHeaderDensity::Compact)
            .leading(
                StatusDot::new(format!("peak-meter-{tab_id}-status-dot"), status_color)
                    .size(StatusDotSize::Sm),
            )
            .leading(
                div()
                    .id(readout_id)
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
                    .child(readout),
            )
            .trailing(overflow);

        let footer_text = self.footer_summary(cx);
        let footer = PaneFooter::new(format!("peak-meter-{tab_id}-footer"), theme).leading(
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

        let canvas_entity = cx.entity();
        let a11y = self.host.t("peakMeter.canvas.a11y", cx);
        let canvas = PlotCanvas::new(canvas_id, move |painter| paint_meter(painter, &frame))
            .bg(palette.bg)
            .a11y_label(a11y)
            .on_click(move |_, cx| {
                canvas_entity.update(cx, |view, cx| view.reset_hold_and_clip(cx));
            });

        div()
            .id(root_id)
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(div().flex_1().min_h_0().relative().child(canvas))
            .child(footer)
    }
}

impl Render for PeakMeterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = self.driver.take_dt().clamp(MIN_TICK_SECS, MAX_TICK_SECS);
        let keep_animating = self.animation_step(dt);
        schedule_realtime_frame(keep_animating, window);
        let theme = self.host.services().theme(cx);
        self.view(theme, cx)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PeakMeterView {
    /// Deterministically run one tap read + ballistics step, ignoring the wall clock.
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        let keep = self.animation_step(dt_secs.clamp(MIN_TICK_SECS, MAX_TICK_SECS));
        self.driver.reset_tick();
        cx.notify();
        keep
    }

    pub fn channels_for_test(&self) -> &[rv_audio::analysis::PeakChannelState] {
        self.engine.channels()
    }

    pub fn is_clipped(&self) -> bool {
        self.engine.channels().iter().any(|channel| channel.clipped)
    }

    pub fn state_snapshot(&self, _cx: &gpui_kit::App) -> PeakMeterState {
        self.state.clone()
    }

    pub fn lane_labels_for_test(&self) -> Vec<&'static str> {
        self.lane_labels()
    }

    pub fn reset_config_for_test(&mut self, cx: &mut Context<Self>) {
        self.state = PeakMeterState::default();
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        self.engine.reset_hold_and_clip();
        cx.notify();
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

fn format_db_into(out: &mut String, db: f32) {
    use std::fmt::Write as _;
    if !db.is_finite() || db <= -119.5 {
        out.push_str("-∞");
    } else {
        let _ = write!(out, "{db:.1}");
    }
}

fn base_id(tab_id: &str) -> String {
    format!("peak-meter-{tab_id}")
}

fn option_id(tab_id: &str, group: &str, value: &str) -> String {
    format!("{}-opt-{group}-{value}", base_id(tab_id))
}

const PALETTE_ENTRIES: &[(MeterPaletteChoice, &str, &str)] = &[
    (
        MeterPaletteChoice::Monochrome,
        "monochrome",
        "peakMeter.palette.monochrome",
    ),
    (
        MeterPaletteChoice::Classic,
        "classic",
        "peakMeter.palette.classic",
    ),
    (
        MeterPaletteChoice::DarkScope,
        "darkscope",
        "peakMeter.palette.darkScope",
    ),
];
const BAR_ENTRIES: &[(MeterBarStyle, &str, &str)] = &[
    (MeterBarStyle::Smooth, "smooth", "peakMeter.bar.smooth"),
    (
        MeterBarStyle::SegmentedLed,
        "segmentedled",
        "peakMeter.bar.segmentedLed",
    ),
];
const ORIENTATION_ENTRIES: &[(MeterOrientation, &str, &str)] = &[
    (MeterOrientation::Auto, "auto", "peakMeter.orientation.auto"),
    (
        MeterOrientation::Vertical,
        "vertical",
        "peakMeter.orientation.vertical",
    ),
    (
        MeterOrientation::Horizontal,
        "horizontal",
        "peakMeter.orientation.horizontal",
    ),
];
const TAP_ENTRIES: &[(TapPoint, &str, &str)] = &[
    (TapPoint::PreFader, "prefader", "peakMeter.tap.preFader"),
    (TapPoint::PostFader, "postfader", "peakMeter.tap.postFader"),
];
const CHANNEL_ENTRIES: &[(ChannelMode, &str, &str)] = &[
    (ChannelMode::All, "all", "peakMeter.channel.all"),
    (
        ChannelMode::StereoLr,
        "stereolr",
        "peakMeter.channel.stereoLr",
    ),
    (ChannelMode::MonoMix, "monomix", "peakMeter.channel.monoMix"),
    (ChannelMode::MidSide, "midside", "peakMeter.channel.midSide"),
];
const HOLD_ENTRIES: &[(PeakHoldMode, &str, &str)] = &[
    (PeakHoldMode::Off, "off", "peakMeter.hold.off"),
    (
        PeakHoldMode::Hold1_5s,
        "hold1_5s",
        "peakMeter.hold.hold1_5s",
    ),
    (PeakHoldMode::Hold3s, "hold3s", "peakMeter.hold.hold3s"),
    (
        PeakHoldMode::Infinite,
        "infinite",
        "peakMeter.hold.infinite",
    ),
];
const FALLOFF_ENTRIES: &[(FalloffSpeed, &str, &str)] = &[
    (FalloffSpeed::Fast, "fast", "peakMeter.falloff.fast"),
    (FalloffSpeed::Medium, "medium", "peakMeter.falloff.medium"),
    (FalloffSpeed::Slow, "slow", "peakMeter.falloff.slow"),
];
