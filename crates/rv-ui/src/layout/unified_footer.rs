//! 72px transport: artwork, seek, and volume.

use super::playback_progress::{PlaybackProgressEvent, PlaybackProgressView};
use crate::cover::{TrackCover, track_cover};
use crate::state::{TrackSelectionSlice, WorkbenchState};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::component::Disableable;
use gpui_kit::component::button::ButtonRounded;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, IntoElement, MouseButton, ParentElement, Pixels, Render, Role,
    SharedString, Styled, Subscription, Window, accesskit, div, px,
};
use rv_audio::PlayerStatus;
use rv_core::{FOOTER_HEIGHT, PlaybackMode};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::cover_art::CoverSize;
use rv_ui_kit::components::{
    BrandMark, MonoButton, MonoButtonSize, MonoButtonVariant, TrackSlider,
};
use rv_ui_kit::theme::metrics;
use rv_ui_kit::theme::tabular_font_features;
use std::rc::Rc;

/// Footer clusters: left/right minimums, the now-playing block, and the right cluster's
/// width at the ultra-compact / compact / regular breakpoints.
const SIDE_CLUSTER_MIN_W: gpui_kit::Pixels = px(96.);
const NOW_PLAYING_MIN_W: gpui_kit::Pixels = px(148.);
const RIGHT_CLUSTER_W_ULTRA: gpui_kit::Pixels = px(112.);
const RIGHT_CLUSTER_W_COMPACT: gpui_kit::Pixels = px(136.);
const RIGHT_CLUSTER_W: gpui_kit::Pixels = px(220.);
/// Volume slider width (compact / regular), its floor, and the floor of the time labels.
const VOLUME_W_COMPACT: gpui_kit::Pixels = px(44.);
const VOLUME_W: gpui_kit::Pixels = px(80.);
const VOLUME_MIN_W: gpui_kit::Pixels = px(32.);
const TIME_LABEL_MIN_W: gpui_kit::Pixels = px(40.);
const COVER_SIZE: Pixels = px(44.);
const BRAND_COVER_SIZE: Pixels = px(28.);

/// Playback footer.
#[derive(Debug)]
pub struct UnifiedFooter {
    state: Entity<WorkbenchState>,
    selection_slice: Entity<TrackSelectionSlice>,
    progress: Entity<PlaybackProgressView>,
    volume: Entity<SliderState>,
    volume_sub: Subscription,
    _subs: Vec<Subscription>,
    volume_dragging: bool,
    mute_tooltip_suppressed: bool,
    #[cfg(test)]
    render_count: usize,
}

impl UnifiedFooter {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let snapshot = state.read(cx).player_snapshot().clone();
        let shown_volume = if snapshot.muted {
            0.0
        } else {
            (snapshot.volume * 100.0) as f32
        };
        let volume = cx.new(|_cx| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(shown_volume)
        });
        let progress = cx.new(|cx| PlaybackProgressView::new(state.clone(), window, cx));
        let volume_sub = subscribe_volume(state.clone(), &volume, window, cx);
        let selection_slice = state.read(cx).selection_slice().clone();
        let cover_tick = state.read(cx).cover_tick().clone();
        let subs = vec![
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.sync_volume(window, cx);
                cx.notify();
            }),
            cx.observe(&selection_slice, |_, _, cx| cx.notify()),
            cx.subscribe(&progress, |this, _, event: &PlaybackProgressEvent, cx| {
                let PlaybackProgressEvent::Scrubbing(scrubbing) = *event;
                if this.mute_tooltip_suppressed != scrubbing {
                    this.mute_tooltip_suppressed = scrubbing;
                    cx.notify();
                }
            }),
            cx.observe(&cover_tick, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                let inactive = !window.is_window_active();
                if this.mute_tooltip_suppressed != inactive {
                    this.mute_tooltip_suppressed = inactive;
                    cx.notify();
                }
            }),
        ];
        Self {
            state,
            selection_slice,
            progress,
            volume,
            volume_sub,
            _subs: subs,
            volume_dragging: false,
            mute_tooltip_suppressed: false,
            #[cfg(test)]
            render_count: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn progress_view_for_test(&self) -> &Entity<PlaybackProgressView> {
        &self.progress
    }

    #[cfg(test)]
    pub(crate) fn render_count_for_test(&self) -> usize {
        self.render_count
    }
}

fn subscribe_volume(
    state: Entity<WorkbenchState>,
    volume: &Entity<SliderState>,
    window: &mut Window,
    cx: &mut Context<UnifiedFooter>,
) -> Subscription {
    cx.subscribe_in(
        volume,
        window,
        move |this, _volume, event: &SliderEvent, window, cx| match event {
            SliderEvent::Change(value) => {
                this.volume_dragging = true;
                this.mute_tooltip_suppressed = true;
                let gain = f64::from(value.end()) / 100.0;
                state.update(cx, |state, cx| state.preview_volume(gain, cx));
                cx.notify();
            }
            SliderEvent::Release(value) => {
                let gain = f64::from(value.end()) / 100.0;
                state.update(cx, |state, cx| state.set_volume(gain, cx));
                this.volume_dragging = false;
                this.mute_tooltip_suppressed = false;
                this.sync_volume(window, cx);
                cx.notify();
            }
        },
    )
}

impl UnifiedFooter {
    fn sync_volume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let player = self.state.read(cx).player_snapshot();
        if !self.volume_dragging {
            let shown = if player.muted {
                0.0
            } else {
                (player.volume * 100.0) as f32
            };
            if (self.volume.read(cx).value().end() - shown).abs() > 0.5 {
                self.volume
                    .update(cx, |slider, cx| slider.set_value(shown, window, cx));
            }
        }
    }
}

impl Render for UnifiedFooter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        let _subscription = &self.volume_sub;
        let snapshot = self.state.read(cx);
        let theme = snapshot.mono_theme();
        let viewport_w = snapshot.viewport().0;
        let compact = viewport_w > 0.0 && viewport_w < 720.0;
        let ultra = viewport_w > 0.0 && viewport_w < 560.0;
        let mut player = snapshot.player_snapshot().clone();
        if let Some(row) = snapshot.playing_track() {
            player.title = row.title.clone().unwrap_or_default();
            player.artist.clone_from(&row.artist);
            player.album.clone_from(&row.album);
            player.has_cover = row.has_cover;
            player.cover_hash.clone_from(&row.cover_hash);
        }
        let locale_stopped = snapshot.t("player.stopped").to_owned();
        let state = self.state.clone();
        let playing = player.status == PlayerStatus::Playing;
        let untitled = snapshot.t("library.table.untitled").to_owned();
        let unknown = snapshot.t("library.table.unknownArtist").to_owned();
        let has_track = player.track_id.is_some();
        let title = if has_track {
            if player.title.trim().is_empty() {
                untitled.clone()
            } else {
                player.title.clone()
            }
        } else {
            locale_stopped.clone()
        };
        let meta = if has_track {
            match (&player.artist, &player.album) {
                (Some(artist), Some(album)) if !artist.is_empty() && !album.is_empty() => {
                    format!("{artist} — {album}")
                }
                (Some(artist), _) if !artist.is_empty() => artist.clone(),
                (_, Some(album)) if !album.is_empty() => album.clone(),
                _ => unknown.clone(),
            }
        } else {
            String::new()
        };
        let can_navigate = has_track || !player.queue.is_empty();
        let can_start = can_navigate || !snapshot.tracks_page().rows.is_empty();
        let volume_pct = if player.muted {
            "0%".to_owned()
        } else {
            format!("{}%", (player.volume * 100.0).round() as i32)
        };
        let volume_aria = if player.muted {
            format!("{} {}", snapshot.t("player.volume.muted"), volume_pct)
        } else {
            format!("{} {}", snapshot.t("player.volume"), volume_pct)
        };
        let mute_label = if player.muted {
            snapshot.t("player.unmute")
        } else {
            snapshot.t("player.mute")
        };
        let dismiss = snapshot.t("player.error.dismiss");
        let (mode_icon, mode_key) = mode_presentation(player.mode);
        let mode_label = format!(
            "{}: {}",
            snapshot.t("player.mode.label"),
            snapshot.t(mode_key)
        );
        let mut status = Vec::new();
        if player.status == PlayerStatus::Loading {
            status.push(snapshot.t(if player.is_transcoded {
                "player.transcodingPreview"
            } else {
                "player.loading"
            }));
        }
        let (ai_runs, long_tasks) = snapshot.running_jobs();
        if ai_runs > 0 {
            status.push(format!("{} {}", snapshot.t("shell.ai.label"), ai_runs));
        }
        if long_tasks > 0 {
            status.push(format!(
                "{} {}",
                snapshot.t("shell.dock.transcodeQueue"),
                long_tasks
            ));
        }
        let selected_count = self.selection_slice.read(cx).selected_track_ids().len();
        let selection_label = (selected_count > 1).then(|| {
            snapshot.t_args(
                "library.selection.badgeCount",
                &[("count", &selected_count.to_string())],
            )
        });
        let volume_label = snapshot.t("player.volume");
        let footer_label = SharedString::from(snapshot.t("shell.footer.label"));
        let volume = TrackSlider::new("player-volume", &self.volume, volume_label, theme)
            .width(if compact { VOLUME_W_COMPACT } else { VOLUME_W })
            .min_width(VOLUME_MIN_W);
        let progress = self.progress.clone();
        div()
            .id("unified-footer")
            .role(gpui_kit::Role::ContentInfo)
            .aria_label(footer_label)
            .h(px(FOOTER_HEIGHT as f32))
            .w_full()
            .overflow_hidden()
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .when(compact, |this| this.px_2().gap_2())
            .when(!compact, |this| this.px_3().gap_3())
            .bg(theme.bg_chrome)
            .border_t(px(1.))
            .border_color(theme.border)
            .child(left_zone(
                &theme,
                &title,
                &meta,
                &locale_stopped,
                has_track,
                &player,
                &dismiss,
                compact,
                ultra,
                state.clone(),
                cx,
            ))
            .child(center_zone(
                &theme,
                playing,
                can_navigate,
                can_start,
                !has_track && player.status == PlayerStatus::Idle,
                mode_icon,
                &mode_label,
                progress,
                state.clone(),
                cx,
            ))
            .child(right_zone(
                &theme,
                player.muted,
                player.volume,
                &mute_label,
                &volume_pct,
                &volume_aria,
                selection_label,
                status.join(" · "),
                volume,
                compact,
                ultra,
                self.mute_tooltip_suppressed,
                state,
                cx,
            ))
            .test_support()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed precomputed footer state from one render pass"
)]
fn left_zone(
    theme: &rv_ui_kit::theme::MonoTheme,
    title: &str,
    meta: &str,
    stopped: &str,
    has_track: bool,
    player: &rv_audio::PlayerStateSnapshot,
    dismiss: &str,
    compact: bool,
    ultra: bool,
    state: Entity<WorkbenchState>,
    cx: &mut Context<UnifiedFooter>,
) -> impl IntoElement {
    let width = if ultra {
        120.
    } else if compact {
        164.
    } else {
        286.
    };
    let track_id = player.track_id.unwrap_or(0);
    let subtitle = if meta.is_empty() {
        None
    } else {
        Some(meta.to_owned())
    };
    div()
        .id("footer-left")
        .flex_row_dir(cx)
        .flex_initial()
        .flex_shrink(1.)
        .min_w(SIDE_CLUSTER_MIN_W)
        .items_center()
        .gap(metrics::SPACE_10)
        .w(px(width))
        .child(if has_track && player.has_cover {
            track_cover(
                &state,
                TrackCover {
                    track_id,
                    cover_hash: player.cover_hash.clone().map(SharedString::from),
                    has_cover: true,
                    cleared: false,
                    size: CoverSize::Md,
                    preview: true,
                    title: Some(title.to_owned().into()),
                    subtitle: subtitle.map(SharedString::from),
                },
                cx,
            )
            .into_any_element()
        } else {
            div()
                .id("footer-cover-frame")
                .test_support()
                .size(COVER_SIZE)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme.radius_md))
                .bg(theme.bg_subtle)
                .border_1()
                .border_color(theme.border)
                .child(
                    BrandMark::new(BRAND_COVER_SIZE, *theme)
                        .id("footer-brand-mark")
                        .spinning(player.status == PlayerStatus::Playing),
                )
                .into_any_element()
        })
        .child(
            div()
                .flex()
                .flex_col()
                .justify_center()
                .flex_1()
                .min_w(px(0.))
                .max_w(px(width - 56.))
                .overflow_hidden()
                .text_start(cx)
                .when(player.error_message.is_some(), |this| {
                    let message = player.error_message.clone().unwrap_or_default();
                    let state = state.clone();
                    this.child(
                        AlertBanner::new("footer-error", AlertTone::Err, "", message, *theme)
                            .inline()
                            .dismissible("player-error-dismiss", dismiss, move |_, _, cx| {
                                state.update(cx, |state, cx| state.dismiss_player_error(cx));
                            }),
                    )
                })
                .when(has_track, |this| {
                    let locate_state = state.clone();
                    let track_id = player.track_id;
                    let on_locate: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
                        if let Some(track_id) = track_id {
                            locate_state.update(cx, |state, cx| {
                                state.locate_track(track_id, state.active_worklist_id(), cx);
                            });
                        }
                    });
                    let click_locate = Rc::clone(&on_locate);
                    this.child(
                        MonoButton::bare("footer-title")
                            .focus_ring()
                            .build_base(theme)
                            .role(Role::Link)
                            .accessibility_label(SharedString::from(title.to_owned()))
                            .justify_start()
                            .max_w_full()
                            .min_w_0()
                            .rounded(px(theme.radius_sm))
                            .text_size(metrics::FONT_SIZE_MD)
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(theme.fg)
                            .hover(|style| style.underline())
                            .capture_any_mouse_down(|event, window, _cx| {
                                if event.button == MouseButton::Left {
                                    window.prevent_default();
                                }
                            })
                            .on_click(move |_event, _window, cx| {
                                cx.stop_propagation();
                                click_locate(cx);
                            })
                            .on_a11y_action(accesskit::Action::Click, move |_, _, cx| {
                                on_locate(cx);
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .test_text(SharedString::from(title.to_owned()))
                                    .child(title.to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .id("footer-meta")
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg_2)
                            .child(meta.to_owned().test_text(meta.to_owned()))
                            .test_support(),
                    )
                })
                .when(player.error_message.is_none() && !has_track, |this| {
                    this.child(
                        div()
                            .id("player-stopped-label")
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg_3)
                            .aria_label(SharedString::from(stopped.to_owned()))
                            .child(stopped.to_owned())
                            .test_support(),
                    )
                }),
        )
        .test_support()
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed precomputed footer state from one render pass"
)]
fn center_zone(
    theme: &rv_ui_kit::theme::MonoTheme,
    playing: bool,
    can_navigate: bool,
    can_start: bool,
    stop_disabled: bool,
    mode_icon: IconName,
    mode_label: &str,
    progress: Entity<PlaybackProgressView>,
    state: Entity<WorkbenchState>,
    cx: &mut Context<UnifiedFooter>,
) -> impl IntoElement {
    let previous = state.read(cx).t("player.previous");
    let toggle = state.read(cx).t(if playing {
        "player.pause"
    } else {
        "player.play"
    });
    let stop = state.read(cx).t("player.stop");
    let next = state.read(cx).t("player.next");
    let rtl = state.read(cx).is_rtl();
    div()
        .id("footer-center")
        .flex_1()
        .min_w(NOW_PLAYING_MIN_W)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_1()
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_6)
                .child(transport(
                    "player-previous",
                    if rtl {
                        IconName::SkipForward
                    } else {
                        IconName::SkipBack
                    },
                    &previous,
                    None,
                    !can_navigate,
                    &state,
                    theme,
                    cx,
                    |state, cx| {
                        state.play_previous(cx);
                    },
                ))
                .child(play_button(
                    if playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    },
                    &toggle,
                    !can_start,
                    &state,
                    theme,
                    cx,
                ))
                .child(transport(
                    "player-stop",
                    IconName::Square,
                    &stop,
                    None,
                    stop_disabled,
                    &state,
                    theme,
                    cx,
                    |state, cx| {
                        state.stop_playback(cx);
                    },
                ))
                .child(transport(
                    "player-next",
                    if rtl {
                        IconName::SkipBack
                    } else {
                        IconName::SkipForward
                    },
                    &next,
                    None,
                    !can_navigate,
                    &state,
                    theme,
                    cx,
                    |state, cx| {
                        state.play_next(cx);
                    },
                ))
                .child(transport(
                    "playback-mode-trigger",
                    mode_icon,
                    mode_label,
                    Some(state.read(cx).player_snapshot().mode != PlaybackMode::Sequential),
                    false,
                    &state,
                    theme,
                    cx,
                    |state, cx| {
                        state.cycle_playback_mode(cx);
                    },
                )),
        )
        .child(progress)
        .test_support()
}

#[expect(
    clippy::too_many_arguments,
    reason = "render helper fed precomputed footer state from one render pass"
)]
fn right_zone(
    theme: &rv_ui_kit::theme::MonoTheme,
    muted: bool,
    volume_gain: f64,
    mute_label: &str,
    volume_pct: &str,
    volume_aria: &str,
    selection_label: Option<String>,
    status: String,
    volume: impl IntoElement,
    compact: bool,
    ultra: bool,
    suppress_mute_tooltip: bool,
    state: Entity<WorkbenchState>,
    cx: &mut Context<UnifiedFooter>,
) -> impl IntoElement {
    let mute_btn = MonoButton::icon_only(
        "player-mute",
        volume_icon(muted, volume_gain),
        mute_label.to_owned(),
    )
    .variant(MonoButtonVariant::Ghost)
    .tooltip(!suppress_mute_tooltip)
    .active_toggle(muted)
    .build_base(theme);
    let mute_btn = mute_btn.on_click(cx.listener({
        let state = state.clone();
        move |this, _, _, cx| {
            this.mute_tooltip_suppressed = true;
            state.update(cx, |state, cx| state.toggle_mute(cx));
            cx.notify();
        }
    }));
    div()
        .id("footer-right")
        .min_w(SIDE_CLUSTER_MIN_W)
        .w(if ultra {
            RIGHT_CLUSTER_W_ULTRA
        } else if compact {
            RIGHT_CLUSTER_W_COMPACT
        } else {
            RIGHT_CLUSTER_W
        })
        .flex_shrink(1.)
        .flex_initial()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_row_dir(cx)
                .items_center()
                .justify_flex_end()
                .when(compact, |this| this.gap_1())
                .when(!compact, |this| this.gap_2())
                .child(
                    div()
                        .id("player-mute-wrap")
                        .on_hover(cx.listener(|this, _hovered: &bool, _, cx| {
                            if this.mute_tooltip_suppressed {
                                this.mute_tooltip_suppressed = false;
                                cx.notify();
                            }
                        }))
                        .child(mute_btn),
                )
                .child(volume)
                .child(
                    time_label("player-volume-percent", volume_pct, volume_aria, theme)
                        .text_end(cx),
                ),
        )
        .when(selection_label.is_some() || !status.is_empty(), |this| {
            this.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .when_some(selection_label, |row, label| {
                        row.child(StatusBadge::new(
                            "footer-selection-count",
                            label,
                            BadgeVariant::Neutral,
                            *theme,
                        ))
                    })
                    .when(!status.is_empty(), |row| {
                        row.child(
                            div()
                                .id("footer-background-status")
                                .min_w_0()
                                .flex_shrink_1()
                                .text_end(cx)
                                .text_size(metrics::FONT_SIZE_2XS)
                                .text_color(theme.fg_3)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .test_text(SharedString::from(status.clone()))
                                .child(status)
                                .test_support(),
                        )
                    }),
            )
        })
        .test_support()
}

#[expect(
    clippy::too_many_arguments,
    reason = "one transport control: its id, icon, label, state flags and action"
)]
fn transport(
    id: &'static str,
    icon: IconName,
    label: &str,
    toggle_active: Option<bool>,
    disabled: bool,
    state: &Entity<WorkbenchState>,
    theme: &rv_ui_kit::theme::MonoTheme,
    _cx: &gpui_kit::App,
    apply: impl Fn(&mut WorkbenchState, &mut Context<WorkbenchState>) + 'static,
) -> impl IntoElement {
    let state = state.clone();
    let label = label.to_owned();
    let button = MonoButton::icon_only(id, icon, label.clone());
    let button = if let Some(active) = toggle_active {
        button.active_toggle(active).build_base(theme)
    } else {
        button.variant(MonoButtonVariant::Ghost).build_base(theme)
    };
    div()
        .id(SharedString::from(format!("{id}-wrap")))
        .aria_label(SharedString::from(label.to_owned()))
        .test_support()
        .child(
            button
                .disabled(disabled)
                .on_click(move |_event, _window, cx| {
                    state.update(cx, |state, cx| apply(state, cx));
                }),
        )
}

fn play_button(
    icon: IconName,
    label: &str,
    disabled: bool,
    state: &Entity<WorkbenchState>,
    theme: &rv_ui_kit::theme::MonoTheme,
    cx: &gpui_kit::App,
) -> impl IntoElement {
    let state = state.clone();
    let label = label.to_owned();
    div()
        .id("player-play-pause-wrap")
        .aria_label(SharedString::from(label.clone()))
        .test_support()
        .child(
            MonoButton::icon_only("player-play-pause", icon, label)
                .variant(MonoButtonVariant::Primary)
                .size(MonoButtonSize::Md)
                .build(theme, cx)
                .rounded(ButtonRounded::Size(metrics::RADIUS_FULL))
                .disabled(disabled)
                .on_click(move |_event, _window, cx| {
                    state.update(cx, |state, cx| state.toggle_play_pause(cx));
                }),
        )
}

pub(crate) fn volume_icon(muted: bool, volume: f64) -> IconName {
    if muted || volume <= 0.0 {
        IconName::VolumeX
    } else {
        IconName::Volume2
    }
}

pub(super) fn time_label(
    id: &'static str,
    text: impl Into<SharedString>,
    aria: impl Into<SharedString>,
    theme: &rv_ui_kit::theme::MonoTheme,
) -> impl IntoElement + Styled {
    let text: SharedString = text.into();
    let aria: SharedString = aria.into();
    let aria = if aria.is_empty() { text.clone() } else { aria };
    div()
        .id(id)
        .min_w(if id == "player-volume-percent" {
            VOLUME_MIN_W
        } else {
            TIME_LABEL_MIN_W
        })
        .flex_shrink_0()
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .font_features(tabular_font_features())
        .aria_label(aria)
        .test_text(text.clone())
        .child(text)
        .test_support()
}

fn mode_presentation(mode: PlaybackMode) -> (IconName, &'static str) {
    match mode {
        PlaybackMode::Sequential => (IconName::ListOrdered, "player.mode.sequential"),
        PlaybackMode::RepeatAll => (IconName::Repeat, "player.mode.repeatAll"),
        PlaybackMode::RepeatOne => (IconName::Repeat1, "player.mode.repeatOne"),
        PlaybackMode::Random => (IconName::Dices, "player.mode.random"),
        PlaybackMode::Shuffle => (IconName::Shuffle, "player.mode.shuffle"),
    }
}

pub(crate) fn format_clock(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_owned();
    }
    let total = seconds as i64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Bounds, Point, TestAppContext, WindowBounds, WindowOptions, size};
    use rv_app::{AppService, AppServiceConfig};
    use rv_audio::PlayerStateSnapshot;
    use std::sync::Arc;

    #[gpui_kit::test]
    fn footer_title_exposes_link_semantics_and_disabled_play_stays_inert(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().to_owned();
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
        let (window, state) = cx.update(|cx| {
            gpui_kit::init(cx);
            let state = cx.new(|cx| WorkbenchState::new(Arc::clone(&app), handle, cx));
            let (window, _) = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(1200.), px(120.)),
                    })),
                    ..WindowOptions::default()
                },
                cx,
                |window, cx| cx.new(|cx| UnifiedFooter::new(state.clone(), window, cx)),
            )
            .expect("footer window");
            (window, state)
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let play = window.find("player-play-pause");
            assert_eq!(play.disabled(), Some(true));
            window.click("player-play-pause", cx);
            assert_eq!(state.read(cx).player_snapshot().status, PlayerStatus::Idle);

            state.update(cx, |state, cx| {
                let snap = PlayerStateSnapshot {
                    track_id: Some(42),
                    status: PlayerStatus::Playing,
                    title: "Link Track".into(),
                    ..Default::default()
                };
                state.set_playback_preview(snap, None, cx);
            });
            window.render_frame(cx);
            let link = window.find("footer-title");
            assert_eq!(link.role(), Some(Role::Link));
            assert_eq!(link.label(), Some("Link Track"));
        })
        .unwrap();
    }
}
