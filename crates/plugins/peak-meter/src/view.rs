//! The peak-meter pane: live tap reads, ballistics, header readout, and the `⚙` popover.

use rv_ui_kit::components::MonoSwitch;
use std::time::Instant;

use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, IntoElement, Render, SharedString, Subscription, Window, div, px,
};
use rv_audio::analysis::{
    ChannelMode, FalloffSpeed, PeakHoldMode, PeakMeterEngine, channel_labels,
    extract_channel_frames,
};
use rv_audio::{AudioTap, AudioTapLease, AudioTapSnapshot, TapPoint};
use rv_core::MeterPaletteChoice;
use rv_plugin_api::realtime::{
    StartupPump, analyzer_config_popover, analyzer_header, config_row, schedule_realtime_frame,
};
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::{
    MonoButton, MonoButtonSize, MonoButtonVariant, PlotCanvas, compact_select_end,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::render::{MeterFrame, paint_meter};
use crate::state::{MeterBarStyle, MeterOrientation, PeakMeterState};

/// Frames copied out of the shared tap window per tick.
const SNAPSHOT_FRAMES: usize = 2048;
/// Lanes shown before the device reports its channel count.
const DEFAULT_CHANNELS: usize = 2;
/// Hard cap on lanes so an exotic device layout cannot crowd the pane.
const MAX_LANES: usize = 16;
/// Shortest tick: keeps wall-clock jitter from freezing ballistics.
const MIN_TICK_SECS: f32 = 1.0 / 120.0;
/// Longest tick: a stalled UI must not drop the meter instantly.
const MAX_TICK_SECS: f32 = 0.1;

/// One mounted peak-meter tab.
pub struct PeakMeterView {
    tab_id: SharedString,
    host: PluginHost,
    state: PeakMeterState,
    tap: AudioTap,
    _lease: AudioTapLease,
    snapshot: AudioTapSnapshot,
    lanes: Vec<Vec<f32>>,
    engine: PeakMeterEngine,
    last_seen_seq: u64,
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
        let lease = tap.subscribe();
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            // Playback starting must wake the meter even before the first animation frame.
            if matches!(event, HostEvent::PlayerChanged { .. }) {
                view.last_tick = Instant::now();
                view.startup_pump.arm();
                cx.notify();
            }
        });
        Self {
            tab_id,
            host,
            state,
            tap,
            _lease: lease,
            snapshot: AudioTapSnapshot::default(),
            lanes: Vec::new(),
            engine: PeakMeterEngine::new(DEFAULT_CHANNELS),
            last_seen_seq: 0,
            last_tick: Instant::now(),
            config_open: false,
            startup_pump: StartupPump::new(),
            _events: subscription,
        }
    }

    fn device_channels(&self) -> usize {
        if self.snapshot.channels == 0 {
            DEFAULT_CHANNELS
        } else {
            self.snapshot.channels
        }
    }

    fn lane_labels(&self) -> Vec<&'static str> {
        let mut labels = channel_labels(self.device_channels(), self.state.channel_mode);
        labels.truncate(MAX_LANES);
        labels
    }

    /// Read one tap snapshot, re-extract the lanes, and run the ballistics for `dt_secs`.
    /// Returns whether the meter still has motion and should keep requesting frames.
    fn advance(&mut self, dt_secs: f32) -> bool {
        self.tap
            .read_snapshot(self.state.tap_point, SNAPSHOT_FRAMES, &mut self.snapshot);
        let fresh_samples = self.snapshot.seq != self.last_seen_seq;
        self.last_seen_seq = self.snapshot.seq;
        let device_channels = self.device_channels();
        let lane_count = self.lane_labels().len().clamp(1, MAX_LANES);
        if self.engine.channels().len() != lane_count {
            self.engine = PeakMeterEngine::new(lane_count);
        }
        let floor_db = -(self.state.range_db as f32);
        if fresh_samples {
            extract_channel_frames(
                &self.snapshot.samples,
                device_channels,
                self.state.channel_mode,
                &mut self.lanes,
            );
            self.lanes.truncate(lane_count);
            self.engine.update(
                &self.lanes,
                self.snapshot.signal_active,
                dt_secs,
                floor_db,
                self.state.peak_hold,
                self.state.falloff,
            );
        } else {
            self.engine.update(
                &[],
                self.snapshot.signal_active,
                dt_secs,
                floor_db,
                self.state.peak_hold,
                self.state.falloff,
            );
        }
        self.startup_pump.step(
            !self
                .engine
                .is_settled(self.snapshot.signal_active, floor_db),
        )
    }

    fn update_state(&mut self, cx: &mut Context<Self>, apply: impl FnOnce(&mut PeakMeterState)) {
        apply(&mut self.state);
        self.state = self.state.clone().sanitized();
        self.host.set_state(&self.state, cx);
        cx.notify();
    }

    fn reset_hold_and_clip(&mut self, cx: &mut Context<Self>) {
        self.engine.reset_hold_and_clip();
        cx.notify();
    }

    fn reset_config(&mut self, cx: &mut Context<Self>) {
        self.state = PeakMeterState::default();
        self.host.set_state(&self.state, cx);
        self.engine.reset_hold_and_clip();
        cx.notify();
    }

    fn readout(&self, frame: &MeterFrame) -> String {
        if !frame.active && frame.settled {
            return frame.idle_text.clone();
        }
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
                text.push_str(&format!("{:.1}", channel.peak_db));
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

        let floor_db = -(self.state.range_db as f32);
        let settled = self
            .engine
            .is_settled(self.snapshot.signal_active, floor_db);
        let frame = MeterFrame {
            state: self.state.clone(),
            channels: self.engine.channels().to_vec(),
            labels: self.lane_labels(),
            palette: theme.meter_palette(self.state.palette),
            active: self.snapshot.signal_active,
            settled,
            idle_text: self.host.t("peakMeter.readout.idle", cx),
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
            format!("{peak:.1} dB")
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

        let toggle_entity = cx.entity();
        let on_toggle = move |_: &mut Window, cx: &mut App| {
            toggle_entity.update(cx, |view, cx| {
                view.config_open = !view.config_open;
                cx.notify();
            });
        };
        let header = analyzer_header(
            format!("peak-meter-{tab_id}-header"),
            readout,
            readout_id,
            Some(clip_button.into_any_element()),
            config_btn_id,
            config_title,
            self.config_open,
            on_toggle,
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

        let popover = if self.config_open {
            Some(self.config_popover(theme, popover_id, reset_id, cx))
        } else {
            None
        };

        div()
            .id(root_id)
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg_panel)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .child(header)
            .child(div().flex_1().min_h(px(0.)).relative().child(canvas))
            .when_some(popover, |this, popover| this.child(popover))
    }

    fn config_popover(
        &mut self,
        theme: MonoTheme,
        popover_id: String,
        reset_id: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.config_rows(theme, cx);
        let title = self.host.t("peakMeter.config.title", cx);
        let reset_label = self.host.t("peakMeter.config.reset", cx);
        let reset_entity = cx.entity();
        let on_reset = move |_: &mut Window, cx: &mut App| {
            reset_entity.update(cx, |view, cx| view.reset_config(cx));
        };
        let close_entity = cx.entity();
        let on_close = move |_: &mut Window, cx: &mut App| {
            close_entity.update(cx, |view, cx| {
                view.config_open = false;
                cx.notify();
            });
        };
        analyzer_config_popover(
            popover_id,
            title,
            reset_id,
            reset_label,
            on_reset,
            on_close,
            rows,
            &theme,
            cx,
        )
    }

    fn config_rows(&mut self, theme: MonoTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tab_id = self.tab_id.clone();
        let entity = cx.entity();
        let mut rows = Vec::new();

        let palette_options = vec![
            option(
                &tab_id,
                "palette",
                "monochrome",
                self.host.t("peakMeter.palette.monochrome", cx),
                MeterPaletteChoice::Monochrome,
                self.state.palette,
            ),
            option(
                &tab_id,
                "palette",
                "classic",
                self.host.t("peakMeter.palette.classic", cx),
                MeterPaletteChoice::Classic,
                self.state.palette,
            ),
            option(
                &tab_id,
                "palette",
                "darkscope",
                self.host.t("peakMeter.palette.darkScope", cx),
                MeterPaletteChoice::DarkScope,
                self.state.palette,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.palette = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "palette"),
            self.host.t(palette_key(self.state.palette), cx),
            palette_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.palette", cx),
            control,
            &theme,
            cx,
        ));

        let tap_options = vec![
            option(
                &tab_id,
                "tap",
                "prefader",
                self.host.t("peakMeter.tap.preFader", cx),
                TapPoint::PreFader,
                self.state.tap_point,
            ),
            option(
                &tab_id,
                "tap",
                "postfader",
                self.host.t("peakMeter.tap.postFader", cx),
                TapPoint::PostFader,
                self.state.tap_point,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.tap_point = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "tap"),
            self.host.t(tap_key(self.state.tap_point), cx),
            tap_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.tapPoint", cx),
            control,
            &theme,
            cx,
        ));

        let bar_options = vec![
            option(
                &tab_id,
                "bar",
                "smooth",
                self.host.t("peakMeter.bar.smooth", cx),
                MeterBarStyle::Smooth,
                self.state.bar_style,
            ),
            option(
                &tab_id,
                "bar",
                "segmentedled",
                self.host.t("peakMeter.bar.segmentedLed", cx),
                MeterBarStyle::SegmentedLed,
                self.state.bar_style,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.bar_style = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "bar"),
            self.host.t(bar_key(self.state.bar_style), cx),
            bar_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.barStyle", cx),
            control,
            &theme,
            cx,
        ));

        let range_options = [48, 60, 72, 90]
            .into_iter()
            .map(|range| {
                let db = range.to_string();
                (
                    option_id(&tab_id, "range", &db),
                    self.host
                        .t_args("peakMeter.range.value", &[("db", &db)], cx),
                    range,
                    self.state.range_db == range,
                )
            })
            .collect();
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.range_db = value);
        });
        let range_label = self.host.t_args(
            "peakMeter.range.value",
            &[("db", &self.state.range_db.to_string())],
            cx,
        );
        let control = select_control(
            trigger_id(&tab_id, "range"),
            range_label,
            range_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.range", cx),
            control,
            &theme,
            cx,
        ));

        let channel_options = vec![
            option(
                &tab_id,
                "channel",
                "all",
                self.host.t("peakMeter.channel.all", cx),
                ChannelMode::All,
                self.state.channel_mode,
            ),
            option(
                &tab_id,
                "channel",
                "stereolr",
                self.host.t("peakMeter.channel.stereoLr", cx),
                ChannelMode::StereoLr,
                self.state.channel_mode,
            ),
            option(
                &tab_id,
                "channel",
                "monomix",
                self.host.t("peakMeter.channel.monoMix", cx),
                ChannelMode::MonoMix,
                self.state.channel_mode,
            ),
            option(
                &tab_id,
                "channel",
                "midside",
                self.host.t("peakMeter.channel.midSide", cx),
                ChannelMode::MidSide,
                self.state.channel_mode,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.channel_mode = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "channel"),
            self.host.t(channel_key(self.state.channel_mode), cx),
            channel_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.channelMode", cx),
            control,
            &theme,
            cx,
        ));

        let hold_options = vec![
            option(
                &tab_id,
                "hold",
                "off",
                self.host.t("peakMeter.hold.off", cx),
                PeakHoldMode::Off,
                self.state.peak_hold,
            ),
            option(
                &tab_id,
                "hold",
                "hold1_5s",
                self.host.t("peakMeter.hold.hold1_5s", cx),
                PeakHoldMode::Hold1_5s,
                self.state.peak_hold,
            ),
            option(
                &tab_id,
                "hold",
                "hold3s",
                self.host.t("peakMeter.hold.hold3s", cx),
                PeakHoldMode::Hold3s,
                self.state.peak_hold,
            ),
            option(
                &tab_id,
                "hold",
                "infinite",
                self.host.t("peakMeter.hold.infinite", cx),
                PeakHoldMode::Infinite,
                self.state.peak_hold,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.peak_hold = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "hold"),
            self.host.t(hold_key(self.state.peak_hold), cx),
            hold_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.peakHold", cx),
            control,
            &theme,
            cx,
        ));

        let falloff_options = vec![
            option(
                &tab_id,
                "falloff",
                "fast",
                self.host.t("peakMeter.falloff.fast", cx),
                FalloffSpeed::Fast,
                self.state.falloff,
            ),
            option(
                &tab_id,
                "falloff",
                "medium",
                self.host.t("peakMeter.falloff.medium", cx),
                FalloffSpeed::Medium,
                self.state.falloff,
            ),
            option(
                &tab_id,
                "falloff",
                "slow",
                self.host.t("peakMeter.falloff.slow", cx),
                FalloffSpeed::Slow,
                self.state.falloff,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.falloff = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "falloff"),
            self.host.t(falloff_key(self.state.falloff), cx),
            falloff_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.falloff", cx),
            control,
            &theme,
            cx,
        ));

        let orientation_options = vec![
            option(
                &tab_id,
                "orientation",
                "auto",
                self.host.t("peakMeter.orientation.auto", cx),
                MeterOrientation::Auto,
                self.state.orientation,
            ),
            option(
                &tab_id,
                "orientation",
                "vertical",
                self.host.t("peakMeter.orientation.vertical", cx),
                MeterOrientation::Vertical,
                self.state.orientation,
            ),
            option(
                &tab_id,
                "orientation",
                "horizontal",
                self.host.t("peakMeter.orientation.horizontal", cx),
                MeterOrientation::Horizontal,
                self.state.orientation,
            ),
        ];
        let apply = update_with(&entity, |view, value, cx| {
            view.update_state(cx, |state| state.orientation = value);
        });
        let control = select_control(
            trigger_id(&tab_id, "orientation"),
            self.host.t(orientation_key(self.state.orientation), cx),
            orientation_options,
            theme,
            cx,
            apply,
        );
        rows.push(config_row(
            self.host.t("peakMeter.config.orientation", cx),
            control,
            &theme,
            cx,
        ));

        let rms_label = self.host.t("peakMeter.config.showRms", cx);
        let rms_entity = entity.clone();
        let rms = MonoSwitch::new(
            SharedString::from(format!("{}-opt-showrms", base_id(&tab_id))),
            theme,
        )
        .small()
        .checked(self.state.show_rms)
        .accessibility_label(rms_label.clone())
        .cursor_pointer()
        .on_change(move |checked, _, cx| {
            let checked = *checked;
            rms_entity.update(cx, |view, cx| {
                view.update_state(cx, |state| state.show_rms = checked);
            });
        });
        rows.push(config_row(rms_label, rms, &theme, cx));

        let ticks_label = self.host.t("peakMeter.config.showTicks", cx);
        let ticks_entity = entity;
        let ticks = MonoSwitch::new(
            SharedString::from(format!("{}-opt-showticks", base_id(&tab_id))),
            theme,
        )
        .small()
        .checked(self.state.show_ticks)
        .accessibility_label(ticks_label.clone())
        .cursor_pointer()
        .on_change(move |checked, _, cx| {
            let checked = *checked;
            ticks_entity.update(cx, |view, cx| {
                view.update_state(cx, |state| state.show_ticks = checked);
            });
        });
        rows.push(config_row(ticks_label, ticks, &theme, cx));

        rows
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
        let keep_animating = self.advance(dt);
        schedule_realtime_frame(keep_animating, window);
        let theme = self.host.services().theme(cx);
        self.view(theme, cx)
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PeakMeterView {
    /// Deterministically run one tap read + ballistics step, ignoring the wall clock.
    pub fn step_for_test(&mut self, dt_secs: f32, cx: &mut Context<Self>) -> bool {
        let keep = self.advance(dt_secs.clamp(MIN_TICK_SECS, MAX_TICK_SECS));
        self.last_tick = Instant::now();
        cx.notify();
        keep
    }

    pub fn is_clipped(&self) -> bool {
        self.engine.channels().iter().any(|channel| channel.clipped)
    }

    pub fn state_snapshot(&self, _cx: &App) -> PeakMeterState {
        self.state.clone()
    }

    pub fn lane_labels_for_test(&self) -> Vec<&'static str> {
        self.lane_labels()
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

fn option<T: Copy + PartialEq + 'static>(
    tab_id: &str,
    group: &str,
    value: &str,
    label: String,
    candidate: T,
    current: T,
) -> (String, String, T, bool) {
    (
        option_id(tab_id, group, value),
        label,
        candidate,
        candidate == current,
    )
}

fn update_with<T: Copy + 'static>(
    entity: &gpui_kit::Entity<PeakMeterView>,
    apply: impl Fn(&mut PeakMeterView, T, &mut Context<PeakMeterView>) + 'static,
) -> impl Fn(T, &mut App) + 'static {
    let entity = entity.clone();
    move |value, cx: &mut App| {
        entity.update(cx, |view, cx| apply(view, value, cx));
    }
}

fn select_control<T: Copy + 'static>(
    trigger: String,
    current_label: String,
    options: Vec<(String, String, T, bool)>,
    theme: MonoTheme,
    cx: &App,
    apply: impl Fn(T, &mut App) + 'static,
) -> impl IntoElement {
    let button = MonoButton::new(trigger, current_label)
        .size(MonoButtonSize::Xs)
        .variant(MonoButtonVariant::Secondary)
        .build(&theme, cx);
    compact_select_end(button, options, theme, apply)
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
