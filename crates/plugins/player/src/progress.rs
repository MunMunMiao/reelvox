//! Scrubbable playback progress bar with 60fps virtual-clock interpolation.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Rems, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, Window, div, prelude::FluentBuilder as _, rems,
};
use rv_app::AppService;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::TrackSlider;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

const TICK_INTERVAL: Duration = Duration::from_millis(16);
const TIME_LABEL_MIN_WIDTH: Rems = rems(38. / rv_core::REM_BASE_PX);
const SEEK_HOVER_TRACK_HEIGHT: Rems = metrics::SPACE_6;
const SLIDER_STEP: f32 = 0.005;
const REANCHOR_DRIFT_SEC: f64 = 0.25;
const REPORTING_EPSILON_SEC: f64 = 0.001;
const DURATION_EPSILON_SEC: f64 = 0.01;
const SLIDER_VALUE_EPSILON: f32 = 0.0005;

/// Events emitted by [`PlaybackProgressView`] for host coordination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackProgressEvent {
    /// Emitted when the user begins (`true`) or ends (`false`) dragging the scrub slider.
    Scrubbing(bool),
}

/// Snapshot of playback progress state synchronized into [`PlaybackProgressView`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressProps {
    /// Active track identifier (`None` when stopped/idle).
    pub track_id: Option<i64>,
    /// Whether playback is actively advancing.
    pub playing: bool,
    /// Whether the active track is still decoding/loading.
    pub loading: bool,
    /// Last reported playback position in seconds.
    pub reported_time_s: f64,
    /// Total track duration in seconds.
    pub duration_s: f64,
    /// Whether the snapshot came from a committed controller state (`false` during optimistic seek).
    pub committed: bool,
    /// Compact horizontal spacing for tight bars.
    pub compact: bool,
    /// Stack slider above time readouts (used by narrow/vertical Card layout).
    pub stacked: bool,
    /// Show elapsed and duration labels around or under the slider.
    pub show_times: bool,
}

/// Formats a non-negative duration in seconds as `M:SS` or `H:MM:SS`.
pub fn format_clock(seconds: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total = clamped.floor() as u64;
    let secs = total % 60;
    let mins = (total / 60) % 60;
    let hours = total / 3600;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        let total_mins = total / 60;
        format!("{total_mins}:{secs:02}")
    }
}

/// Alias matching existing playback UI helpers for formatting `M:SS` / `H:MM:SS` timestamps.
pub fn time_label(seconds: f64) -> String {
    format_clock(seconds)
}

/// Self-ticking playback progress slider driven by [`AppService::playback()`].
pub struct PlaybackProgressView {
    app: Arc<AppService>,
    host: PluginHost,
    seek: Entity<SliderState>,
    track_id: Option<i64>,
    playing: bool,
    loading: bool,
    reported_time_s: f64,
    duration_s: f64,
    anchor_seconds: f64,
    anchor_at: Instant,
    scrubbing: bool,
    scrub_seconds: f64,
    compact: bool,
    stacked: bool,
    show_times: bool,
    last_rendered_sec: Option<u64>,
    ticker: Option<Task<()>>,
    _seek_sub: Subscription,
}

impl fmt::Debug for PlaybackProgressView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlaybackProgressView")
            .field("track_id", &self.track_id)
            .field("playing", &self.playing)
            .field("duration_s", &self.duration_s)
            .field("scrubbing", &self.scrubbing)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PlaybackProgressEvent> for PlaybackProgressView {}

impl PlaybackProgressView {
    /// Creates a new progress view bound to `app`'s playback controller.
    pub fn new(
        app: Arc<AppService>,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let seek = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(SLIDER_STEP)
                .default_value(0.0)
        });
        let seek_sub =
            cx.subscribe_in(&seek, window, |this, _, event: &SliderEvent, window, cx| {
                this.handle_slider_event(event, window, cx);
            });
        let now = cx.background_executor().now();
        Self {
            app,
            host,
            seek,
            track_id: None,
            playing: false,
            loading: false,
            reported_time_s: 0.0,
            duration_s: 0.0,
            anchor_seconds: 0.0,
            anchor_at: now,
            scrubbing: false,
            scrub_seconds: 0.0,
            compact: false,
            stacked: false,
            show_times: true,
            last_rendered_sec: None,
            ticker: None,
            _seek_sub: seek_sub,
        }
    }

    /// Current layout flags so the parent view avoids unnecessary updates during render.
    pub(crate) fn layout_flags(&self) -> (bool, bool, bool) {
        (self.compact, self.stacked, self.show_times)
    }

    /// Applies updated playback props, re-anchoring interpolation and managing the 60fps ticker.
    pub fn sync_snapshot(
        &mut self,
        props: ProgressProps,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let next_reported = sanitize_non_neg(props.reported_time_s);
        let next_duration = sanitize_non_neg(props.duration_s);

        let track_changed = self.track_id != props.track_id;
        let playing_changed = self.playing != props.playing;
        let loading_changed = self.loading != props.loading;
        let duration_changed = (self.duration_s - next_duration).abs() > DURATION_EPSILON_SEC;
        let reported_changed = (self.reported_time_s - next_reported).abs() > REPORTING_EPSILON_SEC;
        let layout_changed = self.compact != props.compact
            || self.stacked != props.stacked
            || self.show_times != props.show_times;
        let drift_exceeded =
            (next_reported - self.interpolated_seconds(now)).abs() > REANCHOR_DRIFT_SEC;

        if track_changed && self.scrubbing {
            self.scrubbing = false;
            cx.emit(PlaybackProgressEvent::Scrubbing(false));
        }

        let should_reanchor = track_changed
            || playing_changed
            || duration_changed
            || !props.committed
            || reported_changed
            || drift_exceeded;

        self.track_id = props.track_id;
        self.playing = props.playing;
        self.loading = props.loading;
        self.reported_time_s = next_reported;
        self.duration_s = next_duration;
        self.compact = props.compact;
        self.stacked = props.stacked;
        self.show_times = props.show_times;

        let mut changed = track_changed
            || playing_changed
            || loading_changed
            || duration_changed
            || layout_changed;
        if should_reanchor && !self.scrubbing {
            self.anchor_seconds = clamp_to_duration(next_reported, next_duration);
            self.anchor_at = now;
            if self.update_slider_from_seconds(self.anchor_seconds, window, cx) {
                changed = true;
            }
            let whole_sec = self.anchor_seconds.floor() as u64;
            if self.last_rendered_sec != Some(whole_sec) {
                self.last_rendered_sec = Some(whole_sec);
                changed = true;
            }
        }

        self.ensure_ticker(window, cx);
        if changed {
            cx.notify();
        }
    }

    fn handle_slider_event(
        &mut self,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.track_id.is_none() || self.duration_s <= 0.0 || self.loading {
            return;
        }
        match event {
            SliderEvent::Change(value) => {
                let fraction = f64::from(value.end()).clamp(0.0, 1.0);
                let target_sec = clamp_to_duration(fraction * self.duration_s, self.duration_s);
                let was_scrubbing = self.scrubbing;
                self.scrubbing = true;
                self.scrub_seconds = target_sec;
                self.ticker = None;
                if !was_scrubbing {
                    cx.emit(PlaybackProgressEvent::Scrubbing(true));
                }
                cx.notify();
            }
            SliderEvent::Release(value) => {
                let fraction = f64::from(value.end()).clamp(0.0, 1.0);
                let target_sec = clamp_to_duration(fraction * self.duration_s, self.duration_s);
                let now = cx.background_executor().now();
                let was_scrubbing = self.scrubbing;
                self.scrubbing = false;
                self.scrub_seconds = target_sec;
                self.anchor_seconds = target_sec;
                self.anchor_at = now;
                self.reported_time_s = target_sec;
                self.last_rendered_sec = Some(target_sec.floor() as u64);
                if was_scrubbing {
                    cx.emit(PlaybackProgressEvent::Scrubbing(false));
                }
                self.app.playback().seek(target_sec);
                self.ensure_ticker(window, cx);
                cx.notify();
            }
        }
    }

    fn interpolated_seconds(&self, now: Instant) -> f64 {
        let base = if self.playing {
            self.anchor_seconds + now.saturating_duration_since(self.anchor_at).as_secs_f64()
        } else {
            self.anchor_seconds
        };
        clamp_to_duration(base, self.duration_s)
    }

    fn displayed_seconds(&self, cx: &App) -> f64 {
        if self.track_id.is_none() {
            return 0.0;
        }
        if self.scrubbing {
            return clamp_to_duration(self.scrub_seconds, self.duration_s);
        }
        self.interpolated_seconds(cx.background_executor().now())
    }

    fn should_tick(&self) -> bool {
        self.playing && !self.scrubbing && self.track_id.is_some() && self.duration_s > 0.0
    }

    fn ensure_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.should_tick() {
            self.ticker = None;
            return;
        }
        if self.ticker.is_some() {
            return;
        }
        self.ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK_INTERVAL).await;
                let keep_going = this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.should_tick() {
            self.ticker = None;
            return false;
        }
        let now = cx.background_executor().now();
        let current = self.interpolated_seconds(now);
        let slider_changed = self.update_slider_from_seconds(current, window, cx);
        let whole_sec = current.floor() as u64;
        let sec_changed = self.last_rendered_sec != Some(whole_sec);
        if sec_changed {
            self.last_rendered_sec = Some(whole_sec);
        }
        if slider_changed || sec_changed {
            cx.notify();
        }
        true
    }

    fn update_slider_from_seconds(
        &self,
        seconds: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let fraction = if self.duration_s > 0.0 {
            (seconds / self.duration_s).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        if (self.seek.read(cx).value().end() - fraction).abs() > SLIDER_VALUE_EPSILON {
            self.seek
                .update(cx, |slider, cx| slider.set_value(fraction, window, cx));
            true
        } else {
            false
        }
    }
}

impl Render for PlaybackProgressView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let services = self.host.services();
        let theme = services.theme(cx);
        let locale = services.locale(cx);
        let seek_label = rv_i18n::t(locale, "player.seek");
        let disabled = self.track_id.is_none() || self.duration_s <= 0.0 || self.loading;

        let displayed = self.displayed_seconds(cx);
        let elapsed_str = time_label(displayed);
        let duration_str = time_label(if self.track_id.is_some() {
            self.duration_s
        } else {
            0.0
        });

        let seek_slider = TrackSlider::new("player-seek", &self.seek, seek_label, theme)
            .disabled(disabled)
            .hover_track_height(SEEK_HOVER_TRACK_HEIGHT.to_pixels(window.rem_size()))
            .flex_1();

        if self.stacked {
            return div()
                .id("player-progress")
                .test_support()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_2)
                .child(seek_slider)
                .when(self.show_times, |this| {
                    this.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex_row_dir(cx)
                            .items_center()
                            .justify_between()
                            .child(time_chip("player-elapsed", &elapsed_str, false, theme, cx))
                            .child(time_chip("player-duration", &duration_str, true, theme, cx)),
                    )
                });
        }

        div()
            .id("player-progress")
            .test_support()
            .w_full()
            .min_w_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(if self.compact {
                metrics::SPACE_4
            } else {
                metrics::SPACE_8
            })
            .when(self.show_times, |this| {
                this.child(time_chip("player-elapsed", &elapsed_str, true, theme, cx))
            })
            .child(seek_slider)
            .when(self.show_times, |this| {
                this.child(time_chip(
                    "player-duration",
                    &duration_str,
                    false,
                    theme,
                    cx,
                ))
            })
    }
}

fn time_chip(
    id: &'static str,
    text: &str,
    align_end: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let label = gpui_kit::SharedString::from(text.to_owned());
    div()
        .id(id)
        .test_support()
        .aria_label(label.clone())
        .min_w(TIME_LABEL_MIN_WIDTH)
        .flex_shrink_0()
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .font_features(tabular_font_features())
        .when(align_end, |el| el.text_end(cx))
        .when(!align_end, |el| el.text_start(cx))
        .child(label)
}

fn sanitize_non_neg(seconds: f64) -> f64 {
    if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    }
}

fn clamp_to_duration(seconds: f64, duration: f64) -> f64 {
    if duration > 0.0 {
        sanitize_non_neg(seconds).min(duration)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use gpui_kit::px;
    use gpui_kit::test::TestWindowExt as _;

    #[test]
    fn clock_formatting_handles_zero_minutes_hours_and_non_finite() {
        assert_eq!(format_clock(-3.0), "0:00");
        assert_eq!(format_clock(f64::NAN), "0:00");
        assert_eq!(format_clock(0.9), "0:00");
        assert_eq!(format_clock(65.2), "1:05");
        assert_eq!(format_clock(3661.0), "1:01:01");
        assert_eq!(time_label(12.0), "0:12");
    }

    #[gpui_kit::test]
    async fn virtual_clock_interpolates_only_while_playing_and_reanchors_repeat_one(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = crate::tests::init_runtime(cx);
        let app = Arc::new(
            rv_app::AppService::open(rv_app::AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app"),
        );
        let (host, _window, view) = crate::tests::open_player_window(
            Arc::clone(&app),
            runtime,
            gpui_kit::size(px(960.), px(72.)),
            cx,
        );
        let _ = host;
        let progress = cx.read(|cx| view.read(cx).progress.clone());

        cx.update_window(_window, |_, window, cx| {
            progress.update(cx, |p, cx| {
                p.sync_snapshot(
                    ProgressProps {
                        track_id: Some(99),
                        playing: true,
                        loading: false,
                        reported_time_s: 0.0,
                        duration_s: 120.0,
                        committed: true,
                        compact: false,
                        stacked: false,
                        show_times: true,
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:00"));
        })
        .expect("initial playing render");

        // Advance GPUI virtual clock 2s -> 60fps ticker interpolates elapsed to 0:02.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        cx.update_window(_window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:02"));
            // Pause -> virtual clock advance no longer moves elapsed time.
            progress.update(cx, |p, cx| {
                p.sync_snapshot(
                    ProgressProps {
                        track_id: Some(99),
                        playing: false,
                        loading: false,
                        reported_time_s: 2.0,
                        duration_s: 120.0,
                        committed: true,
                        compact: false,
                        stacked: false,
                        show_times: true,
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
        })
        .expect("pause render");

        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        cx.update_window(_window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:02"));

            // Simulate RepeatOne natural loop from 0.0 -> virtual elapsed -> back to 0.0.
            progress.update(cx, |p, cx| {
                p.sync_snapshot(
                    ProgressProps {
                        track_id: Some(99),
                        playing: true,
                        loading: false,
                        reported_time_s: 0.0,
                        duration_s: 120.0,
                        committed: true,
                        compact: false,
                        stacked: false,
                        show_times: true,
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:00"));
        })
        .expect("repeat-one re-anchor");
    }

    #[gpui_kit::test]
    async fn paused_one_second_jump_on_long_track_updates_elapsed_label(cx: &mut TestAppContext) {
        let (dir, runtime) = crate::tests::init_runtime(cx);
        let app = Arc::new(
            rv_app::AppService::open(rv_app::AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app"),
        );
        let (_host, window, view) = crate::tests::open_player_window(
            Arc::clone(&app),
            runtime,
            gpui_kit::size(px(960.), px(72.)),
            cx,
        );
        let progress = cx.read(|cx| view.read(cx).progress.clone());

        cx.update_window(window, |_, window, cx| {
            progress.update(cx, |p, cx| {
                p.sync_snapshot(
                    ProgressProps {
                        track_id: Some(77),
                        playing: false,
                        loading: false,
                        reported_time_s: 10.0,
                        duration_s: 3600.0,
                        committed: true,
                        compact: false,
                        stacked: false,
                        show_times: true,
                    },
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:10"));
        })
        .expect("initial long track paused render");

        // Jump by 1 second (1/3600 < SLIDER_VALUE_EPSILON 0.0005): elapsed readout must still refresh.
        cx.update_window(window, |_, window, cx| {
            progress.update(cx, |p, cx| {
                p.sync_snapshot(
                    ProgressProps {
                        track_id: Some(77),
                        playing: false,
                        loading: false,
                        reported_time_s: 11.0,
                        duration_s: 3600.0,
                        committed: true,
                        compact: false,
                        stacked: false,
                        show_times: true,
                    },
                    window,
                    cx,
                );
            });
        })
        .expect("apply 1s paused jump");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("player-elapsed").label(), Some("0:11"));
        })
        .expect("verify updated elapsed readout on long track");
    }
}
