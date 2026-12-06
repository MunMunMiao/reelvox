//! Active-only 60Hz playback scrubber and elapsed/duration readout.

use std::time::{Duration, Instant};

use crate::state::WorkbenchState;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, EventEmitter, ParentElement, Render, SharedString, Styled, Subscription, Task,
    Window, div, px,
};
use rv_audio::{PlayerStateSnapshot, PlayerStatus};
use rv_core::Locale;
use rv_ui_kit::components::TrackSlider;
use rv_ui_kit::theme::MonoTheme;

use super::unified_footer::{format_clock, time_label};

/// The footer seek bar stops growing past this width on wide windows.
const PROGRESS_MAX_W: gpui_kit::Pixels = px(540.);
const SEEK_HOVER_TRACK_H: gpui_kit::Pixels = px(8.);

const ACTIVE_TICK_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaybackProgressEvent {
    Scrubbing(bool),
}

/// Isolated playback scrubber and time readouts.
///
/// Subscribes to `playback_tick` and drives a `~60Hz` (`16ms`) interpolation
/// loop strictly while `Playing` with non-zero duration. Pausing, stopping,
/// becoming idle, scrubbing, or dropping this view cancels the timer immediately
/// so idle/paused playback incurs zero wakeups.
#[derive(Debug)]
pub struct PlaybackProgressView {
    state: Entity<WorkbenchState>,
    seek: Entity<SliderState>,
    seek_sub: Subscription,
    _subs: Vec<Subscription>,
    seek_revision: Option<u64>,
    scrub_seconds: Option<f64>,
    playback_revision: u64,
    track_id: Option<i64>,
    playing: bool,
    can_seek: bool,
    duration_s: f64,
    duration_ms: f64,
    anchor_position_ms: f64,
    anchor_instant: Option<Instant>,
    last_reported_time_s: f64,
    theme: MonoTheme,
    locale: Locale,
    compact: bool,
    cached_elapsed_sec: i64,
    cached_elapsed_text: SharedString,
    cached_duration_sec: i64,
    cached_duration_text: SharedString,
    tick_generation: u64,
    tick_task: Option<Task<()>>,
    #[cfg(test)]
    render_count: usize,
    #[cfg(test)]
    animation_wakeups: usize,
}

impl EventEmitter<PlaybackProgressEvent> for PlaybackProgressView {}

impl PlaybackProgressView {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = cx.background_executor().now();
        let (theme, locale, compact, playback_revision, player, playback_tick) = {
            let snapshot = state.read(cx);
            let viewport_w = snapshot.viewport().0;
            (
                snapshot.mono_theme(),
                snapshot.locale(),
                viewport_w > 0.0 && viewport_w < 720.0,
                snapshot.playback_revision(),
                snapshot.player_snapshot().clone(),
                snapshot.playback_tick().clone(),
            )
        };
        let duration_s = player.duration.max(0.0);
        let duration_ms = duration_s * 1000.0;
        let reported_time_s = player.current_time.clamp(0.0, duration_s);
        let max = seek_max(duration_s);
        let initial_seek = (reported_time_s as f32).min(max);
        let seek = cx.new(|_cx| {
            SliderState::new()
                .min(0.0)
                .max(max)
                .step(0.1_f32.min(max))
                .default_value(initial_seek)
        });
        let seek_sub = subscribe_seek(state.clone(), &seek, window, cx);
        let subs = vec![
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.sync_from_state(window, cx);
            }),
            cx.observe_in(&playback_tick, window, |this, _, window, cx| {
                this.sync_from_state(window, cx);
            }),
        ];
        let playing = active_playing(&player);
        let elapsed_sec = clock_seconds(reported_time_s);
        let duration_sec = clock_seconds(duration_s);
        let mut view = Self {
            state,
            seek,
            seek_sub,
            _subs: subs,
            seek_revision: None,
            scrub_seconds: None,
            playback_revision,
            track_id: player.track_id,
            playing,
            can_seek: can_seek(&player),
            duration_s,
            duration_ms,
            anchor_position_ms: reported_time_s * 1000.0,
            anchor_instant: playing.then_some(now),
            last_reported_time_s: reported_time_s,
            theme,
            locale,
            compact,
            cached_elapsed_sec: elapsed_sec,
            cached_elapsed_text: SharedString::from(format_clock(reported_time_s)),
            cached_duration_sec: duration_sec,
            cached_duration_text: SharedString::from(format_clock(duration_s)),
            tick_generation: 0,
            tick_task: None,
            #[cfg(test)]
            render_count: 0,
            #[cfg(test)]
            animation_wakeups: 0,
        };
        view.sync_tick_task(window, cx);
        view
    }

    fn should_animate(&self) -> bool {
        self.playing && self.duration_ms > 0.0 && self.seek_revision.is_none()
    }

    fn interpolated_seconds(&self, now: Instant) -> f64 {
        let ms = if self.playing {
            if let Some(anchor) = self.anchor_instant {
                let delta_ms = now.saturating_duration_since(anchor).as_secs_f64() * 1000.0;
                (self.anchor_position_ms + delta_ms).clamp(0.0, self.duration_ms)
            } else {
                self.anchor_position_ms.clamp(0.0, self.duration_ms)
            }
        } else {
            self.anchor_position_ms.clamp(0.0, self.duration_ms)
        };
        ms / 1000.0
    }

    fn update_elapsed_cache(&mut self, seconds: f64) -> bool {
        let sec = clock_seconds(seconds);
        if sec != self.cached_elapsed_sec {
            self.cached_elapsed_sec = sec;
            self.cached_elapsed_text = SharedString::from(format_clock(seconds));
            true
        } else {
            false
        }
    }

    fn clear_scrub(&mut self, cx: &mut Context<Self>) {
        let was_scrubbing = self.seek_revision.take().is_some();
        self.scrub_seconds = None;
        if was_scrubbing {
            cx.emit(PlaybackProgressEvent::Scrubbing(false));
        }
    }

    fn sync_tick_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.should_animate() {
            if self.tick_task.take().is_some() {
                self.tick_generation = self.tick_generation.wrapping_add(1);
            }
            return;
        }
        if self.tick_task.is_some() {
            return;
        }
        self.tick_generation = self.tick_generation.wrapping_add(1);
        let generation = self.tick_generation;
        self.tick_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(ACTIVE_TICK_INTERVAL).await;
                let keep_going = this
                    .update_in(cx, |view, window, cx| {
                        view.on_animation_tick(generation, window, cx)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn on_animation_tick(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.tick_generation || !self.should_animate() {
            self.tick_task = None;
            return false;
        }
        #[cfg(test)]
        {
            self.animation_wakeups += 1;
        }
        let now = cx.background_executor().now();
        let seconds = self.interpolated_seconds(now);
        let max = seek_max(self.duration_s);
        let value = (seconds as f32).clamp(0.0, max);
        let mut changed = self.update_elapsed_cache(seconds);
        if (self.seek.read(cx).value().end() - value).abs() > 0.0005 {
            self.seek
                .update(cx, |slider, cx| slider.set_value(value, window, cx));
            changed = true;
        }
        if changed {
            cx.notify();
        }
        true
    }

    fn sync_from_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let (next_theme, next_locale, next_compact, revision, player) = {
            let snapshot = self.state.read(cx);
            let viewport_w = snapshot.viewport().0;
            (
                snapshot.mono_theme(),
                snapshot.locale(),
                viewport_w > 0.0 && viewport_w < 720.0,
                snapshot.playback_revision(),
                snapshot.player_snapshot().clone(),
            )
        };
        let next_playing = active_playing(&player);
        let next_can_seek = can_seek(&player);
        let next_duration_s = player.duration.max(0.0);
        let next_duration_ms = next_duration_s * 1000.0;
        let reported_time_s = player.current_time.clamp(0.0, next_duration_s);
        let max = seek_max(next_duration_s);

        let interrupted = self.seek_revision.is_some_and(|active| {
            active != revision || !next_can_seek || self.seek.read(cx).max_value() != max
        });
        if interrupted {
            self.clear_scrub(cx);
        }

        let track_or_rev_changed =
            self.track_id != player.track_id || self.playback_revision != revision;
        let reported_changed = (reported_time_s - self.last_reported_time_s).abs() > f64::EPSILON;
        let playing_changed = self.playing != next_playing;
        let duration_changed = (self.duration_s - next_duration_s).abs() > f64::EPSILON;
        let visual_changed = self.theme != next_theme
            || self.locale != next_locale
            || self.compact != next_compact
            || self.can_seek != next_can_seek;

        if !next_playing {
            self.anchor_position_ms = reported_time_s * 1000.0;
            self.anchor_instant = None;
        } else if track_or_rev_changed
            || reported_changed
            || !self.playing
            || self.anchor_instant.is_none()
        {
            self.anchor_position_ms = reported_time_s * 1000.0;
            self.anchor_instant = Some(now);
        }

        self.track_id = player.track_id;
        self.playback_revision = revision;
        self.playing = next_playing;
        self.can_seek = next_can_seek;
        self.duration_s = next_duration_s;
        self.duration_ms = next_duration_ms;
        self.last_reported_time_s = reported_time_s;
        self.theme = next_theme;
        self.locale = next_locale;
        self.compact = next_compact;

        let next_duration_sec = clock_seconds(next_duration_s);
        if next_duration_sec != self.cached_duration_sec {
            self.cached_duration_sec = next_duration_sec;
            self.cached_duration_text = SharedString::from(format_clock(next_duration_s));
        }

        let shown_time_s = if self.seek_revision == Some(revision) {
            self.scrub_seconds.unwrap_or(reported_time_s)
        } else {
            self.interpolated_seconds(now)
        };
        let elapsed_changed = self.update_elapsed_cache(shown_time_s);

        let mut slider_changed = false;
        if self.seek_revision.is_none() {
            let value = (shown_time_s as f32).clamp(0.0, max);
            if interrupted || self.seek.read(cx).max_value() != max {
                self.seek = cx.new(|_| {
                    SliderState::new()
                        .min(0.0)
                        .max(max)
                        .step(0.1_f32.min(max))
                        .default_value(value)
                });
                self.seek_sub = subscribe_seek(self.state.clone(), &self.seek, window, cx);
                slider_changed = true;
            } else if (self.seek.read(cx).value().end() - value).abs() > 0.001 {
                self.seek
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
                slider_changed = true;
            }
        }

        self.sync_tick_task(window, cx);

        if visual_changed
            || track_or_rev_changed
            || reported_changed
            || playing_changed
            || duration_changed
            || interrupted
            || elapsed_changed
            || slider_changed
        {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn render_count_for_test(&self) -> usize {
        self.render_count
    }

    #[cfg(test)]
    pub(crate) fn animation_wakeups_for_test(&self) -> usize {
        self.animation_wakeups
    }

    #[cfg(test)]
    pub(crate) fn has_active_tick_task_for_test(&self) -> bool {
        self.tick_task.is_some()
    }

    #[cfg(test)]
    pub(crate) fn seek_value_for_test(&self, cx: &gpui_kit::App) -> f32 {
        self.seek.read(cx).value().end()
    }

    #[cfg(test)]
    pub(crate) fn elapsed_text_for_test(&self) -> &str {
        self.cached_elapsed_text.as_ref()
    }
}

fn subscribe_seek(
    state: Entity<WorkbenchState>,
    seek: &Entity<SliderState>,
    window: &mut Window,
    cx: &mut Context<PlaybackProgressView>,
) -> Subscription {
    cx.subscribe_in(
        seek,
        window,
        move |this, _seek, event: &SliderEvent, window, cx| match event {
            SliderEvent::Change(value) => {
                let snapshot = state.read(cx);
                let revision = snapshot.playback_revision();
                if !can_seek(snapshot.player_snapshot())
                    || this.seek_revision.is_some_and(|active| active != revision)
                {
                    return;
                }
                let was_scrubbing = this.seek_revision.is_some();
                let seconds = f64::from(value.end());
                this.seek_revision = Some(revision);
                this.scrub_seconds = Some(seconds);
                this.update_elapsed_cache(seconds);
                this.sync_tick_task(window, cx);
                if !was_scrubbing {
                    cx.emit(PlaybackProgressEvent::Scrubbing(true));
                }
                cx.notify();
            }
            SliderEvent::Release(_) => {
                let revision = this.seek_revision.take();
                let seconds = this.scrub_seconds.take();
                if revision.is_some() {
                    cx.emit(PlaybackProgressEvent::Scrubbing(false));
                }
                let snapshot = state.read(cx);
                if let Some(seconds) = seconds
                    && revision == Some(snapshot.playback_revision())
                    && can_seek(snapshot.player_snapshot())
                {
                    state.update(cx, |state, cx| state.seek(seconds, cx));
                }
                this.sync_from_state(window, cx);
                cx.notify();
            }
        },
    )
}

impl Render for PlaybackProgressView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        let _subscription = &self.seek_sub;
        let seek_label = rv_i18n::t(self.locale, "player.seek").to_owned();
        let seek = TrackSlider::new("player-seek", &self.seek, seek_label, self.theme)
            .disabled(!self.can_seek)
            .flex_1()
            .hover_track_height(SEEK_HOVER_TRACK_H);
        div()
            .id("player-progress")
            .flex_row_dir(cx)
            .items_center()
            .when(self.compact, |this| this.gap_1())
            .when(!self.compact, |this| this.gap_2())
            .w_full()
            .max_w(PROGRESS_MAX_W)
            .child(
                time_label(
                    "player-elapsed",
                    self.cached_elapsed_text.clone(),
                    SharedString::new_static(""),
                    &self.theme,
                )
                .text_end(cx),
            )
            .child(seek)
            .child(
                time_label(
                    "player-duration",
                    self.cached_duration_text.clone(),
                    SharedString::new_static(""),
                    &self.theme,
                )
                .text_start(cx),
            )
            .test_support()
    }
}

fn active_playing(player: &PlayerStateSnapshot) -> bool {
    player.status == PlayerStatus::Playing && player.track_id.is_some() && player.duration > 0.0
}

fn can_seek(player: &PlayerStateSnapshot) -> bool {
    player.track_id.is_some()
        && player.duration > 0.0
        && matches!(player.status, PlayerStatus::Playing | PlayerStatus::Paused)
}

fn seek_max(duration: f64) -> f32 {
    if duration > 0.0 { duration as f32 } else { 1.0 }
}

fn clock_seconds(seconds: f64) -> i64 {
    if !seconds.is_finite() || seconds < 0.0 {
        0
    } else {
        seconds as i64
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, Entity, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
    };
    use rv_app::{AppService, AppServiceConfig};
    use rv_audio::{PlayerStateSnapshot, PlayerStatus};
    use rv_core::PlaybackMode;

    use super::*;
    use crate::layout::UnifiedFooter;

    fn boot_footer(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::AnyWindowHandle,
        Entity<UnifiedFooter>,
        Entity<PlaybackProgressView>,
        Entity<WorkbenchState>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path: PathBuf = dir.path().to_owned();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tokio");
        let handle = runtime.handle().clone();
        cx.on_quit(move || {
            drop(runtime);
            drop(dir);
        });
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(&path)).expect("app service"),
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            let state = cx.new(|cx| WorkbenchState::new(Arc::clone(&app), handle, cx));
            let mut footer_out = None;
            let (window, _) = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(1200.), px(120.)),
                    })),
                    ..WindowOptions::default()
                },
                cx,
                |window, cx| {
                    let footer = cx.new(|cx| UnifiedFooter::new(state.clone(), window, cx));
                    footer_out = Some(footer.clone());
                    footer
                },
            )
            .expect("window");
            let footer = footer_out.expect("footer");
            let progress = footer.read(cx).progress_view_for_test().clone();
            (window, footer, progress, state)
        })
    }

    fn playing_snapshot(track_id: i64, current_time: f64, duration: f64) -> PlayerStateSnapshot {
        PlayerStateSnapshot {
            track_id: Some(track_id),
            status: PlayerStatus::Playing,
            current_time,
            duration,
            title: "Track Title".into(),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            volume: 0.8,
            muted: false,
            mode: PlaybackMode::Sequential,
            ..PlayerStateSnapshot::default()
        }
    }

    #[gpui_kit::test]
    fn active_ticks_notify_only_progress_view_without_invalidating_footer(cx: &mut TestAppContext) {
        let (window, footer, progress, state) = boot_footer(cx);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        cx.update_window(window, |_, window, cx| {
            assert_eq!(
                window.find("footer-cover-frame").bounds().size,
                size(px(44.), px(44.))
            );
            assert_eq!(
                window.find("footer-brand-mark").bounds().size,
                size(px(28.), px(28.))
            );
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "idle footer must not wake"
            );
        })
        .unwrap();

        let footer_notifies = Arc::new(AtomicUsize::new(0));
        let progress_notifies = Arc::new(AtomicUsize::new(0));
        let _obs = cx.update(|cx| {
            let f = footer_notifies.clone();
            let p = progress_notifies.clone();
            vec![
                cx.observe(&footer, move |_, _| {
                    f.fetch_add(1, Ordering::SeqCst);
                }),
                cx.observe(&progress, move |_, _| {
                    p.fetch_add(1, Ordering::SeqCst);
                }),
            ]
        });

        // Idle start must schedule 0 wakeups.
        assert!(!cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| progress.read(cx).animation_wakeups_for_test()),
            0
        );

        // Start playback via preview snapshot.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(playing_snapshot(1, 0.0, 60.0), None, cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        assert!(cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        let _footer_renders_before = cx.read(|cx| footer.read(cx).render_count_for_test());
        let progress_renders_before = cx.read(|cx| progress.read(cx).render_count_for_test());
        footer_notifies.store(0, Ordering::SeqCst);
        progress_notifies.store(0, Ordering::SeqCst);

        // Advance 1.1s at ~60Hz: normal frame draws splice only PlaybackProgressView.
        cx.executor().advance_clock(Duration::from_millis(1100));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();

        assert_eq!(
            footer_notifies.load(Ordering::SeqCst),
            0,
            "60Hz progress ticks must not notify UnifiedFooter"
        );
        #[cfg(feature = "gpui-fast")]
        assert_eq!(
            cx.read(|cx| footer.read(cx).render_count_for_test()),
            _footer_renders_before,
            "UnifiedFooter metadata/controls must not re-render on progress ticks"
        );
        assert!(
            progress_notifies.load(Ordering::SeqCst) >= 30,
            "PlaybackProgressView should animate smoothly at ~60Hz"
        );
        assert!(cx.read(|cx| progress.read(cx).render_count_for_test()) > progress_renders_before);
        assert!(cx.read(|cx| progress.read(cx).seek_value_for_test(cx)) > 1.0);
        cx.update_window(window, |_, window, _| {
            assert_eq!(window.find("player-elapsed").label(), Some("0:01"));
        })
        .unwrap();

        // Pure WorkbenchState PlaybackTick must also notify only PlaybackProgressView.
        footer_notifies.store(0, Ordering::SeqCst);
        progress_notifies.store(0, Ordering::SeqCst);
        cx.update(|cx| {
            let tick = state.read(cx).playback_tick().clone();
            tick.update(cx, |tick, cx| {
                tick.0 = tick.0.wrapping_add(1);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert_eq!(footer_notifies.load(Ordering::SeqCst), 0);
        #[cfg(feature = "gpui-fast")]
        assert_eq!(
            cx.read(|cx| footer.read(cx).render_count_for_test()),
            _footer_renders_before
        );
    }

    #[gpui_kit::test]
    fn pausing_stopping_and_dropping_drop_pending_wakeups_to_zero(cx: &mut TestAppContext) {
        let (window, _footer, progress, state) = boot_footer(cx);
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(playing_snapshot(1, 5.0, 120.0), None, cx);
            });
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        assert!(cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));

        cx.executor().advance_clock(Duration::from_millis(80));
        cx.run_until_parked();
        assert!(cx.read(|cx| progress.read(cx).animation_wakeups_for_test()) >= 4);

        // Pause -> 0 timers, 0 wakeups, renders cached snapshot.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                let mut paused = playing_snapshot(1, 5.0, 120.0);
                paused.status = PlayerStatus::Paused;
                state.set_playback_preview(paused, None, cx);
            });
        });
        cx.run_until_parked();
        assert!(!cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        let wakeups_at_pause = cx.read(|cx| progress.read(cx).animation_wakeups_for_test());
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| progress.read(cx).animation_wakeups_for_test()),
            wakeups_at_pause,
            "paused playback must have 0 wakeups"
        );
        assert!(cx.read(|cx| progress.read(cx).elapsed_text_for_test() == "0:05"));

        // Resume, then stop -> 0 timers, 0 wakeups.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(playing_snapshot(1, 12.0, 120.0), None, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        cx.executor().advance_clock(Duration::from_millis(48));
        cx.run_until_parked();

        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(PlayerStateSnapshot::default(), None, cx);
            });
        });
        cx.run_until_parked();
        assert!(!cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        let wakeups_at_stop = cx.read(|cx| progress.read(cx).animation_wakeups_for_test());
        cx.executor().advance_clock(Duration::from_secs(3));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| progress.read(cx).animation_wakeups_for_test()),
            wakeups_at_stop,
            "stopped playback must have 0 wakeups"
        );
        assert!(cx.read(|cx| progress.read(cx).elapsed_text_for_test() == "0:00"));

        // Zero-duration playing snapshot must also keep 0 timers.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(playing_snapshot(2, 0.0, 0.0), None, cx);
            });
        });
        cx.run_until_parked();
        assert!(!cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(
            cx.read(|cx| progress.read(cx).animation_wakeups_for_test()),
            wakeups_at_stop
        );

        // Resume then close window (unmount/drop) -> task cancels immediately.
        cx.update(|cx| {
            state.update(cx, |state, cx| {
                state.set_playback_preview(playing_snapshot(1, 1.0, 60.0), None, cx);
            });
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| progress.read(cx).has_active_tick_task_for_test()));
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
        drop(progress);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
    }
}
