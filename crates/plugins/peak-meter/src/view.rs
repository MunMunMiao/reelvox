//! The peak-meter pane: live tap reads, ballistics, header readout, and the `⚙` popover.

use std::time::Instant;

use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, IntoElement, Render, SharedString, Subscription, Window, div, px,
};
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, LatchResetMode, PeakHoldMode, PeakMeterEngine, channel_labels,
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
    BlockSettingsSegment, MonoButton, MonoButtonSize, MonoButtonVariant, PlotCanvas,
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
    tap: AudioTap,
    visible: bool,
    lease: Option<AudioTapLease>,
    snapshot: AudioTapSnapshot,
    last_voice_id: u64,
    last_channels: usize,
    last_seen_seq: Option<u64>,
    lanes: Vec<Vec<f32>>,
    engine: PeakMeterEngine,
    last_tick: Instant,
    config_open: bool,
    startup_pump: StartupPump,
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
        let app = host.services().app(cx);
        let tap = app.transport().audio_tap();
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
            tab_id,
            host,
            state,
            tap,
            visible,
            lease,
            snapshot: AudioTapSnapshot::default(),
            last_voice_id: 0,
            last_channels: 0,
            last_seen_seq: None,
            lanes: Vec::new(),
            engine: PeakMeterEngine::new(DEFAULT_CHANNELS),
            last_tick: Instant::now(),
            config_open: false,
            startup_pump,
            _events: subscription,
        }
    }

    fn device_channels(&self) -> usize {
        if self.snapshot.channels > 0 {
            self.snapshot.channels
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
        self.visible && (self.startup_pump.step(self.snapshot.is_signal_active()) || moving)
    }

    /// Read one tap snapshot, re-extract the lanes, and run the ballistics for `dt_secs`.
    /// Returns whether the meter still has motion and should keep requesting frames.
    fn advance(&mut self, dt_secs: f32) -> bool {
        if !self.visible {
            return false;
        }
        self.tap
            .read_snapshot(self.state.tap_point, SNAPSHOT_FRAMES, &mut self.snapshot);
        let floor_db = -(self.state.range_db as f32);

        let voice_id = self.snapshot.voice_id;
        if voice_id != 0 && self.last_voice_id != voice_id {
            if self.last_voice_id != 0 && self.state.latch_reset == LatchResetMode::OnTrackChange {
                self.engine.release_latches();
            }
            self.last_voice_id = voice_id;
        }
        if self.snapshot.channels > 0 {
            self.last_channels = self.snapshot.channels;
        }

        let active = self.snapshot.is_signal_active();
        let samples = if active {
            if self.last_seen_seq != Some(self.snapshot.seq) {
                self.last_seen_seq = Some(self.snapshot.seq);
                let device_channels = self.device_channels();
                let lane_count = self.lane_labels().len().clamp(1, MAX_LANES);
                if self.engine.channels().len() != lane_count {
                    self.engine.resize(lane_count);
                }
                extract_channel_frames(
                    &self.snapshot.samples,
                    device_channels,
                    self.state.channel_mode,
                    &mut self.lanes,
                );
                self.lanes.truncate(lane_count);
                self.lanes.as_slice()
            } else {
                &[]
            }
        } else {
            self.last_seen_seq = Some(self.snapshot.seq);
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
        if settled && self.snapshot.channels == 0 {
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
        self.last_seen_seq = None;
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn reset_hold_and_clip(&mut self, cx: &mut Context<Self>) {
        self.engine.reset_hold_and_clip();
        if !self.snapshot.is_signal_active() && self.snapshot.channels == 0 {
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
        self.last_seen_seq = None;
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
        let config_title = self.host.t("peakMeter.config.title", cx);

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

        let config_popover =
            self.config_popover(theme, popover_id, config_btn_id, config_title, reset_id, cx);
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
        &mut self,
        theme: MonoTheme,
        popover_id: String,
        trigger_id: String,
        title: String,
        reset_id: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reset_label = self.host.t("peakMeter.config.reset", cx);
        let back_label = self.host.t("shell.blockSettings.back", cx);
        let reset_entity = cx.entity();
        let toggle_entity = cx.entity();

        let mut popover =
            BlockSettingsPopover::new(popover_id, trigger_id, title.clone(), title, theme)
                .open(self.config_open)
                .back_label(back_label)
                .reset(reset_id, reset_label, move |_, cx| {
                    reset_entity.update(cx, |view, cx| view.reset_config(cx));
                })
                .on_open_change(move |open, _, cx| {
                    toggle_entity.update(cx, |view, cx| {
                        view.config_open = open;
                        cx.notify();
                    });
                });

        if self.config_open {
            popover = popover.sections(self.config_sections(theme, cx));
        }

        popover.into_any_element()
    }

    fn config_sections(
        &mut self,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> Vec<BlockSettingsSection> {
        let tab_id = self.tab_id.clone();
        let entity = cx.entity();

        // Section 1: Display
        let palette_row = BlockSettingsRow::drill(
            trigger_id(&tab_id, "palette"),
            "palette",
            self.host.t("peakMeter.config.palette", cx),
            self.host.t(palette_key(self.state.palette), cx),
            Some(meter_palette_swatch(self.state.palette, &theme)),
            [
                (MeterPaletteChoice::Monochrome, "monochrome"),
                (MeterPaletteChoice::Classic, "classic"),
                (MeterPaletteChoice::DarkScope, "darkscope"),
            ]
            .into_iter()
            .map(|(choice, slug)| {
                let entity = entity.clone();
                BlockSettingsOption::new(
                    option_id(&tab_id, "palette", slug),
                    self.host.t(palette_key(choice), cx),
                    self.state.palette == choice,
                    move |_, cx| {
                        entity.update(cx, |view, cx| {
                            view.update_state(cx, |state| state.palette = choice);
                        });
                    },
                )
                .swatch(Some(meter_palette_swatch(choice, &theme)))
            })
            .collect(),
        );

        let bar_choices = [
            (MeterBarStyle::Smooth, "smooth"),
            (MeterBarStyle::SegmentedLed, "segmentedled"),
        ];
        let bar_idx = bar_choices
            .iter()
            .position(|(v, _)| *v == self.state.bar_style)
            .unwrap_or(0);
        let bar_entity = entity.clone();
        let bar_row = BlockSettingsRow::segmented(
            trigger_id(&tab_id, "bar"),
            self.host.t("peakMeter.config.barStyle", cx),
            bar_choices
                .iter()
                .map(|(value, slug)| {
                    BlockSettingsSegment::new(
                        option_id(&tab_id, "bar", slug),
                        self.host.t(bar_key(*value), cx),
                    )
                })
                .collect(),
            bar_idx,
            move |ix, _, cx| {
                if let Some((value, _)) = bar_choices.get(ix).copied() {
                    bar_entity.update(cx, |view, cx| {
                        view.update_state(cx, |state| state.bar_style = value);
                    });
                }
            },
        );

        let orientation_row = BlockSettingsRow::drill(
            trigger_id(&tab_id, "orientation"),
            "orientation",
            self.host.t("peakMeter.config.orientation", cx),
            self.host.t(orientation_key(self.state.orientation), cx),
            None,
            [
                (MeterOrientation::Auto, "auto"),
                (MeterOrientation::Vertical, "vertical"),
                (MeterOrientation::Horizontal, "horizontal"),
            ]
            .into_iter()
            .map(|(value, slug)| {
                let entity = entity.clone();
                BlockSettingsOption::new(
                    option_id(&tab_id, "orientation", slug),
                    self.host.t(orientation_key(value), cx),
                    self.state.orientation == value,
                    move |_, cx| {
                        entity.update(cx, |view, cx| {
                            view.update_state(cx, |state| state.orientation = value);
                        });
                    },
                )
            })
            .collect(),
        );

        let rms_entity = entity.clone();
        let rms_row = BlockSettingsRow::switch(
            format!("{}-opt-showrms", base_id(&tab_id)),
            self.host.t("peakMeter.config.showRms", cx),
            self.state.show_rms,
            move |checked, _, cx| {
                rms_entity.update(cx, |view, cx| {
                    view.update_state(cx, |state| state.show_rms = checked);
                });
            },
        );

        let ticks_entity = entity.clone();
        let ticks_row = BlockSettingsRow::switch(
            format!("{}-opt-showticks", base_id(&tab_id)),
            self.host.t("peakMeter.config.showTicks", cx),
            self.state.show_ticks,
            move |checked, _, cx| {
                ticks_entity.update(cx, |view, cx| {
                    view.update_state(cx, |state| state.show_ticks = checked);
                });
            },
        );

        let display_section =
            BlockSettingsSection::titled(self.host.t("peakMeter.config.sectionDisplay", cx))
                .row(palette_row)
                .row(bar_row)
                .row(orientation_row)
                .row(rms_row)
                .row(ticks_row);

        // Section 2: Metering
        let tap_choices = [
            (TapPoint::PreFader, "prefader"),
            (TapPoint::PostFader, "postfader"),
        ];
        let tap_idx = tap_choices
            .iter()
            .position(|(v, _)| *v == self.state.tap_point)
            .unwrap_or(0);
        let tap_entity = entity.clone();
        let tap_row = BlockSettingsRow::segmented(
            trigger_id(&tab_id, "tap"),
            self.host.t("peakMeter.config.tapPoint", cx),
            tap_choices
                .iter()
                .map(|(value, slug)| {
                    BlockSettingsSegment::new(
                        option_id(&tab_id, "tap", slug),
                        self.host.t(tap_key(*value), cx),
                    )
                })
                .collect(),
            tap_idx,
            move |ix, _, cx| {
                if let Some((value, _)) = tap_choices.get(ix).copied() {
                    tap_entity.update(cx, |view, cx| {
                        view.update_state(cx, |state| state.tap_point = value);
                    });
                }
            },
        );

        let channel_row = BlockSettingsRow::drill(
            trigger_id(&tab_id, "channel"),
            "channel",
            self.host.t("peakMeter.config.channelMode", cx),
            self.host.t(channel_key(self.state.channel_mode), cx),
            None,
            [
                (ChannelMode::All, "all"),
                (ChannelMode::StereoLr, "stereolr"),
                (ChannelMode::MonoMix, "monomix"),
                (ChannelMode::MidSide, "midside"),
            ]
            .into_iter()
            .map(|(value, slug)| {
                let entity = entity.clone();
                BlockSettingsOption::new(
                    option_id(&tab_id, "channel", slug),
                    self.host.t(channel_key(value), cx),
                    self.state.channel_mode == value,
                    move |_, cx| {
                        entity.update(cx, |view, cx| {
                            view.update_state(cx, |state| state.channel_mode = value);
                        });
                    },
                )
            })
            .collect(),
        );

        let range_choices = [48, 60, 72, 90];
        let range_idx = range_choices
            .iter()
            .position(|v| *v == self.state.range_db)
            .unwrap_or(1);
        let range_entity = entity.clone();
        let range_row = BlockSettingsRow::segmented_inline(
            trigger_id(&tab_id, "range"),
            self.host.t("peakMeter.config.range", cx),
            range_choices
                .iter()
                .map(|range| {
                    let db = range.to_string();
                    BlockSettingsSegment::new(
                        option_id(&tab_id, "range", &db),
                        self.host
                            .t_args("peakMeter.range.value", &[("db", &db)], cx),
                    )
                })
                .collect(),
            range_idx,
            move |ix, _, cx| {
                if let Some(&range) = range_choices.get(ix) {
                    range_entity.update(cx, |view, cx| {
                        view.update_state(cx, |state| state.range_db = range);
                    });
                }
            },
        );

        let hold_row = BlockSettingsRow::drill(
            trigger_id(&tab_id, "hold"),
            "hold",
            self.host.t("peakMeter.config.peakHold", cx),
            self.host.t(hold_key(self.state.peak_hold), cx),
            None,
            [
                (PeakHoldMode::Off, "off"),
                (PeakHoldMode::Hold1_5s, "hold1_5s"),
                (PeakHoldMode::Hold3s, "hold3s"),
                (PeakHoldMode::Infinite, "infinite"),
            ]
            .into_iter()
            .map(|(value, slug)| {
                let entity = entity.clone();
                BlockSettingsOption::new(
                    option_id(&tab_id, "hold", slug),
                    self.host.t(hold_key(value), cx),
                    self.state.peak_hold == value,
                    move |_, cx| {
                        entity.update(cx, |view, cx| {
                            view.update_state(cx, |state| state.peak_hold = value);
                        });
                    },
                )
            })
            .collect(),
        );

        let falloff_choices = [
            (FalloffSpeed::Fast, "fast"),
            (FalloffSpeed::Medium, "medium"),
            (FalloffSpeed::Slow, "slow"),
        ];
        let falloff_idx = falloff_choices
            .iter()
            .position(|(v, _)| *v == self.state.falloff)
            .unwrap_or(1);
        let falloff_entity = entity.clone();
        let falloff_row = BlockSettingsRow::segmented(
            trigger_id(&tab_id, "falloff"),
            self.host.t("peakMeter.config.falloff", cx),
            falloff_choices
                .iter()
                .map(|(value, slug)| {
                    BlockSettingsSegment::new(
                        option_id(&tab_id, "falloff", slug),
                        self.host.t(falloff_key(*value), cx),
                    )
                })
                .collect(),
            falloff_idx,
            move |ix, _, cx| {
                if let Some((value, _)) = falloff_choices.get(ix).copied() {
                    falloff_entity.update(cx, |view, cx| {
                        view.update_state(cx, |state| state.falloff = value);
                    });
                }
            },
        );

        let latch_row = BlockSettingsRow::drill(
            trigger_id(&tab_id, "latchreset"),
            "latchreset",
            self.host.t("peakMeter.config.latchReset", cx),
            self.host.t(latch_reset_key(self.state.latch_reset), cx),
            None,
            [
                (LatchResetMode::OnTrackChange, "ontrackchange"),
                (LatchResetMode::Manual, "manual"),
            ]
            .into_iter()
            .map(|(value, slug)| {
                let entity = entity.clone();
                BlockSettingsOption::new(
                    option_id(&tab_id, "latchreset", slug),
                    self.host.t(latch_reset_key(value), cx),
                    self.state.latch_reset == value,
                    move |_, cx| {
                        entity.update(cx, |view, cx| {
                            view.update_state(cx, |state| state.latch_reset = value);
                        });
                    },
                )
            })
            .collect(),
        );

        let metering_section =
            BlockSettingsSection::titled(self.host.t("peakMeter.config.sectionMetering", cx))
                .row(tap_row)
                .row(channel_row)
                .row(range_row)
                .row(hold_row)
                .row(falloff_row)
                .row(latch_row);

        vec![display_section, metering_section]
    }
}

impl Render for PeakMeterView {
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
        self.view(theme, cx)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PeakMeterView {
    /// Deterministically run one tap read + ballistics step, ignoring the wall clock.
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        let keep = self.animation_step(dt_secs.clamp(MIN_TICK_SECS, MAX_TICK_SECS));
        self.last_tick = Instant::now();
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

fn palette_key(choice: MeterPaletteChoice) -> &'static str {
    match choice {
        MeterPaletteChoice::Monochrome => "peakMeter.palette.monochrome",
        MeterPaletteChoice::Classic => "peakMeter.palette.classic",
        MeterPaletteChoice::DarkScope => "peakMeter.palette.darkScope",
    }
}

fn tap_key(point: TapPoint) -> &'static str {
    match point {
        TapPoint::PreFader => "peakMeter.tap.preFader",
        TapPoint::PostFader => "peakMeter.tap.postFader",
    }
}

fn bar_key(style: MeterBarStyle) -> &'static str {
    match style {
        MeterBarStyle::Smooth => "peakMeter.bar.smooth",
        MeterBarStyle::SegmentedLed => "peakMeter.bar.segmentedLed",
    }
}

fn channel_key(mode: ChannelMode) -> &'static str {
    match mode {
        ChannelMode::All => "peakMeter.channel.all",
        ChannelMode::StereoLr => "peakMeter.channel.stereoLr",
        ChannelMode::MonoMix => "peakMeter.channel.monoMix",
        ChannelMode::MidSide => "peakMeter.channel.midSide",
    }
}

fn hold_key(mode: PeakHoldMode) -> &'static str {
    match mode {
        PeakHoldMode::Off => "peakMeter.hold.off",
        PeakHoldMode::Hold1_5s => "peakMeter.hold.hold1_5s",
        PeakHoldMode::Hold3s => "peakMeter.hold.hold3s",
        PeakHoldMode::Infinite => "peakMeter.hold.infinite",
    }
}

fn latch_reset_key(mode: LatchResetMode) -> &'static str {
    match mode {
        LatchResetMode::OnTrackChange => "peakMeter.latchReset.onTrackChange",
        LatchResetMode::Manual => "peakMeter.latchReset.manual",
    }
}

fn falloff_key(speed: FalloffSpeed) -> &'static str {
    match speed {
        FalloffSpeed::Fast => "peakMeter.falloff.fast",
        FalloffSpeed::Medium => "peakMeter.falloff.medium",
        FalloffSpeed::Slow => "peakMeter.falloff.slow",
    }
}

fn orientation_key(orientation: MeterOrientation) -> &'static str {
    match orientation {
        MeterOrientation::Auto => "peakMeter.orientation.auto",
        MeterOrientation::Vertical => "peakMeter.orientation.vertical",
        MeterOrientation::Horizontal => "peakMeter.orientation.horizontal",
    }
}
