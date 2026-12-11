//! The peak-meter pane: live tap reads, ballistics, header readout, and the `⚙` popover.

use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, IntoElement, Render, SharedString, Subscription, Window, div, px,
};
use rv_audio::TapPoint;
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, LatchResetMode, PeakHoldMode, PeakMeterEngine, channel_labels,
    extract_channel_frames,
};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::{
    RealtimeTapDriver, SettingsRows, analyzer_header, meter_palette_swatch, schedule_realtime_frame,
};
use rv_ui_kit::components::{
    BlockSettingsSection, MonoButton, MonoButtonSize, MonoButtonVariant, PlotCanvas,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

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
    config_open: bool,
    _events: Subscription,
}

impl std::fmt::Debug for PeakMeterView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PeakMeterView")
            .field("tab_id", &self.tab_id)
            .field("state", &self.state)
            .field("config_open", &self.config_open)
            .finish_non_exhaustive()
    }
}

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
            config_open: false,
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

    fn reset_config(&mut self, cx: &mut Context<Self>) {
        self.state = PeakMeterState::default();
        self.driver.invalidate_seq();
        self.host.set_state(&self.state, cx);
        self.engine.reset_hold_and_clip();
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

    fn view(&mut self, theme: MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_id = self.tab_id.clone();
        let root_id = format!("peak-meter-{tab_id}");
        let readout_id = format!("peak-meter-{tab_id}-readout");
        let canvas_id = format!("peak-meter-{tab_id}-canvas");
        let clip_id = format!("peak-meter-{tab_id}-clip");
        let config_btn_id = format!("peak-meter-{tab_id}-config-btn");
        let popover_id = format!("peak-meter-{tab_id}-config-popover");
        let reset_id = format!("peak-meter-{tab_id}-reset");

        let frame = MeterFrame {
            state: self.state.clone(),
            channels: self.engine.channels().to_vec(),
            labels: self.lane_labels(),
            palette: theme.meter_palette(self.state.palette),
            rem_size: metrics::app_rem_size(cx),
        };
        let any_clipped = frame.channels.iter().any(|channel| channel.clipped);
        let readout = self.readout(&frame);
        let badge = if any_clipped {
            self.host.t("peakMeter.clip", cx)
        } else {
            let peak = frame
                .channels
                .iter()
                .map(|channel| channel.peak_db)
                .fold(-120.0_f32, f32::max);
            format_db_badge(peak)
        };
        let clip_entity = cx.entity();
        let clip_button = MonoButton::new(clip_id, badge)
            .size(MonoButtonSize::Xs)
            .variant(if any_clipped {
                MonoButtonVariant::DangerGhost
            } else {
                MonoButtonVariant::Ghost
            })
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                clip_entity.update(cx, |view, cx| view.reset_hold_and_clip(cx));
            });

        let config_popover = self.config_popover(theme, popover_id, config_btn_id, reset_id, cx);
        let header = analyzer_header(
            format!("peak-meter-{tab_id}-header"),
            readout,
            readout_id,
            Some(clip_button.into_any_element()),
            config_popover,
            &theme,
            cx,
        );

        let canvas_entity = cx.entity();
        let a11y = self.host.t("peakMeter.canvas.a11y", cx);
        let palette = frame.palette;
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
            .child(div().flex_1().min_h(px(0.)).relative().child(canvas))
    }

    fn config_popover(
        &self,
        theme: MonoTheme,
        popover_id: String,
        trigger_id: String,
        reset_id: String,
        cx: &Context<Self>,
    ) -> AnyElement {
        let rows = SettingsRows::new(&self.host, cx);
        let mut popover = rows
            .popover(
                (popover_id, trigger_id),
                ("peakMeter.config.title", "peakMeter.config.title"),
                self.config_open,
                theme,
                |view, open, cx| {
                    view.config_open = open;
                    cx.notify();
                },
            )
            .reset(
                reset_id,
                rows.t("peakMeter.config.reset"),
                rows.action(|view, cx| view.reset_config(cx)),
            );
        if self.config_open {
            popover = popover.sections(self.config_sections(theme, cx));
        }
        popover.into_any_element()
    }

    fn config_sections(&self, theme: MonoTheme, cx: &Context<Self>) -> Vec<BlockSettingsSection> {
        let tab = self.tab_id.as_ref();
        let rows = SettingsRows::new(&self.host, cx);
        let opt = |group: &'static str| move |slug: &str| option_id(tab, group, slug);

        let display_section = rows
            .section("peakMeter.config.sectionDisplay")
            .row(rows.drill_swatched(
                (trigger_id(tab, "palette"), "palette"),
                "peakMeter.config.palette",
                PALETTE_ENTRIES,
                self.state.palette,
                opt("palette"),
                |c| meter_palette_swatch(c, &theme),
                |v, c, cx| v.update_state(cx, |s| s.palette = c),
            ))
            .row(rows.segmented_table(
                trigger_id(tab, "bar"),
                "peakMeter.config.barStyle",
                BAR_ENTRIES,
                self.state.bar_style,
                opt("bar"),
                |v, b, cx| v.update_state(cx, |s| s.bar_style = b),
            ))
            .row(rows.drill_table(
                (trigger_id(tab, "orientation"), "orientation"),
                "peakMeter.config.orientation",
                ORIENTATION_ENTRIES,
                self.state.orientation,
                opt("orientation"),
                |v, o, cx| v.update_state(cx, |s| s.orientation = o),
            ))
            .row(rows.switch(
                format!("{}-opt-showrms", base_id(tab)),
                "peakMeter.config.showRms",
                self.state.show_rms,
                |v, checked, cx| v.update_state(cx, |s| s.show_rms = checked),
            ))
            .row(rows.switch(
                format!("{}-opt-showticks", base_id(tab)),
                "peakMeter.config.showTicks",
                self.state.show_ticks,
                |v, checked, cx| v.update_state(cx, |s| s.show_ticks = checked),
            ));

        let metering_section = rows
            .section("peakMeter.config.sectionMetering")
            .row(rows.segmented_table(
                trigger_id(tab, "tap"),
                "peakMeter.config.tapPoint",
                TAP_ENTRIES,
                self.state.tap_point,
                opt("tap"),
                |v, t, cx| v.update_state(cx, |s| s.tap_point = t),
            ))
            .row(rows.drill_table(
                (trigger_id(tab, "channel"), "channel"),
                "peakMeter.config.channelMode",
                CHANNEL_ENTRIES,
                self.state.channel_mode,
                opt("channel"),
                |v, m, cx| v.update_state(cx, |s| s.channel_mode = m),
            ))
            .row(rows.segmented_inline(
                trigger_id(tab, "range"),
                "peakMeter.config.range",
                &[48, 60, 72, 90],
                self.state.range_db,
                |range| {
                    let db = range.to_string();
                    (
                        option_id(tab, "range", &db),
                        self.host
                            .t_args("peakMeter.range.value", &[("db", &db)], cx),
                    )
                },
                |v, range, cx| v.update_state(cx, |s| s.range_db = range),
            ))
            .row(rows.drill_table(
                (trigger_id(tab, "hold"), "hold"),
                "peakMeter.config.peakHold",
                HOLD_ENTRIES,
                self.state.peak_hold,
                opt("hold"),
                |v, h, cx| v.update_state(cx, |s| s.peak_hold = h),
            ))
            .row(rows.segmented_table(
                trigger_id(tab, "falloff"),
                "peakMeter.config.falloff",
                FALLOFF_ENTRIES,
                self.state.falloff,
                opt("falloff"),
                |v, f, cx| v.update_state(cx, |s| s.falloff = f),
            ))
            .row(rows.drill_table(
                (trigger_id(tab, "latchreset"), "latchreset"),
                "peakMeter.config.latchReset",
                LATCH_RESET_ENTRIES,
                self.state.latch_reset,
                opt("latchreset"),
                |v, l, cx| v.update_state(cx, |s| s.latch_reset = l),
            ));

        vec![display_section, metering_section]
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
}

fn format_db_into(out: &mut String, db: f32) {
    use std::fmt::Write as _;
    if !db.is_finite() || db <= -119.5 {
        out.push_str("-∞");
    } else {
        let _ = write!(out, "{db:.1}");
    }
}

fn format_db_badge(db: f32) -> String {
    if !db.is_finite() || db <= -119.5 {
        "-∞ dB".to_owned()
    } else {
        format!("{db:.1} dB")
    }
}

fn base_id(tab_id: &str) -> String {
    format!("peak-meter-{tab_id}")
}

fn option_id(tab_id: &str, group: &str, value: &str) -> String {
    format!("{}-opt-{group}-{value}", base_id(tab_id))
}

fn trigger_id(tab_id: &str, group: &str) -> String {
    format!("{}-opt-{group}-trigger", base_id(tab_id))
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
const LATCH_RESET_ENTRIES: &[(LatchResetMode, &str, &str)] = &[
    (
        LatchResetMode::OnTrackChange,
        "ontrackchange",
        "peakMeter.latchReset.onTrackChange",
    ),
    (
        LatchResetMode::Manual,
        "manual",
        "peakMeter.latchReset.manual",
    ),
];
