#![forbid(unsafe_code)]

//! Built-in responsive player plugin with four layout archetypes.

mod bar;
mod card;
mod cover;
mod layout;
mod metadata;
pub mod progress;
mod split_card;
mod square_widget;
mod volume;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, Div, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Rems, Render, RenderImage,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    div, prelude::FluentBuilder as _, px, size,
};
use rv_app::{AppService, PlaybackUiSnapshot};
use rv_audio::PlayerStatus;
use rv_components::{
    AlertBanner, AlertTone, BrandMark, ControlSize, CoverArt, CoverSize, MonoButton,
    MonoButtonVariant, SliderEvent, SliderState,
};
use rv_core::{Locale, PlaybackMode};
use rv_plugin_api::{
    EntryManifest, HostEvent, LauncherContribution, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SimplePluginModule, SurfaceKind,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::progress::{PlaybackProgressView, ProgressProps};

/// Canonical plugin identifier for the player module.
pub const ID: &str = "player";

const BAR_MIN_WIDTH_PX: f32 = 320.;
const BAR_MIN_HEIGHT_PX: f32 = 56.;
const SQUARE_MIN_WIDTH_PX: f32 = 200.;
const SQUARE_MIN_HEIGHT_PX: f32 = 180.;
const CARD_MIN_WIDTH_PX: f32 = 200.;
const CARD_MIN_HEIGHT_PX: f32 = 240.;
/// Monotonic comfort caps for horizontal bar/banner spans. A taller row never stalls in
/// a dead zone: 3→4→5→6→7 rows grows 68→96→128→160→196px, and 8+ rows is fully uncapped.
const BAR_CAP_3_ROWS_PX: f32 = 68.;
const BAR_CAP_4_ROWS_PX: f32 = 96.;
const BAR_CAP_5_ROWS_PX: f32 = 128.;
const BAR_CAP_6_ROWS_PX: f32 = 160.;
const BAR_CAP_7_ROWS_PX: f32 = 196.;

/// Re-exports used by host integration tests when `test-support` is enabled.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::ID;
    pub use crate::progress::{PlaybackProgressView, ProgressProps};
}

/// Returns the built-in player plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(ID, "player.name", vec![Rc::new(PlayerEntry::new())])
}

#[derive(Debug)]
struct PlayerEntry {
    manifest: EntryManifest,
}

impl PlayerEntry {
    fn new() -> Self {
        Self {
            manifest: EntryManifest {
                id: ID,
                module_id: ID,
                name_key: "player.name",
                icon: IconName::Play,
                category: PluginCategory::View,
                selection: SelectionScope::Any,
                launcher: Some(LauncherContribution {
                    run_id: "live",
                    command_label_key: "player.open",
                    keywords: &["player", "transport", "now playing"],
                }),
                surface: SurfaceKind::CanvasBlock {
                    default_span: (48, 3),
                },
                min_size: size(px(BAR_MIN_WIDTH_PX), px(BAR_MIN_HEIGHT_PX)),
                menu_items: Vec::new(),
                commands: Vec::new(),
            },
        }
    }
}

impl PluginEntry for PlayerEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn min_size_for_span(&self, (col_span, row_span): (u16, u16)) -> Size<Pixels> {
        if row_span <= 6 || col_span >= row_span.saturating_mul(2) {
            size(px(BAR_MIN_WIDTH_PX), px(BAR_MIN_HEIGHT_PX))
        } else if row_span <= 14 {
            size(px(SQUARE_MIN_WIDTH_PX), px(SQUARE_MIN_HEIGHT_PX))
        } else {
            size(px(CARD_MIN_WIDTH_PX), px(CARD_MIN_HEIGHT_PX))
        }
    }

    fn preferred_max_height_for_span(&self, (col_span, row_span): (u16, u16)) -> Option<Pixels> {
        if col_span < row_span.saturating_mul(2) {
            return None;
        }
        match row_span {
            0..=3 => Some(px(BAR_CAP_3_ROWS_PX)),
            4 => Some(px(BAR_CAP_4_ROWS_PX)),
            5 => Some(px(BAR_CAP_5_ROWS_PX)),
            6 => Some(px(BAR_CAP_6_ROWS_PX)),
            7 => Some(px(BAR_CAP_7_ROWS_PX)),
            _ => None,
        }
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| PlayerView::new(tab_id, host, window, cx))
            .into()
    }
}

/// Aspect-adaptive player view switching between the slim bar, the two-row center bar,
/// the iOS square widget, the landscape split deck and the vertical deck card.
pub(crate) struct PlayerView {
    tab_id: SharedString,
    host: PluginHost,
    app: Arc<AppService>,
    snapshot: PlaybackUiSnapshot,
    pub(crate) progress: Entity<PlaybackProgressView>,
    volume: Entity<SliderState>,
    pane_bounds: Rc<Cell<Bounds<Pixels>>>,
    volume_dragging: bool,
    /// Set only while `cancel_volume_drag` asks the slider to emit its synthetic
    /// `Release`, so that one commit can happen without the subscriber double-committing.
    cancelling_volume_drag: bool,
    pending_gain: Option<f64>,
    pending_muted: Option<bool>,
    mute_tooltip_suppressed: bool,
    volume_popover_open: bool,
    cover_focus: gpui_kit::FocusHandle,
    cover_cache: cover::PlayerCoverCache,
    /// The last solved volume placement, so a resize can tell whether the inline slider
    /// (header or bottom row) or the popover trigger was unmounted mid-drag.
    last_volume_placement: layout::VolumePlacement,
    #[cfg(test)]
    render_count_for_test: usize,
    _volume_sub: Subscription,
    _host_events_sub: Subscription,
    _playback_task: Task<()>,
}

rv_core::impl_debug_non_exhaustive!(PlayerView);

impl PlayerView {
    fn new(
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let app = host.services().app(cx);
        let mut rx = app.playback().subscribe();
        let snapshot = rx.borrow_and_update().clone();
        let initial_volume = shown_volume_percent(&snapshot.player_state, None, None);

        let progress =
            cx.new(|cx| PlaybackProgressView::new(Arc::clone(&app), host.clone(), window, cx));
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(initial_volume)
        });

        let volume_sub = cx.subscribe_in(
            &volume,
            window,
            |this, _, event: &SliderEvent, window, cx| {
                this.handle_volume_event(event, window, cx);
            },
        );
        let events = host.services().events(cx);
        let host_events_sub = cx.subscribe(&events, |this, _, event: &HostEvent, cx| match event {
            HostEvent::LibraryChanged { .. } => {
                this.cover_cache.invalidate();
                cx.notify();
            }
            HostEvent::CoversChanged => {
                let state = &this.snapshot.player_state;
                let services = this.host.services();
                if this.cover_cache.on_covers_changed(
                    state.track_id,
                    state.has_cover,
                    state.cover_hash.as_deref(),
                    services,
                    cx,
                ) {
                    cx.notify();
                }
            }
            _ => {}
        });

        let playback_task = cx.spawn_in(window, async move |this, cx| {
            while rx.changed().await.is_ok() {
                let latest = rx.borrow_and_update().clone();
                let alive = this
                    .update_in(cx, |this, window, cx| {
                        this.apply_snapshot(latest, window, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let pane_size = host.services().pane_size(&tab_id, window, cx);
        let initial_bounds = Bounds {
            origin: Default::default(),
            size: pane_size,
        };

        let mut view = Self {
            tab_id,
            host,
            app,
            snapshot: snapshot.clone(),
            progress,
            volume,
            pane_bounds: Rc::new(Cell::new(initial_bounds)),
            volume_dragging: false,
            cancelling_volume_drag: false,
            pending_gain: None,
            pending_muted: None,
            mute_tooltip_suppressed: false,
            volume_popover_open: false,
            cover_focus: cx.focus_handle(),
            cover_cache: cover::PlayerCoverCache::default(),
            last_volume_placement: layout::solve_layout(pane_size, metrics::app_rem_size(cx))
                .volume_placement,
            #[cfg(test)]
            render_count_for_test: 0,
            _volume_sub: volume_sub,
            _host_events_sub: host_events_sub,
            _playback_task: playback_task,
        };
        view.apply_snapshot(snapshot, window, cx);
        view
    }

    fn measured_size(&self, window: &Window, cx: &App) -> Size<Pixels> {
        let recorded = self.pane_bounds.get().size;
        if recorded.width > px(0.) && recorded.height > px(0.) {
            recorded
        } else {
            let queried = self.host.services().pane_size(&self.tab_id, window, cx);
            if queried.width > px(0.) && queried.height > px(0.) {
                queried
            } else {
                size(px(BAR_MIN_WIDTH_PX), px(BAR_MIN_HEIGHT_PX))
            }
        }
    }

    fn sync_progress(&self, window: &mut Window, cx: &mut Context<Self>) {
        let plan = layout::solve_layout(self.measured_size(window, cx), window.rem_size());
        let state = &self.snapshot.player_state;
        let props = ProgressProps {
            track_id: state.track_id,
            playing: state.status == PlayerStatus::Playing,
            loading: state.status == PlayerStatus::Loading,
            reported_time_s: self.snapshot.position_sec,
            duration_s: state.duration,
            committed: self.snapshot.committed,
            compact: plan.progress_compact,
            stacked: plan.progress_stacked,
            show_times: plan.progress_show_times,
        };
        self.progress.update(cx, |progress, cx| {
            progress.sync_snapshot(props, window, cx);
        });
    }

    fn apply_snapshot(
        &mut self,
        snapshot: PlaybackUiSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut view_changed = cover::player_view_snapshot_changed(&self.snapshot, &snapshot);
        self.snapshot = snapshot;
        if self.snapshot.volume_locked() {
            if self.volume_dragging || self.pending_gain.is_some() || self.pending_muted.is_some() {
                self.volume_dragging = false;
                self.pending_gain = None;
                self.pending_muted = None;
                view_changed = true;
            }
        } else if self.snapshot.committed
            && !self.volume_dragging
            && (self.pending_gain.is_some() || self.pending_muted.is_some())
        {
            self.pending_gain = None;
            self.pending_muted = None;
            view_changed = true;
        }
        let target_volume = shown_volume_percent(
            &self.snapshot.player_state,
            self.pending_gain,
            self.pending_muted,
        );
        if !self.volume_dragging && (self.volume.read(cx).value().end() - target_volume).abs() > 0.5
        {
            self.volume
                .update(cx, |slider, cx| slider.set_value(target_volume, window, cx));
            view_changed = true;
        }
        self.sync_progress(window, cx);
        if view_changed {
            cx.notify();
        }
    }

    fn on_pane_resized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let plan = layout::solve_layout(self.measured_size(window, cx), window.rem_size());
        // Any placement change remounts the slider: `Popover -> Inline` closes the
        // popover, `Inline -> Popover` swaps the track for the trigger, and
        // `HeaderInline <-> BottomInline` moves the row to a different parent. A
        // pointer-up never reaches an unmounted slider, so cancel the drag on any change.
        let placement_changed = self.last_volume_placement != plan.volume_placement;
        self.last_volume_placement = plan.volume_placement;
        if placement_changed && self.volume_dragging {
            self.cancel_volume_drag(cx);
        }
        // An inline placement owns the slider directly; a popover left open over it
        // would duplicate the control and float over the new layout.
        if plan.volume_placement != layout::VolumePlacement::Popover && self.volume_popover_open {
            self.volume_popover_open = false;
        }
        let desired = (
            plan.progress_compact,
            plan.progress_stacked,
            plan.progress_show_times,
        );
        if self.progress.read(cx).layout_flags() != desired {
            self.sync_progress(window, cx);
        }
        cx.notify();
    }

    fn handle_volume_event(
        &mut self,
        event: &SliderEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.volume_locked() {
            return;
        }
        match event {
            SliderEvent::Change(value) => {
                let gain = f64::from(value.end()).clamp(0.0, 100.0) / 100.0;
                self.volume_dragging = true;
                self.pending_gain = Some(gain);
                self.pending_muted = Some(gain <= 0.0);
                self.app.playback().preview_volume(gain);
                cx.notify();
            }
            SliderEvent::Release(value) => {
                let gain = f64::from(value.end()).clamp(0.0, 100.0) / 100.0;
                self.volume_dragging = false;
                self.pending_gain = Some(gain);
                self.pending_muted = Some(gain <= 0.0);
                // `cancel_volume_drag` suppresses the release it synthesizes and commits
                // the pending gain itself, so a cancelled gesture still commits exactly once.
                if !self.cancelling_volume_drag {
                    self.app.playback().commit_volume(gain);
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn on_mute_clicked(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.volume_locked() {
            return;
        }
        let current_muted = self
            .pending_muted
            .unwrap_or(self.snapshot.player_state.muted);
        let next_muted = !current_muted;
        self.pending_muted = Some(next_muted);
        self.mute_tooltip_suppressed = true;
        self.app.playback().toggle_mute();
        cx.notify();
    }

    pub(crate) fn clear_mute_tooltip_suppression(&mut self, cx: &mut Context<Self>) {
        if self.mute_tooltip_suppressed {
            self.mute_tooltip_suppressed = false;
            cx.notify();
        }
    }

    pub(crate) fn set_volume_popover_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.volume_popover_open != open {
            self.volume_popover_open = open;
            if !open {
                self.cancel_volume_drag(cx);
            }
            cx.notify();
        }
    }

    /// Ends a volume drag whose slider is about to unmount, so neither the optimistic
    /// `volume_dragging` flag nor `TrackSlider`'s window-keyed drag state can outlive it.
    fn cancel_volume_drag(&mut self, cx: &mut Context<Self>) {
        if !self.volume_dragging {
            return;
        }
        let gain = f64::from(self.volume.read(cx).value().end()).clamp(0.0, 100.0) / 100.0;
        // A pointer-up will never reach an unmounted slider: ask the state to emit the
        // `Release` the track slider listens for (clearing its keyed drag state) while
        // suppressing the subscriber's commit, then commit the pending gain exactly once.
        self.volume_dragging = false;
        self.cancelling_volume_drag = true;
        self.volume
            .update(cx, |slider, cx| slider.handle_release(cx));
        self.cancelling_volume_drag = false;
        self.pending_gain = None;
        self.pending_muted = None;
        self.app.playback().commit_volume(gain);
        cx.notify();
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count_for_test += 1;
        }
        let measured = self.measured_size(window, cx);
        let rem_size = window.rem_size();
        let plan = layout::solve_layout(measured, rem_size);
        let theme = self.host.services().theme(cx);
        let cover_max_edge_px =
            cover::display_cover_max_edge_px(plan.cover_size.side_px(), window.scale_factor());
        let display = build_display(self, cover_max_edge_px, cx);

        let layout_ctx = LayoutContext {
            pane_size: measured,
            plan,
            display: &display,
            progress: &self.progress,
            volume_slider: &self.volume,
            volume_dragging: self.volume_dragging,
            mute_tooltip_suppressed: self.mute_tooltip_suppressed,
            volume_popover_open: self.volume_popover_open,
            host: &self.host,
            app: &self.app,
            theme,
            rem_size,
        };
        let body = match plan.archetype {
            layout::PlayerArchetype::Bar { .. } => bar::render_bar(layout_ctx, cx),
            layout::PlayerArchetype::SquareWidget => {
                square_widget::render_square_widget(layout_ctx, cx).into_any_element()
            }
            layout::PlayerArchetype::LandscapeSplit => {
                split_card::render_split_card(layout_ctx, cx).into_any_element()
            }
            layout::PlayerArchetype::VerticalCard => {
                card::render_card(layout_ctx, cx).into_any_element()
            }
        };

        let bounds = self.pane_bounds.clone();
        let view = cx.entity().downgrade();
        div()
            .id("player-root")
            .test_support()
            .size_full()
            .min_w_0()
            .on_prepaint(move |actual, window, cx| {
                let previous = bounds.replace(actual);
                if previous.size != actual.size {
                    window.defer(cx, move |window, cx| {
                        let _ = view.update(cx, |this, cx| this.on_pane_resized(window, cx));
                    });
                }
            })
            .child(body)
    }
}

pub(crate) struct LayoutContext<'a> {
    pub(crate) pane_size: Size<Pixels>,
    pub(crate) plan: layout::LayoutPlan,
    pub(crate) display: &'a PlayerDisplay,
    pub(crate) progress: &'a Entity<PlaybackProgressView>,
    pub(crate) volume_slider: &'a Entity<SliderState>,
    pub(crate) volume_dragging: bool,
    pub(crate) mute_tooltip_suppressed: bool,
    pub(crate) volume_popover_open: bool,
    pub(crate) host: &'a PluginHost,
    pub(crate) app: &'a Arc<AppService>,
    pub(crate) theme: MonoTheme,
    /// `window.rem_size()` from the frame that solved `plan`, so budgets match.
    pub(crate) rem_size: Pixels,
}

pub(crate) struct PlayerDisplay {
    pub(crate) track_id: Option<i64>,
    pub(crate) status: PlayerStatus,
    pub(crate) has_track: bool,
    pub(crate) has_queue: bool,
    pub(crate) playing: bool,
    pub(crate) has_error: bool,
    pub(crate) error_message: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: Option<String>,
    pub(crate) year: Option<i64>,
    pub(crate) subtitle: String,
    pub(crate) stopped_label: String,
    pub(crate) loading_badge: Option<String>,
    pub(crate) is_cue: bool,
    pub(crate) has_cover: bool,
    pub(crate) cover_image: Option<Arc<RenderImage>>,
    pub(crate) cover_focus: Option<gpui_kit::FocusHandle>,
    pub(crate) lightbox_label: String,
    pub(crate) dismiss_label: String,
    pub(crate) mode: PlaybackMode,
    pub(crate) volume_gain: f64,
    pub(crate) muted: bool,
    pub(crate) volume_locked: bool,
    pub(crate) volume_lock_reason: Option<rv_core::BitPerfectLockReason>,
    pub(crate) rtl: bool,
    pub(crate) locale: Locale,
}

fn build_display(view: &mut PlayerView, cover_max_edge_px: u32, cx: &mut App) -> PlayerDisplay {
    let services = view.host.services();
    let locale = services.locale(cx);
    let rtl = services.is_rtl(cx);
    let state = &view.snapshot.player_state;
    let track_row = view.snapshot.playing_track.as_ref();

    let has_track = state.track_id.is_some();
    let has_queue = !state.queue.is_empty();
    let playing = state.status == PlayerStatus::Playing;
    let loading = state.status == PlayerStatus::Loading;
    let has_error = state.error_message.is_some();
    let error_message = state.error_message.clone().unwrap_or_default();

    let non_empty = |primary: Option<&str>, fallback: Option<&str>| {
        primary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| fallback.map(str::trim).filter(|s| !s.is_empty()))
            .map(ToOwned::to_owned)
    };
    let title = non_empty(
        Some(state.title.as_str()),
        track_row.and_then(|r| r.title.as_deref()),
    )
    .unwrap_or_else(|| rv_i18n::t(locale, "library.table.untitled").to_owned());
    let artist = non_empty(
        state.artist.as_deref(),
        track_row.and_then(|r| r.artist.as_deref()),
    )
    .unwrap_or_else(|| rv_i18n::t(locale, "library.table.unknownArtist").to_owned());
    let album = non_empty(
        state.album.as_deref(),
        track_row.and_then(|r| r.album.as_deref()),
    );
    let year = track_row.and_then(|r| r.year).filter(|&y| y > 0);

    let subtitle = match album.as_deref() {
        Some(album) if !album.is_empty() => format!("{artist} · {album}"),
        _ => artist.clone(),
    };

    let loading_badge = if loading {
        Some(rv_i18n::t(locale, "player.loading").to_owned())
    } else {
        None
    };

    let cover_image = view.cover_cache.resolve(
        state.track_id,
        state.has_cover,
        state.cover_hash.as_deref(),
        cover_max_edge_px,
        services,
        cx,
    );

    let volume_locked = view.snapshot.volume_locked();
    let volume_lock_reason = view.snapshot.volume_lock_reason();

    PlayerDisplay {
        track_id: state.track_id,
        status: state.status,
        has_track,
        has_queue,
        playing,
        has_error,
        error_message,
        title,
        artist,
        album,
        year,
        subtitle,
        stopped_label: rv_i18n::t(locale, "player.stopped").to_owned(),
        loading_badge,
        is_cue: track_row.is_some_and(|row| row.cue_path.is_some()),
        has_cover: state.has_cover,
        cover_image,
        cover_focus: Some(view.cover_focus.clone()),
        lightbox_label: rv_i18n::t(locale, "shell.viewer.previewCover").to_owned(),
        dismiss_label: rv_i18n::t(locale, "player.error.dismiss").to_owned(),
        mode: state.mode,
        volume_gain: if volume_locked {
            1.0
        } else {
            view.pending_gain.unwrap_or(state.volume).clamp(0.0, 1.0)
        },
        muted: !volume_locked && view.pending_muted.unwrap_or(state.muted),
        volume_locked,
        volume_lock_reason,
        rtl,
        locale,
    }
}

fn shown_volume_percent(
    state: &rv_audio::PlayerStateSnapshot,
    pending_gain: Option<f64>,
    pending_muted: Option<bool>,
) -> f32 {
    if state.volume_locked {
        100.0
    } else if pending_muted.unwrap_or(state.muted) {
        0.0
    } else {
        (pending_gain.unwrap_or(state.volume).clamp(0.0, 1.0) * 100.0).round() as f32
    }
}

pub(crate) fn render_cover_slot(
    display: &PlayerDisplay,
    cover_size: CoverSize,
    host: &PluginHost,
    theme: MonoTheme,
) -> impl IntoElement {
    let content = match display.track_id {
        Some(track_id) => {
            let host = host.clone();
            let title = display.title.clone();
            let subtitle = (!display.subtitle.is_empty()).then(|| display.subtitle.clone());
            let enable_preview = display.has_cover || display.cover_image.is_some();
            CoverArt::new(track_id, display.cover_image.clone(), cover_size, theme)
                .label(display.title.clone())
                .when_some(display.cover_focus.clone(), CoverArt::focus_handle)
                .on_preview(
                    display.lightbox_label.clone(),
                    enable_preview,
                    move |window, cx| {
                        host.services().open_cover_lightbox(
                            track_id,
                            title.clone(),
                            subtitle.clone(),
                            window,
                            cx,
                        );
                    },
                )
                .into_any_element()
        }
        None => BrandMark::new(cover_size_px(cover_size), theme)
            .id("player-brand-mark")
            .spinning(display.playing)
            .into_any_element(),
    };
    div()
        .id("player-cover-frame")
        .test_support()
        .flex_shrink_0()
        .child(content)
}

pub(crate) fn render_error_alert(
    display: &PlayerDisplay,
    app: &Arc<AppService>,
    theme: MonoTheme,
) -> impl IntoElement {
    let app = Arc::clone(app);
    AlertBanner::new(
        "player-error",
        AlertTone::Err,
        "",
        display.error_message.clone(),
        theme,
    )
    .inline()
    .dismissible(
        "player-error-dismiss",
        display.dismiss_label.clone(),
        move |_, _, _| {
            app.playback().dismiss_error();
        },
    )
}

pub(crate) fn render_stopped_label(
    display: &PlayerDisplay,
    centered: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let stopped = SharedString::from(display.stopped_label.clone());
    div()
        .id("player-stopped-label")
        .test_support()
        .min_w_0()
        .truncate()
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_3)
        .when(centered, |el| el.text_center())
        .when(!centered, |el| el.text_start(cx))
        .child(stopped)
}

/// The one symmetric 5-button transport shared by every archetype:
/// `[Mode] [Prev] [Play/Pause] [Next] [Stop]`, mirrored in RTL by `flex_row_dir`.
pub(crate) fn render_transport_controls(
    display: &PlayerDisplay,
    app: &Arc<AppService>,
    compact_buttons: bool,
    show_mode_and_stop: bool,
    theme: MonoTheme,
    cx: &App,
) -> impl IntoElement {
    let icon_size = if compact_buttons {
        ControlSize::Compact
    } else {
        ControlSize::Default
    };
    let play_size = if compact_buttons {
        ControlSize::Default
    } else {
        ControlSize::Large
    };

    let prev_icon = if display.rtl {
        IconName::SkipForward
    } else {
        IconName::SkipBack
    };
    let next_icon = if display.rtl {
        IconName::SkipBack
    } else {
        IconName::SkipForward
    };

    let prev_label = rv_i18n::t(display.locale, "player.previous");
    let play_label = rv_i18n::t(
        display.locale,
        if display.playing {
            "player.pause"
        } else {
            "player.play"
        },
    );
    let play_icon = if display.playing {
        IconName::Pause
    } else {
        IconName::Play
    };
    let stop_label = rv_i18n::t(display.locale, "player.stop");
    let next_label = rv_i18n::t(display.locale, "player.next");

    let can_navigate = display.has_track || display.has_queue;
    let prev_next_disabled = !can_navigate;
    let stop_disabled = !display.has_track && display.status == PlayerStatus::Idle;
    let play_disabled = false;

    let ghost_btn = |id: &'static str,
                     icon: IconName,
                     label: &'static str,
                     disabled: bool,
                     action: fn(&rv_app::PlaybackController)| {
        let app = Arc::clone(app);
        MonoButton::icon_only(id, icon, label)
            .variant(MonoButtonVariant::Ghost)
            .size(icon_size)
            .tooltip(true)
            .focus_ring()
            .on_press(move |_, _| action(app.playback()))
            .build(&theme, cx)
            .disabled(disabled)
    };
    let play_icon_size = if compact_buttons {
        metrics::ICON_SIZE_SM
    } else {
        metrics::ICON_SIZE_MD
    };
    let play_app = Arc::clone(app);

    div()
        .flex_shrink_0()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_4)
        .when(show_mode_and_stop, |row| {
            row.child(render_mode_button(display, app, compact_buttons, theme, cx))
        })
        .child(ghost_btn(
            "player-previous",
            prev_icon,
            prev_label,
            prev_next_disabled,
            |p| p.play_previous(),
        ))
        .child(
            div()
                .id("player-play-pause-wrap")
                .test_support()
                .flex()
                .items_center()
                .justify_center()
                .aria_label(SharedString::from(play_label))
                .child(
                    MonoButton::icon_only("player-play-pause", play_icon, play_label)
                        .variant(MonoButtonVariant::Primary)
                        .size(play_size)
                        .icon_size(play_icon_size)
                        .pill()
                        .tooltip(true)
                        .focus_ring()
                        .on_press(move |_, _| play_app.playback().toggle_play_pause())
                        .build(&theme, cx)
                        .disabled(play_disabled),
                ),
        )
        .child(ghost_btn(
            "player-next",
            next_icon,
            next_label,
            prev_next_disabled,
            |p| p.play_next(),
        ))
        .when(show_mode_and_stop, |row| {
            row.child(ghost_btn(
                "player-stop",
                IconName::Square,
                stop_label,
                stop_disabled,
                |p| p.stop(),
            ))
        })
}

/// Dedicated bottom volume row ceiling for compact square/split decks.
pub(crate) const BOTTOM_VOLUME_MAX_W: Pixels = px(200.);
/// Space reserved for the header-end popover trigger (`CONTROL_H_MD + SPACE_8`).
pub(crate) const POPOVER_TRIGGER_W: Pixels = px(36.);
/// The stacked progress times row paints two physical pixels taller than `LINE_HEIGHT_XS`.
const STACKED_TIMES_EXTRA_H: Pixels = px(2.);

pub(crate) struct DeckBudget {
    pub(crate) gaps: Rems,
    pub(crate) bottom_volume: bool,
    pub(crate) header_budget: Pixels,
}

#[derive(Clone, Copy)]
pub(crate) struct FittedDeckInfo {
    pub(crate) tier: layout::InfoTier,
    pub(crate) wrap: usize,
    pub(crate) show_op_inline: bool,
}

pub(crate) fn compute_deck_budget(
    height: Pixels,
    pad: Rems,
    plan: &layout::LayoutPlan,
    volume_locked: bool,
    rem_size: Pixels,
) -> DeckBudget {
    let pad_px = pad.to_pixels(rem_size);
    let progress_h = if plan.progress_stacked {
        (metrics::CONTROL_H_SM + metrics::SPACE_2 + metrics::LINE_HEIGHT_XS).to_pixels(rem_size)
            + STACKED_TIMES_EXTRA_H
    } else {
        metrics::CONTROL_H_SM.to_pixels(rem_size)
    };
    let transport_h = if plan.compact_buttons {
        metrics::CONTROL_H_MD
    } else {
        metrics::CONTROL_H_LG
    }
    .to_pixels(rem_size);
    let bottom_volume = plan.volume_placement == layout::VolumePlacement::BottomInline;
    let volume_h = if bottom_volume {
        let base = metrics::CONTROL_H_SM.to_pixels(rem_size);
        if volume_locked {
            base + volume::locked_bottom_extra_height(rem_size)
        } else {
            base
        }
    } else {
        px(0.)
    };
    let gaps = if plan.progress_stacked {
        metrics::SPACE_6
    } else {
        metrics::SPACE_4
    };
    let rows = if bottom_volume { 4.0 } else { 3.0 };
    let header_budget = height
        - pad_px * 2.0
        - progress_h
        - transport_h
        - volume_h
        - gaps.to_pixels(rem_size) * (rows - 1.0);
    DeckBudget {
        gaps,
        bottom_volume,
        header_budget,
    }
}

pub(crate) fn fit_deck_info(
    display: &PlayerDisplay,
    plan: &layout::LayoutPlan,
    info_w: Pixels,
    header_budget: Pixels,
    title_size: Rems,
    check_ops_header: bool,
    rem_size: Pixels,
) -> FittedDeckInfo {
    let min_ops_header = metadata::title_line_height(title_size, rem_size)
        + metrics::SPACE_2.to_pixels(rem_size)
        + metrics::CONTROL_H_XS.to_pixels(rem_size);
    let ops_fit = info_w >= metadata::MIN_OP_ROW_WIDTH
        && metadata::has_operational_badges(display)
        && (!check_ops_header || header_budget >= min_ops_header);
    let badge_rows = usize::from(ops_fit);
    let (tier, wrap) = metadata::fit_info(
        plan.info_tier,
        badge_rows,
        header_budget,
        title_size,
        plan.max_wrap_lines,
        rem_size,
    );
    FittedDeckInfo {
        tier,
        wrap,
        show_op_inline: ops_fit,
    }
}

pub(crate) fn render_info_body(
    ctx: &LayoutContext<'_>,
    info: FittedDeckInfo,
    title_size: Rems,
    centered: bool,
    cx: &mut Context<PlayerView>,
) -> AnyElement {
    if ctx.display.has_error {
        render_error_alert(ctx.display, ctx.app, ctx.theme).into_any_element()
    } else if ctx.display.has_track {
        metadata::render_track_info(
            ctx.display,
            info.tier,
            title_size,
            centered,
            info.wrap,
            info.show_op_inline,
            ctx.theme,
            cx,
        )
        .into_any_element()
    } else {
        render_stopped_label(ctx.display, centered, ctx.theme, cx).into_any_element()
    }
}

pub(crate) fn render_centered_transport(ctx: &LayoutContext<'_>, cx: &App) -> Div {
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(render_transport_controls(
            ctx.display,
            ctx.app,
            ctx.plan.compact_buttons,
            ctx.plan.show_mode_and_stop,
            ctx.theme,
            cx,
        ))
}

pub(crate) fn render_centered_bottom_volume(
    ctx: &LayoutContext<'_>,
    max_w: Pixels,
    compact_mute: bool,
    cx: &mut Context<PlayerView>,
) -> Div {
    div()
        .w_full()
        .flex_row_dir(cx)
        .items_center()
        .justify_center()
        .gap(metrics::SPACE_4)
        .child(volume::render_inline_volume(
            ctx.display,
            ctx.volume_slider,
            ctx.volume_dragging,
            ctx.mute_tooltip_suppressed,
            None,
            Some(max_w),
            compact_mute,
            ctx.theme,
            cx,
        ))
}

pub(crate) fn render_mode_button(
    display: &PlayerDisplay,
    app: &Arc<AppService>,
    compact_buttons: bool,
    theme: MonoTheme,
    _cx: &App,
) -> impl IntoElement {
    let (icon, mode_key) = mode_presentation(display.mode);
    let mode_name = rv_i18n::t(display.locale, mode_key);
    let title = format!(
        "{}: {}",
        rv_i18n::t(display.locale, "player.mode.label"),
        mode_name
    );
    let app = Arc::clone(app);
    MonoButton::icon_only("playback-mode-trigger", icon, title)
        .variant(MonoButtonVariant::Ghost)
        .size(if compact_buttons {
            ControlSize::Compact
        } else {
            ControlSize::Default
        })
        .tooltip(true)
        .focus_ring()
        .active_toggle(display.mode != PlaybackMode::Sequential)
        .theme(theme)
        .on_press(move |_, _| {
            app.playback().cycle_mode();
        })
}

fn cover_size_px(size: CoverSize) -> Pixels {
    size.side_px()
}

fn mode_presentation(mode: PlaybackMode) -> (IconName, &'static str) {
    match mode {
        PlaybackMode::Sequential => (IconName::ListOrdered, "player.mode.sequential"),
        PlaybackMode::RepeatAll => (IconName::Repeat, "player.mode.repeatAll"),
        PlaybackMode::RepeatOne => (IconName::Repeat1, "player.mode.repeatOne"),
        PlaybackMode::Shuffle => (IconName::Shuffle, "player.mode.shuffle"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::LayoutDirection;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::private::serde_json::Value;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyView, AnyWindowHandle, Global, InputEvent as _, MouseButton, MouseDownEvent,
        MouseMoveEvent, MouseUpEvent, RenderImage, TestAppContext,
    };
    use rv_app::{AppService, AppServiceConfig, PlaybackUiSnapshot};
    use rv_audio::{PlayerStateSnapshot, PlayerStatus};
    use rv_components::ToastTone;
    use rv_components::TrackSliderValue as SliderValue;
    use rv_core::{
        AddPathsParams, ColorThemeId, LibraryQuery, Locale, PlaybackMode, TabRecord,
        ThemePreference, TrackRow, UiFontSize, WorklistSummary,
    };
    use rv_plugin_api::{
        CoverLoad, HostEventBus, HostServices, Invocation, KeepAliveId, KeepAliveKind, MenuContext,
        PlayerSnapshot, PluginHost, ResolvedTrackMenuItem, TabVisibility,
    };
    use rv_ui_kit::theme::MonoTheme;
    use std::cell::RefCell;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
    use std::time::{Duration, Instant};
    use tempfile::TempDir;
    use tokio::runtime::Handle;
    use tokio::task::AbortHandle;

    macro_rules! unused_services {
        ($(fn $name:ident(&self $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)?;)*) => {
            $(fn $name(&self $(, $arg: $ty)*) $(-> $ret)? {
                unreachable!("unused test host service: {}", stringify!($name))
            })*
        };
    }

    struct TokioWake(Rc<Receiver<()>>);

    impl Global for TokioWake {}

    pub(crate) fn init_runtime(cx: &mut TestAppContext) -> (TempDir, Handle) {
        cx.background_executor.allow_parking();
        let dir = TempDir::new().expect("tempdir");
        let (wake, parked) = sync_channel(1);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .on_thread_park(move || {
                let _ = wake.try_send(());
            })
            .enable_all()
            .build()
            .expect("tokio runtime");
        let handle = runtime.handle().clone();
        cx.update(|cx| cx.set_global(TokioWake(Rc::new(parked))));
        cx.on_quit(move || {
            drop(runtime);
        });
        (dir, handle)
    }

    #[track_caller]
    fn until(cx: &mut TestAppContext, mut ready: impl FnMut(&mut TestAppContext) -> bool) {
        const SLICE: Duration = Duration::from_millis(10);
        let parked = cx.read(|cx| cx.global::<TokioWake>().0.clone());
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            for _ in 0..4 {
                cx.run_until_parked();
                if ready(cx) {
                    return;
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for UI/player work");
            let woke = parked.recv_timeout(remaining.min(SLICE));
            assert!(
                !matches!(woke, Err(RecvTimeoutError::Disconnected)),
                "the test's Tokio runtime shut down while waiting"
            );
        }
    }

    pub(crate) struct FakeHost {
        app: Arc<AppService>,
        runtime: Handle,
        events: gpui_kit::Entity<HostEventBus>,
        locale: RefCell<Locale>,
        pane_size: RefCell<Size<Pixels>>,
        located: RefCell<Vec<(i64, Option<i64>)>>,
        lightbox: RefCell<Vec<(i64, String, Option<String>)>>,
    }

    impl FakeHost {
        fn new(
            app: Arc<AppService>,
            runtime: Handle,
            pane_size: Size<Pixels>,
            cx: &mut App,
        ) -> Rc<Self> {
            let events = cx.new(|_| HostEventBus);
            Rc::new(Self {
                app,
                runtime,
                events,
                locale: RefCell::new(Locale::EnUs),
                pane_size: RefCell::new(pane_size),
                located: RefCell::new(Vec::new()),
                lightbox: RefCell::new(Vec::new()),
            })
        }
    }

    impl HostServices for FakeHost {
        fn app(&self, _cx: &App) -> Arc<AppService> {
            Arc::clone(&self.app)
        }

        fn tokio(&self, _cx: &App) -> Handle {
            self.runtime.clone()
        }

        fn locale(&self, _cx: &App) -> Locale {
            *self.locale.borrow()
        }

        fn theme(&self, _cx: &App) -> MonoTheme {
            MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true)
        }

        fn is_rtl(&self, cx: &App) -> bool {
            *self.locale.borrow() == Locale::Ar || LayoutDirection::global(cx).is_rtl()
        }

        fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<Pixels> {
            *self.pane_size.borrow()
        }

        fn cover_thumbnail(
            &self,
            _track_id: i64,
            _cover_hash: Option<&str>,
            _cx: &mut App,
        ) -> Option<Arc<RenderImage>> {
            None
        }

        fn cover_full(
            &self,
            _track_id: i64,
            _cover_hash: Option<&str>,
            _cx: &mut App,
        ) -> CoverLoad {
            CoverLoad::Missing
        }

        fn open_cover_lightbox(
            &self,
            track_id: i64,
            title: String,
            subtitle: Option<String>,
            _window: &mut Window,
            _cx: &mut App,
        ) {
            self.lightbox.borrow_mut().push((track_id, title, subtitle));
        }

        fn events(&self, _cx: &App) -> gpui_kit::Entity<HostEventBus> {
            self.events.clone()
        }

        fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
            Some(1)
        }

        fn worklists(&self, _cx: &App) -> Vec<WorklistSummary> {
            Vec::new()
        }

        fn locate_track(&self, track_id: i64, worklist_id: Option<i64>, _cx: &mut App) {
            self.located.borrow_mut().push((track_id, worklist_id));
        }

        unused_services! {
            fn note_text_editing(&self, _active: bool, _cx: &mut App);
            fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
            fn tab(&self, _tab_id: &str, _cx: &App) -> Option<TabRecord>;
            fn set_tab_state(&self, _tab_id: &str, _state: Value, _cx: &mut App);
            fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
            fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
            fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
            fn drafts_changed(&self, _cx: &mut App);
            fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
            fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
            fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
            fn close_tab(&self, _tab_id: &str, _cx: &mut App);
            fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
            fn acquire_keep_alive(&self, _tab_id: &str, _kind: KeepAliveKind, _ttl: Duration, _cx: &mut App) -> KeepAliveId;
            fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
            fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App);
            fn register_tab_task(&self, _tab_id: &str, _abort: AbortHandle, _cancel: Option<Box<dyn FnOnce() + Send>>, _keep_alive: Option<KeepAliveId>, _cx: &mut App) -> u64;
            fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App);
            fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
            fn active_track_id(&self, _cx: &App) -> Option<i64>;
            fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
            fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
            fn reload_library(&self, _cx: &mut App);
            fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
            fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
            fn reload_after_write(&self, _cx: &mut App);
            fn modal_open(&self, _cx: &App) -> bool;
            fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
            fn bump_ai_catalog(&self, _cx: &mut App);
            fn native_dialogs_enabled(&self, _cx: &App) -> bool;
            fn player(&self, _cx: &App) -> PlayerSnapshot;
            fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
            fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
            fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App);
            fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
            fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
            fn search_query(&self, _cx: &App) -> Option<SharedString>;
        }
    }

    struct PaneHarness(AnyView);

    impl Render for PaneHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    /// A player pane docked at the bottom of a realistic host window, with a resizable
    /// pane size so tests can cross the popover/inline volume boundary in place.
    struct DockedPaneHarness {
        view: AnyView,
        pane: Rc<Cell<Size<Pixels>>>,
    }

    impl Render for DockedPaneHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let pane = self.pane.get();
            div().size_full().flex().flex_col().justify_end().child(
                div()
                    .w(pane.width)
                    .h(pane.height)
                    .flex_shrink_0()
                    .child(self.view.clone()),
            )
        }
    }

    pub(crate) fn open_player_window(
        app: Arc<AppService>,
        runtime: Handle,
        window_size: Size<Pixels>,
        cx: &mut TestAppContext,
    ) -> (Rc<FakeHost>, AnyWindowHandle, Entity<PlayerView>) {
        let plugin = module();
        let entry = plugin.entries().iter().next().expect("player entry");
        let host = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            FakeHost::new(app, runtime, window_size, cx)
        });
        let plugin_host = PluginHost::new(host.clone(), Some(SharedString::from("player")));
        let mut captured_view = None;
        let (window, _) =
            rv_ui_kit::test_support::open_test_window(cx, Some(window_size), |window, cx| {
                let any = entry.create_view(SharedString::from("player"), plugin_host, window, cx);
                let entity = any
                    .clone()
                    .downcast::<PlayerView>()
                    .expect("PlayerView entity");
                captured_view = Some(entity);
                cx.new(|_| PaneHarness(any))
            });
        (host, window, captured_view.expect("captured PlayerView"))
    }

    fn open_docked_player_window(
        app: Arc<AppService>,
        runtime: Handle,
        window_size: Size<Pixels>,
        pane_size: Size<Pixels>,
        cx: &mut TestAppContext,
    ) -> (
        Rc<FakeHost>,
        AnyWindowHandle,
        Entity<PlayerView>,
        Entity<DockedPaneHarness>,
        Rc<Cell<Size<Pixels>>>,
    ) {
        let plugin = module();
        let entry = plugin.entries().iter().next().expect("player entry");
        let host = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            FakeHost::new(Arc::clone(&app), runtime, pane_size, cx)
        });
        let plugin_host = PluginHost::new(host.clone(), Some(SharedString::from("player")));
        let pane = Rc::new(Cell::new(pane_size));
        let mut captured_view = None;
        let mut captured_harness = None;
        let (window, _) =
            rv_ui_kit::test_support::open_test_window(cx, Some(window_size), |window, cx| {
                let any = entry.create_view(SharedString::from("player"), plugin_host, window, cx);
                let entity = any
                    .clone()
                    .downcast::<PlayerView>()
                    .expect("PlayerView entity");
                captured_view = Some(entity);
                let harness = cx.new(|_| DockedPaneHarness {
                    view: any,
                    pane: Rc::clone(&pane),
                });
                captured_harness = Some(harness.clone());
                harness
            });
        (
            host,
            window,
            captured_view.expect("captured PlayerView"),
            captured_harness.expect("captured harness"),
            pane,
        )
    }

    fn write_test_wav(path: &Path, duration_secs: f32) {
        let sample_rate: u32 = 44_100;
        let num_channels: u16 = 1;
        let bits_per_sample: u16 = 16;
        let num_samples = (sample_rate as f32 * duration_secs) as u32;
        let data_size = num_samples * u32::from(num_channels) * u32::from(bits_per_sample / 8);
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&num_channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample / 8);
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        let block_align = num_channels * (bits_per_sample / 8);
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let sample = ((i as f32 * 0.05).sin() * 4000.0) as i16;
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("write wav");
    }

    fn seed_track(dir: &Path, name: &str, app: &AppService, runtime: &Handle) -> i64 {
        let wav_path = dir.join(name);
        write_test_wav(&wav_path, 4.0);
        let worklist_id = app.list_worklists().expect("list worklists")[0].id;
        runtime
            .block_on(app.add_paths(&AddPathsParams {
                worklist_id,
                paths: vec![wav_path.to_string_lossy().into_owned()],
                full: Some(false),
            }))
            .expect("add wav path");
        let page = app
            .query_tracks(&LibraryQuery::default())
            .expect("query tracks");
        page.rows
            .iter()
            .find(|row| row.path.ends_with(name))
            .expect("seeded track row")
            .id
    }

    fn assert_elements_within_viewport(window: &Window, ids: &[&str]) {
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        for &id in ids {
            let snap = window.find(SharedString::from(id.to_owned()));
            let b = snap.bounds();
            let x = f32::from(b.origin.x);
            let y = f32::from(b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            assert!(w > 0.0 && h > 0.0, "empty bounds for {id}: {b:?}");
            assert!(
                x >= -0.75 && y >= -0.75 && (x + w) <= vw + 0.75 && (y + h) <= vh + 0.75,
                "{id} bounds {b:?} overflow viewport {viewport:?}"
            );
        }
    }

    fn assert_elements_within_viewport_ctx(window: &Window, ids: &[&str], context: &str) {
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        for &id in ids {
            let snap = window.find(SharedString::from(id.to_owned()));
            let b = snap.bounds();
            let x = f32::from(b.origin.x);
            let y = f32::from(b.origin.y);
            let w = f32::from(b.size.width);
            let h = f32::from(b.size.height);
            assert!(
                w > 0.0 && h > 0.0,
                "{context}: empty bounds for {id}: {b:?}"
            );
            assert!(
                x >= -0.75 && y >= -0.75 && (x + w) <= vw + 0.75 && (y + h) <= vh + 0.75,
                "{context}: {id} bounds {b:?} overflow viewport {viewport:?}"
            );
        }
    }

    fn assert_text_runs_non_overlapping(window: &Window) {
        let runs = texts(window);
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        for (i, a) in runs.iter().enumerate() {
            let ab = a.bounds();
            let ax = f32::from(ab.origin.x);
            let ay = f32::from(ab.origin.y);
            let aw = f32::from(ab.size.width);
            let ah = f32::from(ab.size.height);
            assert!(
                ax >= -0.75 && ay >= -0.75 && (ax + aw) <= vw + 0.75 && (ay + ah) <= vh + 0.75,
                "text run {:?} overflows viewport {:?}: {:?}",
                a.text(),
                viewport,
                ab
            );
            for b in runs.iter().skip(i + 1) {
                let bb = b.bounds();
                if a.text() == b.text() && ab == bb {
                    continue;
                }
                let bx = f32::from(bb.origin.x);
                let by = f32::from(bb.origin.y);
                let bw = f32::from(bb.size.width);
                let bh = f32::from(bb.size.height);
                let iw = (ax + aw).min(bx + bw) - ax.max(bx);
                let ih = (ay + ah).min(by + bh) - ay.max(by);
                assert!(
                    !(iw > 2.0 && ih > 3.0),
                    "overlapping text runs {:?} ({:?}) vs {:?} ({:?})",
                    a.text(),
                    ab,
                    b.text(),
                    bb
                );
            }
        }
    }

    #[test]
    fn manifest_and_min_size_for_span_match_spec() {
        let plugin = module();
        assert_eq!(plugin.id(), "player");
        let entry = plugin
            .entries()
            .iter()
            .find(|entry| entry.manifest().id == "player")
            .expect("player entry");
        let manifest = entry.manifest();
        assert_eq!(
            manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (48, 3)
            }
        );
        let launcher = manifest.launcher.as_ref().expect("launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "player.open");
        assert_eq!(entry.min_size_for_span((48, 4)), size(px(320.), px(56.)));
        assert_eq!(entry.min_size_for_span((18, 24)), size(px(200.), px(240.)));
        assert_eq!(entry.min_size_for_span((24, 12)), size(px(320.), px(56.)));
        assert_eq!(entry.min_size_for_span((16, 12)), size(px(200.), px(180.)));
    }

    #[test]
    fn preferred_max_height_for_span_is_monotonic_and_banner_only() {
        let plugin = module();
        let entry = plugin.entries().iter().next().expect("player entry");

        let caps: Vec<Option<Pixels>> = (3..=8)
            .map(|rows| entry.preferred_max_height_for_span((48, rows)))
            .collect();
        assert_eq!(
            caps,
            vec![
                Some(px(68.)),
                Some(px(96.)),
                Some(px(128.)),
                Some(px(160.)),
                Some(px(196.)),
                None,
            ],
            "3->8 rows grows monotonically and uncaps at 8"
        );
        let heights: Vec<f32> = caps.iter().flatten().map(|cap| f32::from(*cap)).collect();
        for pair in heights.windows(2) {
            assert!(pair[1] > pair[0], "comfort cap must not stall: {heights:?}");
        }

        // Exact double-width spans are banners; one column narrower is not.
        assert_eq!(entry.preferred_max_height_for_span((6, 3)), Some(px(68.)));
        assert_eq!(entry.preferred_max_height_for_span((8, 4)), Some(px(96.)));
        for rows in [3, 4, 5, 6, 7, 8] {
            assert_eq!(
                entry.preferred_max_height_for_span((rows * 2 - 1, rows)),
                None,
                "{rows} rows one column under 2x must be uncapped"
            );
        }
    }

    #[gpui_kit::test]
    async fn bar_and_card_layouts_follow_pane_aspect_and_fit_min_bounds(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );

        for (pane, required_ids) in [
            (
                size(px(960.), px(72.)),
                vec![
                    "player-bar-layout",
                    "player-cover-frame",
                    "player-previous",
                    "player-play-pause",
                    "player-stop",
                    "player-next",
                    "player-progress",
                    "playback-mode-trigger",
                    "player-mute",
                    "player-volume",
                ],
            ),
            (
                size(px(320.), px(56.)),
                vec![
                    "player-bar-layout",
                    "player-cover-frame",
                    "player-previous",
                    "player-play-pause",
                    "player-next",
                    "player-progress",
                    "player-volume-trigger",
                ],
            ),
        ] {
            let (_host, bar_window, _view) =
                open_player_window(Arc::clone(&app), runtime.clone(), pane, cx);
            cx.update_window(bar_window, |_, window, cx| {
                window.render_frame(cx);
                window.within("player-bar-layout").find("player-play-pause");
                assert!(window.try_find("player-card-layout").is_none());
                assert_elements_within_viewport(window, &required_ids);
                assert_text_runs_non_overlapping(window);
            })
            .expect("render bar");
        }

        for (pane, required_ids) in [
            (
                size(px(320.), px(420.)),
                vec![
                    "player-card-layout",
                    "player-cover-frame",
                    "player-previous",
                    "player-play-pause",
                    "player-stop",
                    "player-next",
                    "player-progress",
                    "playback-mode-trigger",
                    "player-mute",
                    "player-volume",
                ],
            ),
            (
                size(px(300.), px(360.)),
                vec![
                    "player-card-layout",
                    "player-cover-frame",
                    "player-previous",
                    "player-play-pause",
                    "player-stop",
                    "player-next",
                    "player-progress",
                    "playback-mode-trigger",
                    "player-mute",
                    "player-volume",
                ],
            ),
        ] {
            let (_host, card_window, _view) =
                open_player_window(Arc::clone(&app), runtime.clone(), pane, cx);
            cx.update_window(card_window, |_, window, cx| {
                window.render_frame(cx);
                window
                    .within("player-card-layout")
                    .find("player-play-pause");
                assert!(window.try_find("player-bar-layout").is_none());
                assert_elements_within_viewport(window, &required_ids);
                assert_text_runs_non_overlapping(window);
            })
            .expect("render card");
        }

        // Verify populated playing track metadata does not overflow min bar (320x56) or min card (200x240).
        let track_id = seed_track(dir.path(), "min_bounds_track.wav", &app, &runtime);
        app.playback().play_or_toggle_track(track_id, None);
        until(cx, |_| {
            app.playback().snapshot().player_state.track_id == Some(track_id)
        });
        for (pane, root_id) in [
            (size(px(320.), px(56.)), "player-bar-layout"),
            (size(px(300.), px(360.)), "player-card-layout"),
        ] {
            let (_host, win, _view) =
                open_player_window(Arc::clone(&app), runtime.clone(), pane, cx);
            cx.update_window(win, |_, window, cx| {
                window.render_frame(cx);
                window.within(root_id).find("player-title");
                assert_elements_within_viewport(
                    window,
                    &[root_id, "player-title", "player-play-pause"],
                );
                assert_text_runs_non_overlapping(window);
            })
            .expect("render populated min pane");
        }
    }

    #[gpui_kit::test]
    async fn prepaint_resize_switches_dynamically_between_bar_and_card(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let (_host, window, view) = open_player_window(app, runtime, size(px(960.), px(72.)), cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-bar-layout");
        })
        .expect("initial bar layout");

        cx.simulate_window_resize(window, size(px(320.), px(420.)));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("re-prepaint resized pane");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-card-layout");
            assert!(window.try_find("player-bar-layout").is_none());
        })
        .expect("switched to card layout");
        let _ = view;
    }

    #[gpui_kit::test]
    async fn play_pause_volume_locate_and_error_dismiss_forward_to_playback_controller(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let track_id = seed_track(dir.path(), "tone.wav", &app, &runtime);
        app.playback().play_or_toggle_track(track_id, None);
        until(cx, |_| {
            app.playback().snapshot().player_state.status == PlayerStatus::Playing
        });

        let (host, window, view) = open_player_window(
            Arc::clone(&app),
            runtime.clone(),
            size(px(960.), px(72.)),
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-play-pause", cx);
        })
        .expect("click play/pause");
        until(cx, |_| {
            app.playback().snapshot().player_state.status == PlayerStatus::Paused
        });

        // Clicking the track title must NOT trigger locate_track (locate button deleted in v2).
        cx.update_window(window, |_, window, cx| {
            window.click("player-title", cx);
            assert!(window.try_find("player-locate").is_none());
            assert!(window.try_find("player-signal-path-trigger").is_none());
        })
        .expect("click track title");
        assert!(host.located.borrow().is_empty());

        // Volume slider change + release commits new gain to PlaybackController & persisted settings.
        let volume_entity = cx.read(|cx| view.read(cx).volume.clone());
        cx.update_window(window, |_, window, cx| {
            volume_entity.update(cx, |slider, cx| {
                slider.set_value(25.0, window, cx);
                cx.emit(SliderEvent::Release(SliderValue::Single(25.0)));
            });
        })
        .expect("emit slider release");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.committed && (snap.player_state.volume - 0.25).abs() < 0.02
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let readout = window.find("player-volume-percent");
            assert!(readout.visible());
            assert!(texts(window).iter().any(|run| run.text() == "25%"));
        })
        .expect("verify live volume percentage label");
        let settings = app.get_settings().expect("get settings");
        assert!((settings.playback.volume - 0.25).abs() < 0.02);

        // Mode & mute controls forward cleanly.
        cx.update_window(window, |_, window, cx| {
            window.click("playback-mode-trigger", cx);
            window.click("player-mute", cx);
        })
        .expect("click mode & mute");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.mode != PlaybackMode::Sequential && snap.player_state.muted
        });

        // Dragging the volume slider above 0 while muted optimistically clears mute state and updates percent immediately.
        cx.update_window(window, |_, window, cx| {
            volume_entity.update(cx, |slider, cx| {
                slider.set_value(60.0, window, cx);
                cx.emit(SliderEvent::Change(SliderValue::Single(60.0)));
            });
        })
        .expect("emit slider drag change while muted");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let readout = window.find("player-volume-percent");
            assert!(readout.visible());
            assert!(texts(window).iter().any(|run| run.text() == "60%"));
            assert_eq!(
                window.find("player-mute").label(),
                Some(rv_i18n::t(Locale::EnUs, "player.mute"))
            );
        })
        .expect("verify unmuted preview on drag");

        cx.update_window(window, |_, window, cx| {
            volume_entity.update(cx, |slider, cx| {
                slider.set_value(60.0, window, cx);
                cx.emit(SliderEvent::Release(SliderValue::Single(60.0)));
            });
        })
        .expect("commit dragged volume");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.committed
                && !snap.player_state.muted
                && (snap.player_state.volume - 0.60).abs() < 0.02
        });

        // Trigger error on a missing file and dismiss via the UI error banner.
        let missing_id = seed_track(dir.path(), "missing.wav", &app, &runtime);
        std::fs::remove_file(dir.path().join("missing.wav")).expect("remove second wav");
        app.playback().play_or_toggle_track(missing_id, None);
        until(cx, |_| {
            app.playback()
                .snapshot()
                .player_state
                .error_message
                .is_some()
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-error");
            window.click("player-error-dismiss", cx);
        })
        .expect("dismiss error");
        until(cx, |_| {
            app.playback()
                .snapshot()
                .player_state
                .error_message
                .is_none()
        });
    }

    #[gpui_kit::test]
    async fn rtl_locale_renders_bar_and_card_without_overlap_or_clipping(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let track_id = seed_track(dir.path(), "rtl.wav", &app, &runtime);
        app.playback().play_or_toggle_track(track_id, None);
        until(cx, |_| {
            app.playback().snapshot().player_state.track_id == Some(track_id)
        });

        cx.update(|cx| LayoutDirection::Rtl.set_global(cx));
        for pane in [size(px(960.), px(72.)), size(px(320.), px(420.))] {
            let (host, window, _view) =
                open_player_window(Arc::clone(&app), runtime.clone(), pane, cx);
            *host.locale.borrow_mut() = Locale::Ar;
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert_elements_within_viewport(window, &["player-play-pause", "player-progress"]);
                assert_text_runs_non_overlapping(window);
            })
            .expect("render rtl layout");
        }
        cx.update(|cx| LayoutDirection::Ltr.set_global(cx));
    }

    #[gpui_kit::test]
    async fn idle_play_starts_from_library_and_stop_preserves_resume_and_next(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let track_a = seed_track(dir.path(), "idle_a.wav", &app, &runtime);
        let track_b = seed_track(dir.path(), "idle_b.wav", &app, &runtime);
        assert_eq!(
            app.playback().snapshot().player_state.status,
            PlayerStatus::Idle
        );
        assert!(app.playback().snapshot().player_state.queue.is_empty());

        // Start playback from pure Idle via the UI play button.
        let (_host, window, _view) = open_player_window(
            Arc::clone(&app),
            runtime.clone(),
            size(px(960.), px(72.)),
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-play-pause", cx);
        })
        .expect("click play from idle");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Playing
                && snap.player_state.track_id == Some(track_a)
        });

        // Stop returns status to Idle with track_id = None, while keeping queue populated.
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-stop", cx);
        })
        .expect("click stop");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Idle && snap.player_state.track_id.is_none()
        });
        assert!(!app.playback().snapshot().player_state.queue.is_empty());

        // After Stop (`track_id = None`), Next resumes from queue[0] (`track_a`).
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-next", cx);
        })
        .expect("click next after stop");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Playing
                && snap.player_state.track_id == Some(track_a)
        });

        // Next while playing `track_a` advances to `track_b` immediately without waiting for EOF.
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-next", cx);
        })
        .expect("click next while playing");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Playing
                && snap.player_state.track_id == Some(track_b)
        });

        // Stop again and resume via play/pause (`queue[0]` == `track_a`).
        cx.update_window(window, |_, window, cx| {
            window.click("player-stop", cx);
        })
        .expect("click stop again");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Idle && snap.player_state.track_id.is_none()
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-play-pause", cx);
        })
        .expect("click play after stop");
        until(cx, |_| {
            let snap = app.playback().snapshot();
            snap.player_state.status == PlayerStatus::Playing
                && snap.player_state.track_id == Some(track_a)
        });
    }

    const LONG_TITLE: &str = "深海的回声与城市的霓虹在午夜交织成一首永不落幕的长歌 The Long and Winding Title That Keeps Going";
    const LONG_ARTIST: &str = "一位名字非常非常长的艺术家与他的合作者在无尽的夜色中共同演绎 Nils Frahm & Friends Ensemble";
    const LONG_ALBUM: &str = "一张名字同样非常非常长的专辑记录了深海的回声与城市的霓虹 All Melody Deluxe Anniversary Edition";

    fn fabricated_row(title: &str) -> TrackRow {
        TrackRow {
            id: 7,
            title: Some(title.to_owned()),
            artist: Some(LONG_ARTIST.to_owned()),
            album: Some(LONG_ALBUM.to_owned()),
            album_artist: None,
            codec: "flac".into(),
            container: "flac".into(),
            duration_ms: 245_000,
            bitrate: Some(2840),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            genre: None,
            has_cover: false,
            cover_hash: None,
            missing: false,
            scan_error: false,
            year: Some(2024),
            track_no: None,
            track_total: None,
            disc_no: None,
            disc_total: None,
            cue_path: Some("/music/long.cue".into()),
            cue_track_no: None,
            cue_start_ms: None,
            cue_end_ms: None,
            size_bytes: 1,
            mtime: 1,
            added_at: String::new(),
            writable: true,
            path: "/music/long.flac".into(),
        }
    }

    fn fabricated_snapshot(status: PlayerStatus, title: &str) -> PlaybackUiSnapshot {
        let row = fabricated_row(title);
        PlaybackUiSnapshot {
            player_state: PlayerStateSnapshot {
                status,
                track_id: Some(row.id),
                title: title.to_owned(),
                artist: row.artist.clone(),
                album: row.album.clone(),
                container: Some("flac".into()),
                codec: Some("flac".into()),
                bit_depth: Some(24),
                sample_rate: Some(96_000),
                bitrate: Some(2840),
                duration: 245.0,
                volume: 0.6,
                ..PlayerStateSnapshot::default()
            },
            playing_track: Some(row),
            position_sec: 42.0,
            committed: true,
        }
    }

    /// Stopped: no current track, so the bar renders its stopped label and only the
    /// volume control in the trailing zone.
    fn stopped_snapshot() -> PlaybackUiSnapshot {
        PlaybackUiSnapshot {
            player_state: PlayerStateSnapshot {
                status: PlayerStatus::Idle,
                volume: 0.6,
                ..PlayerStateSnapshot::default()
            },
            playing_track: None,
            position_sec: 0.0,
            committed: true,
        }
    }

    /// A plain high-res FLAC track: four spec pills, no CUE and no loading badge.
    fn plain_flac_snapshot() -> PlaybackUiSnapshot {
        let mut snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        if let Some(row) = snapshot.playing_track.as_mut() {
            row.cue_path = None;
        }
        snapshot
    }

    /// Two spec pills only: `MP3` and `44.1 kHz`. No depth, bitrate, CUE or loading badge.
    fn mp3_snapshot() -> PlaybackUiSnapshot {
        let mut snapshot = fabricated_snapshot(PlayerStatus::Playing, LONG_TITLE);
        snapshot.player_state.container = Some("mp3".into());
        snapshot.player_state.codec = Some("mp3".into());
        snapshot.player_state.bit_depth = None;
        snapshot.player_state.sample_rate = Some(44_100);
        snapshot.player_state.bitrate = None;
        if let Some(row) = snapshot.playing_track.as_mut() {
            row.container = "mp3".into();
            row.codec = "mp3".into();
            row.bit_depth = None;
            row.sample_rate = Some(44_100);
            row.bitrate = None;
            row.cue_path = None;
        }
        snapshot
    }

    /// Error banner in the left wing, with a message long enough to want the whole row.
    fn error_bar_snapshot() -> PlaybackUiSnapshot {
        let mut snapshot = fabricated_snapshot(PlayerStatus::Error, LONG_TITLE);
        snapshot.player_state.error_message = Some(
            "无法解码：the decoder rejected this extremely long error that must stay inside the left wing".into(),
        );
        snapshot
    }

    /// Badges whose labels are much wider than a normal FLAC row.
    fn extreme_badge_snapshot() -> PlaybackUiSnapshot {
        let mut snapshot = plain_flac_snapshot();
        snapshot.player_state.container = Some("wv".into());
        snapshot.player_state.codec = Some("wavpack".into());
        snapshot.player_state.bit_depth = Some(32);
        snapshot.player_state.sample_rate = Some(384_000);
        snapshot.player_state.bitrate = Some(24_576);
        if let Some(row) = snapshot.playing_track.as_mut() {
            row.container = "wv".into();
            row.codec = "wavpack".into();
            row.bit_depth = Some(32);
            row.sample_rate = Some(384_000);
            row.bitrate = Some(24_576);
        }
        snapshot
    }

    fn apply_player_theme(cx: &mut TestAppContext, locale: Locale, font: UiFontSize) {
        cx.update(|cx| {
            rv_ui_kit::theme::apply_theme_to_gpui(
                ColorThemeId::default(),
                ThemePreference::Dark,
                locale,
                true,
                font,
                cx,
            );
        });
        set_layout_locale(cx, locale);
    }

    fn open_with_snapshot(
        app: Arc<AppService>,
        runtime: Handle,
        pane: Size<Pixels>,
        snapshot: PlaybackUiSnapshot,
        cx: &mut TestAppContext,
    ) -> (Rc<FakeHost>, AnyWindowHandle, Entity<PlayerView>) {
        let (host, window, view) = open_player_window(app, runtime, pane, cx);
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(snapshot, window, cx));
        })
        .expect("apply fabricated snapshot");
        cx.run_until_parked();
        (host, window, view)
    }

    fn set_layout_locale(cx: &mut TestAppContext, locale: Locale) {
        cx.update(|cx| {
            if locale == Locale::Ar {
                LayoutDirection::Rtl.set_global(cx);
            } else {
                LayoutDirection::Ltr.set_global(cx);
            }
        });
    }

    fn expected_root(pane: Size<Pixels>) -> &'static str {
        match layout::solve_layout(pane, px(rv_core::REM_BASE_PX)).archetype {
            layout::PlayerArchetype::Bar { .. } => "player-bar-layout",
            layout::PlayerArchetype::SquareWidget => "player-square-widget-layout",
            layout::PlayerArchetype::LandscapeSplit => "player-split-card-layout",
            layout::PlayerArchetype::VerticalCard => "player-card-layout",
        }
    }

    #[gpui_kit::test]
    async fn all_five_archetypes_render_within_bounds_with_long_cjk_and_rtl_wrapping(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let panes = [
            size(px(320.), px(56.)),
            // The narrow two-row floor: 420 is the solver minimum and 447 sits just
            // below the 480 side-button breakpoint where the center floor widens.
            size(px(420.), px(76.)),
            size(px(447.), px(76.)),
            size(px(490.), px(76.)),
            size(px(960.), px(90.)),
            size(px(1266.), px(90.)),
            size(px(240.), px(124.)),
            size(px(240.), px(150.)),
            size(px(520.), px(187.)),
            size(px(520.), px(236.)),
            // Tight split decks where six simultaneous pills wrap onto three rows.
            size(px(400.), px(248.)),
            size(px(430.), px(260.)),
            size(px(200.), px(220.)),
            size(px(200.), px(240.)),
            // Tall deck whose 268px info column also wraps six pills onto three rows.
            size(px(300.), px(360.)),
            size(px(470.), px(560.)),
        ];
        for locale in [Locale::EnUs, Locale::Ar, Locale::Ru] {
            set_layout_locale(cx, locale);
            for pane in panes {
                let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
                let (host, window, _view) =
                    open_with_snapshot(Arc::clone(&app), runtime.clone(), pane, snapshot, cx);
                *host.locale.borrow_mut() = locale;
                let root = expected_root(pane);
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    window.find(root);
                    for other in [
                        "player-bar-layout",
                        "player-square-widget-layout",
                        "player-split-card-layout",
                        "player-card-layout",
                    ] {
                        if other != root {
                            assert!(
                                window.try_find(other).is_none(),
                                "pane {pane:?} must render only {root}, found {other}"
                            );
                        }
                    }
                    // Optional controls (popover-only mute, hidden mode/stop) only join
                    // the containment audit when the stage actually mounts them.
                    let mut ids = vec![
                        root,
                        "player-cover-frame",
                        "player-previous",
                        "player-play-pause",
                        "player-next",
                        "player-progress",
                    ];
                    for optional in [
                        "player-volume",
                        "player-volume-trigger",
                        "player-mute",
                        "playback-mode-trigger",
                        "player-stop",
                        "player-right",
                    ] {
                        if window.try_find(optional).is_some() {
                            ids.push(optional);
                        }
                    }
                    assert!(
                        window.try_find("player-volume").is_some()
                            || window.try_find("player-volume-trigger").is_some(),
                        "pane {pane:?} must expose one volume control"
                    );
                    assert_elements_within_viewport(window, &ids);
                    assert_text_runs_non_overlapping(window);
                    if window.try_find("player-volume-inline").is_some() {
                        assert!(window.find("player-volume-percent").visible());
                    }
                    let runs = texts(window);
                    assert!(
                        !runs
                            .iter()
                            .any(|run| run.text().to_ascii_lowercase().contains("queue")),
                        "the player never renders queue counters"
                    );
                })
                .expect("render archetype");
            }
        }
        set_layout_locale(cx, Locale::EnUs);
    }

    #[gpui_kit::test]
    async fn card_and_wide_bar_enforce_symmetric_five_button_transport_order(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let order = [
            "playback-mode-trigger",
            "player-previous",
            "player-play-pause",
            "player-next",
            "player-stop",
        ];
        for (locale, ascending) in [(Locale::EnUs, true), (Locale::Ar, false)] {
            set_layout_locale(cx, locale);
            let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
            let (host, window, _view) = open_with_snapshot(
                Arc::clone(&app),
                runtime.clone(),
                size(px(1266.), px(90.)),
                snapshot,
                cx,
            );
            *host.locale.borrow_mut() = locale;
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let xs: Vec<f32> = order
                    .iter()
                    .map(|id| f32::from(window.find(*id).bounds().origin.x))
                    .collect();
                for pair in xs.windows(2) {
                    if ascending {
                        assert!(
                            pair[1] > pair[0],
                            "LTR transport order {order:?} must ascend, got {xs:?}"
                        );
                    } else {
                        assert!(
                            pair[1] < pair[0],
                            "RTL transport order {order:?} must mirror, got {xs:?}"
                        );
                    }
                }
            })
            .expect("render wide bar transport");
        }
        set_layout_locale(cx, Locale::EnUs);

        for pane in [size(px(260.), px(260.)), size(px(470.), px(560.))] {
            let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
            let (_host, window, _view) =
                open_with_snapshot(Arc::clone(&app), runtime.clone(), pane, snapshot, cx);
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let play = window.find("player-play-pause").bounds();
                let volume = window.find("player-volume").bounds();
                assert!(
                    volume.origin.y > play.origin.y,
                    "vertical deck volume {volume:?} must sit below play {play:?}"
                );
                let xs: Vec<f32> = order
                    .iter()
                    .map(|id| f32::from(window.find(*id).bounds().origin.x))
                    .collect();
                for pair in xs.windows(2) {
                    assert!(pair[1] > pair[0], "LTR deck transport order {xs:?}");
                }
            })
            .expect("render vertical deck transport");
        }
    }

    #[gpui_kit::test]
    async fn wide_bar_right_zone_hugs_the_trailing_edge_playing_and_stopped(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        for pane in [size(px(1266.), px(90.)), size(px(1600.), px(90.))] {
            for locale in [Locale::EnUs, Locale::Ar] {
                set_layout_locale(cx, locale);
                for playing in [true, false] {
                    let snapshot = if playing {
                        fabricated_snapshot(PlayerStatus::Playing, LONG_TITLE)
                    } else {
                        stopped_snapshot()
                    };
                    let (host, window, _view) =
                        open_with_snapshot(Arc::clone(&app), runtime.clone(), pane, snapshot, cx);
                    *host.locale.borrow_mut() = locale;
                    cx.update_window(window, |_, window, cx| {
                        window.render_frame(cx);
                        let viewport = window.viewport_size();
                        let vw = f32::from(viewport.width);
                        let right = window.find("player-right").bounds();
                        let volume = window.find("player-volume-inline").bounds();
                        if locale == Locale::Ar {
                            let right_gap = f32::from(right.origin.x);
                            let volume_gap = f32::from(volume.origin.x);
                            assert!(
                                (0.0..=20.0).contains(&right_gap),
                                "{pane:?} {locale} playing={playing}: player-right must hug the \
                                 mirrored trailing edge inside the viewport, gap {right_gap}"
                            );
                            assert!(
                                (0.0..=20.0).contains(&volume_gap),
                                "{pane:?} {locale} playing={playing}: player-volume-inline must hug the \
                                 mirrored trailing edge inside the viewport, gap {volume_gap}"
                            );
                        } else {
                            let right_gap = vw - f32::from(right.right());
                            let volume_gap = vw - f32::from(volume.right());
                            assert!(
                                (0.0..=20.0).contains(&right_gap),
                                "{pane:?} {locale} playing={playing}: player-right must hug the \
                                 trailing edge inside the viewport, gap {right_gap}"
                            );
                            assert!(
                                (0.0..=20.0).contains(&volume_gap),
                                "{pane:?} {locale} playing={playing}: player-volume-inline must hug the \
                                 trailing edge inside the viewport, gap {volume_gap}"
                            );
                        }
                    })
                    .expect("render wide bar");
                }
            }
        }
        set_layout_locale(cx, Locale::EnUs);
    }

    #[gpui_kit::test]
    async fn signal_and_format_badges_never_render_inside_any_player_archetype(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        for pane in [
            size(px(1266.), px(90.)),
            size(px(260.), px(360.)),
            size(px(520.), px(236.)),
            size(px(260.), px(260.)),
        ] {
            let snapshot = plain_flac_snapshot();
            let (_host, window, _view) =
                open_with_snapshot(Arc::clone(&app), runtime.clone(), pane, snapshot, cx);
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let ids = vec![expected_root(pane)];
                for retired_id in [
                    "player-spec-format",
                    "player-spec-bit-depth",
                    "player-spec-sample-rate",
                    "player-spec-bitrate",
                    "player-spec-badges",
                    "player-signal-path-trigger",
                ] {
                    assert!(
                        window.try_find(retired_id).is_none(),
                        "{pane:?} must not render retired format/signal badge {retired_id}"
                    );
                }
                assert_elements_within_viewport(window, &ids);
            })
            .expect("render clean deck without format badges");
        }
    }

    #[gpui_kit::test]
    async fn tight_volume_popover_opens_adjusts_and_closes_automatically_on_resize_to_inline(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        // Dock the 490x76 pane at the bottom of a realistic 800x400 host window, the way
        // `ClassicWorkbench` presents it; a 490x76 window clamps the popover hitbox.
        let (_host, window, view, harness, pane) = open_docked_player_window(
            Arc::clone(&app),
            runtime.clone(),
            size(px(800.), px(400.)),
            size(px(490.), px(76.)),
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(snapshot, window, cx));
        })
        .expect("apply fabricated snapshot");
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("player-volume-popover").is_none());
            window.click("player-volume-trigger", cx);
        })
        .expect("open tight volume popover");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-volume-popover");
            window.find("player-volume");
            window.click("player-mute", cx);
        })
        .expect("mute inside open popover");
        until(cx, |_| app.playback().snapshot().player_state.muted);
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.find("player-volume-popover").visible(),
                "muting inside the popover must not dismiss it"
            );
            window.press("escape", cx);
        })
        .expect("escape closes popover");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("player-volume-popover").is_none());
            window.click("player-volume-trigger", cx);
        })
        .expect("reopen popover");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-volume-popover");
            let track_bounds = window
                .within("player-volume")
                .find("slider-bar-container")
                .bounds();
            let track = gpui_kit::point(
                track_bounds.left() + track_bounds.size.width * 0.2,
                track_bounds.center().y,
            );
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: track,
                    modifiers: window.modifiers(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .expect("start volume drag");
        cx.run_until_parked();
        assert!(
            cx.read(|cx| view.read(cx).volume_dragging),
            "pressing the popover thumb starts an optimistic volume drag"
        );

        // Cross into the inline stage while the pointer is still down: the popover
        // unmounts, no pointer-up can arrive, and the drag must be cancelled and
        // committed instead of sticking forever.
        pane.set(size(px(960.), px(90.)));
        cx.update(|cx| {
            harness.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("re-prepaint resized pane");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("player-volume-popover").is_none(),
                "popover must close automatically on resize into an inline stage"
            );
            assert!(window.try_find("player-volume-trigger").is_none());
            window.find("player-volume");
            assert!(
                window.try_find("player-volume-drag-readout").is_none(),
                "the remounted inline slider must not show a stuck drag readout"
            );
        })
        .expect("inline volume after resize");
        assert!(
            !cx.read(|cx| view.read(cx).volume_dragging),
            "crossing into the inline stage cancels the popover drag"
        );
    }

    #[gpui_kit::test]
    async fn inline_to_popover_resize_mid_drag_cancels_cleanly(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        // 640 wide solves to inline volume; 580 wide crosses back under the 600px
        // `BAR_INLINE_VOLUME_MIN_W` breakpoint and swaps the slider for the trigger.
        let (_host, window, view, harness, pane) = open_docked_player_window(
            Arc::clone(&app),
            runtime.clone(),
            size(px(800.), px(400.)),
            size(px(640.), px(84.)),
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(snapshot, window, cx));
        })
        .expect("apply fabricated snapshot");
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-volume");
            assert!(window.try_find("player-volume-trigger").is_none());
            let track_bounds = window
                .within("player-volume")
                .find("slider-bar-container")
                .bounds();
            let track = gpui_kit::point(
                track_bounds.left() + track_bounds.size.width * 0.2,
                track_bounds.center().y,
            );
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: track,
                    modifiers: window.modifiers(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .expect("start inline volume drag");
        cx.run_until_parked();
        assert!(
            cx.read(|cx| view.read(cx).volume_dragging),
            "pressing the inline track starts an optimistic volume drag"
        );

        // Cross into the popover stage (< 520px) while the pointer is still down: the inline
        // slider unmounts, no pointer-up can arrive, and the drag must be cancelled so
        // `TrackSlider`'s keyed drag state cannot leak onto the remounted popover slider.
        pane.set(size(px(490.), px(84.)));
        cx.update(|cx| {
            harness.update(cx, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .expect("re-prepaint resized pane");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-volume-trigger");
            assert!(
                window.try_find("player-volume").is_none(),
                "the inline slider is replaced by the popover trigger"
            );
        })
        .expect("popover trigger after resize");
        assert!(
            !cx.read(|cx| view.read(cx).volume_dragging),
            "crossing into the popover stage cancels the inline drag"
        );

        // With no drag pending, an external volume snapshot flows straight into the
        // remounted slider state instead of being pinned by the cancelled optimistic gain.
        app.playback().commit_volume(0.35);
        until(cx, |cx| {
            let gain = cx.read(|cx| f64::from(view.read(cx).volume.read(cx).value().end()));
            (gain - 35.0).abs() < 0.5
        });

        // Remounting the slider inside the popover must not resurrect the cancelled drag.
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("player-volume-trigger", cx);
        })
        .expect("open volume popover");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("player-volume-popover");
            window.find("player-volume");
            assert!(
                window.try_find("player-volume-drag-readout").is_none(),
                "the remounted popover slider must not show a stuck drag readout"
            );
        })
        .expect("popover volume at rest");
    }

    #[gpui_kit::test]
    async fn volume_drag_badge_appears_only_during_drag_and_clears_on_release(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        let (_host, window, view) = open_with_snapshot(
            Arc::clone(&app),
            runtime.clone(),
            size(px(960.), px(90.)),
            snapshot,
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("player-volume-drag-readout").is_none(),
                "no drag readout at rest"
            );
        })
        .expect("volume at rest");

        let volume_entity = cx.read(|cx| view.read(cx).volume.clone());
        cx.update_window(window, |_, window, cx| {
            volume_entity.update(cx, |slider, cx| {
                slider.set_value(60.0, window, cx);
                cx.emit(SliderEvent::Change(SliderValue::Single(60.0)));
            });
        })
        .expect("emit volume change");
        cx.run_until_parked();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("player-volume-drag-readout").is_none(),
                "a programmatic change alone must not show the readout"
            );
            let thumb = window
                .within("player-volume")
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    modifiers: window.modifiers(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
        })
        .expect("press volume thumb");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let badge = window.find("player-volume-drag-readout");
            assert!(
                badge.label().unwrap_or_default().contains("60%"),
                "drag readout carries the live gain: {:?}",
                badge.label()
            );
            let thumb = window
                .within("player-volume")
                .find(("slider-thumb", 0_u32))
                .bounds()
                .center();
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: thumb,
                    modifiers: window.modifiers(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
        })
        .expect("release volume thumb");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("player-volume-drag-readout").is_none(),
                "release clears the drag readout"
            );
        })
        .expect("readout cleared");
    }

    #[gpui_kit::test]
    async fn title_marquee_animates_only_while_playing_and_resets_on_pause_or_track_change(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let snapshot = fabricated_snapshot(PlayerStatus::Playing, LONG_TITLE);
        let (_host, window, view) = open_with_snapshot(
            Arc::clone(&app),
            runtime.clone(),
            size(px(1266.), px(90.)),
            snapshot,
            cx,
        );
        cx.update(|cx| cx.set_reduce_motion(false));

        // Settle the container-width measurement before sampling animation frames.
        for _ in 0..3 {
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .expect("settle marquee");
            cx.run_until_parked();
        }
        let playing_frames = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let _stale = window.simulate_next_frame(cx);
                window.render_frame(cx);
                window.simulate_next_frame(cx)
            })
            .expect("sample playing frames");
        assert!(
            playing_frames > 0,
            "an overflowing title schedules frames while playing"
        );

        let paused = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(paused, window, cx));
        })
        .expect("pause");
        cx.run_until_parked();
        let paused_frames = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let _stale = window.simulate_next_frame(cx);
                window.render_frame(cx);
                window.simulate_next_frame(cx)
            })
            .expect("sample paused frames");
        assert_eq!(paused_frames, 0, "a paused title must not wake");

        // Switching tracks while paused keeps the marquee inert.
        let switched = fabricated_snapshot(
            PlayerStatus::Paused,
            "另一首完全不同却同样漫长的歌曲 Another Completely Different Long Title",
        );
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(switched, window, cx));
        })
        .expect("switch paused track");
        cx.run_until_parked();
        let switched_frames = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let _stale = window.simulate_next_frame(cx);
                window.render_frame(cx);
                window.simulate_next_frame(cx)
            })
            .expect("sample switched frames");
        assert_eq!(switched_frames, 0, "track changes stay inert while paused");

        // Resuming starts the animation cleanly from the new track.
        let resumed = fabricated_snapshot(
            PlayerStatus::Playing,
            "另一首完全不同却同样漫长的歌曲 Another Completely Different Long Title",
        );
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(resumed, window, cx));
        })
        .expect("resume");
        cx.run_until_parked();
        let resumed_frames = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let _stale = window.simulate_next_frame(cx);
                window.render_frame(cx);
                window.simulate_next_frame(cx)
            })
            .expect("sample resumed frames");
        assert!(
            resumed_frames > 0,
            "resuming schedules marquee frames for the new title"
        );
    }

    fn zone_gap_ok(leading_right: Pixels, trailing_origin: Pixels) -> bool {
        leading_right <= trailing_origin + px(0.5)
    }

    #[gpui_kit::test]
    async fn wide_bar_center_stays_geometrically_centered_across_states_font_sizes_and_rtl(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let states = [
            ("idle", stopped_snapshot()),
            ("mp3", mp3_snapshot()),
            ("flac", plain_flac_snapshot()),
            ("error", error_bar_snapshot()),
        ];
        for font in [
            UiFontSize::Compact,
            UiFontSize::Default,
            UiFontSize::Large,
            UiFontSize::ExtraLarge,
        ] {
            for locale in [Locale::EnUs, Locale::Ar] {
                for width in [760.0, 960.0, 1266.0, 1600.0] {
                    let mut centers = Vec::new();
                    let (host, window, view) = open_with_snapshot(
                        Arc::clone(&app),
                        runtime.clone(),
                        size(px(width), px(90.)),
                        states[0].1.clone(),
                        cx,
                    );
                    *host.locale.borrow_mut() = locale;
                    apply_player_theme(cx, locale, font);
                    for (index, (name, snapshot)) in states.iter().enumerate() {
                        if index > 0 {
                            let snapshot = snapshot.clone();
                            cx.update_window(window, |_, window, cx| {
                                view.update(cx, |view, cx| {
                                    view.apply_snapshot(snapshot, window, cx);
                                });
                            })
                            .expect("apply bar snapshot");
                            cx.run_until_parked();
                        }
                        let center_x = cx
                            .update_window(window, |_, window, cx| {
                                window.render_frame(cx);
                                let viewport = window.viewport_size();
                                let rem = window.rem_size();
                                assert_eq!(
                                    rem,
                                    px(font.rem_size_px()),
                                    "{width} {font:?} {locale} rem drifted"
                                );
                                let left = window.find("player-left").bounds();
                                let center = window.find("player-center").bounds();
                                let right = window.find("player-right").bounds();
                                let mid =
                                    f32::from(center.origin.x) + f32::from(center.size.width) * 0.5;
                                let target = f32::from(viewport.width) * 0.5;
                                assert!(
                                    (mid - target).abs() <= 1.0,
                                    "{width} {font:?} {locale} {name}: center {mid} vs {target}, \
                                     left {left:?} center {center:?} right {right:?}"
                                );
                                let rtl = locale == Locale::Ar;
                                if rtl {
                                    assert!(
                                        zone_gap_ok(right.right(), center.origin.x)
                                            && zone_gap_ok(center.right(), left.origin.x),
                                        "{width} {font:?} {locale} {name}: RTL zones overlap \
                                         left {left:?} center {center:?} right {right:?}"
                                    );
                                } else {
                                    assert!(
                                        zone_gap_ok(left.right(), center.origin.x)
                                            && zone_gap_ok(center.right(), right.origin.x),
                                        "{width} {font:?} {locale} {name}: LTR zones overlap \
                                         left {left:?} center {center:?} right {right:?}"
                                    );
                                }
                                if let Some(badges) = window.try_find("player-spec-badges") {
                                    let badges = badges.bounds();
                                    assert!(
                                        badges.origin.x >= right.origin.x - px(0.5)
                                            && badges.right() <= right.right() + px(0.5),
                                        "{width} {font:?} {locale} {name}: badges {badges:?} \
                                         escape player-right {right:?}"
                                    );
                                    let volume = window.find("player-volume-inline").bounds();
                                    let overlap = badges.origin.x < volume.right()
                                        && volume.origin.x < badges.right();
                                    assert!(
                                        !overlap,
                                        "{width} {font:?} {locale} {name}: badges {badges:?} \
                                         overlap volume {volume:?}"
                                    );
                                }
                                let pad = f32::from(metrics::SPACE_16.to_pixels(rem));
                                let volume = window.find("player-volume-inline").bounds();
                                let (right_gap, volume_gap) = if rtl {
                                    (f32::from(right.origin.x), f32::from(volume.origin.x))
                                } else {
                                    (
                                        f32::from(viewport.width - right.right()),
                                        f32::from(viewport.width - volume.right()),
                                    )
                                };
                                assert!(
                                    (right_gap - pad).abs() <= 2.5
                                        && (volume_gap - pad).abs() <= 2.5,
                                    "{width} {font:?} {locale} {name}: trailing pad {pad}, \
                                     right gap {right_gap}, volume gap {volume_gap}"
                                );
                                let mut ids = vec![
                                    "player-bar-layout",
                                    "player-left",
                                    "player-center",
                                    "player-right",
                                    "player-cover-frame",
                                    "player-previous",
                                    "player-play-pause",
                                    "player-next",
                                    "player-progress",
                                    "player-volume",
                                    "player-mute",
                                ];
                                for optional in [
                                    "playback-mode-trigger",
                                    "player-stop",
                                    "player-spec-badges",
                                    "player-error",
                                ] {
                                    if window.try_find(optional).is_some() {
                                        ids.push(optional);
                                    }
                                }
                                assert_elements_within_viewport(window, &ids);
                                assert_text_runs_non_overlapping(window);
                                assert!(window.try_find("player-spec-badges").is_none());
                                if (width - 1266.0).abs() < 0.1 && font == UiFontSize::ExtraLarge {
                                    assert!(
                                        (mid - 633.0).abs() <= 1.0,
                                        "ExtraLarge center {mid} left 633"
                                    );
                                }
                                mid
                            })
                            .expect("measure centered bar");
                        centers.push(center_x);
                    }
                    let min = centers.iter().copied().fold(f32::MAX, f32::min);
                    let max = centers.iter().copied().fold(f32::MIN, f32::max);
                    assert!(
                        max - min <= 0.5,
                        "{width} {font:?} {locale}: center drifted {min}..{max} across idle/mp3/flac/error"
                    );
                }
            }
        }
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
    }

    #[gpui_kit::test]
    async fn wide_bar_extreme_spec_badges_degrade_before_overflowing_right_wing(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let (host, window, _view) = open_with_snapshot(
            app,
            runtime,
            size(px(960.), px(90.)),
            extreme_badge_snapshot(),
            cx,
        );
        *host.locale.borrow_mut() = Locale::EnUs;
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let center = window.find("player-center").bounds();
            let right = window.find("player-right").bounds();
            let mid = f32::from(center.origin.x) + f32::from(center.size.width) * 0.5;
            assert!(
                (mid - 480.0).abs() <= 1.0,
                "extreme badges moved the center to {mid}: {center:?}"
            );
            assert!(
                zone_gap_ok(center.right(), right.origin.x),
                "center {center:?} overlaps right {right:?}"
            );
            if let Some(badges) = window.try_find("player-spec-badges") {
                let badges = badges.bounds();
                assert!(
                    badges.origin.x >= right.origin.x - px(0.5)
                        && badges.right() <= right.right() + px(0.5),
                    "extreme badges {badges:?} escaped {right:?}"
                );
            }
            assert_elements_within_viewport(
                window,
                &[
                    "player-left",
                    "player-center",
                    "player-right",
                    "player-play-pause",
                    "player-volume",
                ],
            );
            assert_text_runs_non_overlapping(window);
        })
        .expect("render extreme badges");
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
    }

    #[gpui_kit::test]
    async fn slim_wide_bar_keeps_transport_stable_between_idle_and_long_title(
        cx: &mut TestAppContext,
    ) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let pane = size(px(900.), px(56.));
        let (host, window, view) = open_with_snapshot(
            Arc::clone(&app),
            runtime.clone(),
            pane,
            stopped_snapshot(),
            cx,
        );
        *host.locale.borrow_mut() = Locale::EnUs;
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
        let idle_x = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let left = window.find("player-left").bounds();
                let center = window.find("player-center").bounds();
                let right = window.find("player-right").bounds();
                assert!(zone_gap_ok(left.right(), center.origin.x));
                assert!(zone_gap_ok(center.right(), right.origin.x));
                assert_elements_within_viewport(
                    window,
                    &[
                        "player-left",
                        "player-center",
                        "player-right",
                        "player-play-pause",
                    ],
                );
                assert_text_runs_non_overlapping(window);
                window.find("player-play-pause").bounds().origin.x
            })
            .expect("measure idle slim bar");
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| {
                view.apply_snapshot(
                    fabricated_snapshot(PlayerStatus::Playing, LONG_TITLE),
                    window,
                    cx,
                );
            });
        })
        .expect("play long title");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let playing_x = window.find("player-play-pause").bounds().origin.x;
            assert!(
                (idle_x - playing_x).abs() <= px(1.0),
                "slim transport slid from {idle_x:?} to {playing_x:?}"
            );
            let left = window.find("player-left").bounds();
            let center = window.find("player-center").bounds();
            let right = window.find("player-right").bounds();
            assert!(zone_gap_ok(left.right(), center.origin.x));
            assert!(zone_gap_ok(center.right(), right.origin.x));
            assert_elements_within_viewport(
                window,
                &[
                    "player-left",
                    "player-center",
                    "player-right",
                    "player-play-pause",
                    "player-progress",
                    "player-volume",
                ],
            );
            assert_text_runs_non_overlapping(window);
        })
        .expect("measure playing slim bar");
    }

    const ALL_ROOT_IDS: [&str; 4] = [
        "player-bar-layout",
        "player-square-widget-layout",
        "player-split-card-layout",
        "player-card-layout",
    ];

    fn assert_boxes_do_not_intersect(a: Bounds<Pixels>, b: Bounds<Pixels>, context: &str) {
        let iw = f32::from(a.right().min(b.right()) - a.origin.x.max(b.origin.x));
        let ih = f32::from(a.bottom().min(b.bottom()) - a.origin.y.max(b.origin.y));
        assert!(!(iw > 1.0 && ih > 1.0), "{context}: {a:?} overlaps {b:?}");
    }

    /// Sweeps every point of the 5-archetype 2D phase partition across
    /// `en-US` / `zh-Hans` / RTL `ar` and Default / ExtraLarge rem sizes.
    #[gpui_kit::test]
    async fn five_archetype_matrix_renders_without_overlap_or_clipping(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        cx.update(gpui_kit::init);
        let panes = [
            ("slim", size(px(480.), px(56.))),
            ("wide", size(px(1280.), px(88.))),
            ("banner", size(px(1600.), px(130.))),
            ("split-header", size(px(700.), px(170.))),
            ("split-wide-header", size(px(1100.), px(200.))),
            ("split-bottom", size(px(700.), px(240.))),
            ("split-tall", size(px(760.), px(290.))),
            ("square-small", size(px(210.), px(200.))),
            ("square-medium", size(px(260.), px(260.))),
            ("square-large", size(px(300.), px(300.))),
            ("square-short", size(px(200.), px(150.))),
            ("card", size(px(240.), px(340.))),
            ("card-large", size(px(380.), px(380.))),
        ];
        for (rem, locales) in [
            (
                UiFontSize::Default,
                &[Locale::EnUs, Locale::ZhHans, Locale::Ar][..],
            ),
            (UiFontSize::ExtraLarge, &[Locale::EnUs, Locale::Ar][..]),
        ] {
            for locale in locales {
                apply_player_theme(cx, *locale, rem);
                for (name, pane) in panes {
                    let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
                    let (host, window, _view) =
                        open_with_snapshot(Arc::clone(&app), runtime.clone(), pane, snapshot, cx);
                    *host.locale.borrow_mut() = *locale;
                    let root = expected_root(pane);
                    let plan = layout::solve_layout(pane, px(rem.rem_size_px()));
                    let context = format!("{name} {pane:?} {locale:?} {rem:?}");
                    cx.update_window(window, |_, window, cx| {
                        window.render_frame(cx);
                        window.find(root);
                        for other in ALL_ROOT_IDS {
                            if other != root {
                                assert!(
                                    window.try_find(other).is_none(),
                                    "{context} must render only {root}, found {other}"
                                );
                            }
                        }
                        let mut ids = vec![
                            root,
                            "player-cover-frame",
                            "player-previous",
                            "player-play-pause",
                            "player-next",
                            "player-progress",
                        ];
                        for optional in [
                            "player-volume",
                            "player-volume-trigger",
                            "player-mute",
                            "playback-mode-trigger",
                            "player-stop",
                            "player-square-header",
                            "player-square-deck",
                            "player-split-stage",
                        ] {
                            if window.try_find(optional).is_some() {
                                ids.push(optional);
                            }
                        }
                        assert_elements_within_viewport_ctx(window, &ids, &context);
                        assert_text_runs_non_overlapping(window);

                        let inline = window.try_find("player-volume").is_some();
                        let trigger = window.try_find("player-volume-trigger").is_some();
                        assert!(
                            inline ^ trigger,
                            "{context}: exactly one volume presentation, inline={inline} \
                             trigger={trigger}"
                        );
                        match plan.volume_placement {
                            layout::VolumePlacement::Popover => assert!(
                                trigger,
                                "{context}: popover placement must mount the trigger"
                            ),
                            layout::VolumePlacement::HeaderInline
                            | layout::VolumePlacement::BottomInline => {
                                assert!(inline, "{context}: inline placement must mount the slider")
                            }
                        }
                        if let (Some(info), Some(volume)) = (
                            window.try_find("player-track-info"),
                            window.try_find("player-volume"),
                        ) {
                            assert_boxes_do_not_intersect(
                                info.bounds(),
                                volume.bounds(),
                                &format!("{context} metadata vs inline volume"),
                            );
                        }
                        if let Some(deck) = window.try_find("player-square-deck") {
                            assert!(
                                deck.bounds().size.width <= px(420.) + px(0.5),
                                "{context}: square deck {:?} exceeds its 420px cap",
                                deck.bounds()
                            );
                        }
                        if let Some(stage) = window.try_find("player-split-stage") {
                            let bounds = stage.bounds();
                            assert!(
                                bounds.size.width <= px(760.) + px(0.5),
                                "{context}: split stage {bounds:?} exceeds its 760px cap"
                            );
                            let viewport = window.viewport_size();
                            let mid =
                                f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                            assert!(
                                (mid - f32::from(viewport.width) * 0.5).abs() <= 1.5,
                                "{context}: split stage {bounds:?} is not centered in {viewport:?}"
                            );
                        }
                    })
                    .expect("render matrix cell");
                }
            }
        }
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
    }

    #[gpui_kit::test]
    fn cover_tier_and_player_view_skip_redundant_renders_and_duplicate_decodes(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::ImageSource;
        use gpui_kit::base::test_support::sized_image_source;
        use rv_plugin_api::CoverLoad;
        use std::collections::HashMap;

        assert_eq!(cover::display_cover_max_edge_px(px(44.), 1.0), 128);
        assert_eq!(cover::display_cover_max_edge_px(px(56.), 2.0), 128);
        assert_eq!(cover::display_cover_max_edge_px(px(96.), 2.0), 512);
        assert_eq!(cover::display_cover_max_edge_px(px(250.), 2.0), 512);
        assert_eq!(cover::display_cover_max_edge_px(px(300.), 2.0), 1024);

        struct InstrumentedHost {
            app: Arc<AppService>,
            runtime: Handle,
            events: gpui_kit::Entity<HostEventBus>,
            pane_size: RefCell<Size<Pixels>>,
            display_calls: RefCell<Vec<(i64, u32)>>,
            thumb_calls: RefCell<usize>,
            full_calls: RefCell<usize>,
            preview_calls: RefCell<usize>,
            tier_state: RefCell<HashMap<(i64, u32), CoverLoad>>,
            preview_image: RefCell<Option<Arc<RenderImage>>>,
        }

        impl HostServices for InstrumentedHost {
            fn app(&self, _cx: &App) -> Arc<AppService> {
                Arc::clone(&self.app)
            }
            fn tokio(&self, _cx: &App) -> Handle {
                self.runtime.clone()
            }
            fn locale(&self, _cx: &App) -> Locale {
                Locale::EnUs
            }
            fn theme(&self, _cx: &App) -> MonoTheme {
                MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true)
            }
            fn is_rtl(&self, _cx: &App) -> bool {
                false
            }
            fn pane_size(&self, _tab_id: &str, _window: &Window, _cx: &App) -> Size<Pixels> {
                *self.pane_size.borrow()
            }
            fn cover_thumbnail(
                &self,
                _track_id: i64,
                _cover_hash: Option<&str>,
                _cx: &mut App,
            ) -> Option<Arc<RenderImage>> {
                *self.thumb_calls.borrow_mut() += 1;
                None
            }
            fn cover_full(
                &self,
                _track_id: i64,
                _cover_hash: Option<&str>,
                _cx: &mut App,
            ) -> CoverLoad {
                *self.full_calls.borrow_mut() += 1;
                CoverLoad::Missing
            }
            fn cover_display(
                &self,
                track_id: i64,
                _cover_hash: Option<&str>,
                max_edge_px: u32,
                _cx: &mut App,
            ) -> CoverLoad {
                self.display_calls
                    .borrow_mut()
                    .push((track_id, max_edge_px));
                match self.tier_state.borrow().get(&(track_id, max_edge_px)) {
                    Some(CoverLoad::Ready(img)) => CoverLoad::Ready(Arc::clone(img)),
                    Some(CoverLoad::Loading) => CoverLoad::Loading,
                    Some(CoverLoad::Missing) | None => CoverLoad::Missing,
                }
            }
            fn peek_cover_display(
                &self,
                track_id: i64,
                _cover_hash: Option<&str>,
                max_edge_px: u32,
                _cx: &App,
            ) -> Option<CoverLoad> {
                self.tier_state
                    .borrow()
                    .get(&(track_id, max_edge_px))
                    .map(|state| match state {
                        CoverLoad::Ready(img) => CoverLoad::Ready(Arc::clone(img)),
                        CoverLoad::Loading => CoverLoad::Loading,
                        CoverLoad::Missing => CoverLoad::Missing,
                    })
            }
            fn cached_cover_preview(
                &self,
                _track_id: i64,
                _cover_hash: Option<&str>,
                _max_edge_px: u32,
                _cx: &App,
            ) -> Option<Arc<RenderImage>> {
                *self.preview_calls.borrow_mut() += 1;
                self.preview_image.borrow().clone()
            }
            fn open_cover_lightbox(
                &self,
                _track_id: i64,
                _title: String,
                _subtitle: Option<String>,
                _window: &mut Window,
                _cx: &mut App,
            ) {
            }
            fn events(&self, _cx: &App) -> gpui_kit::Entity<HostEventBus> {
                self.events.clone()
            }
            fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
                Some(1)
            }
            fn worklists(&self, _cx: &App) -> Vec<WorklistSummary> {
                Vec::new()
            }
            fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App) {}

            unused_services! {
                fn note_text_editing(&self, _active: bool, _cx: &mut App);
                fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App);
                fn tab(&self, _tab_id: &str, _cx: &App) -> Option<TabRecord>;
                fn set_tab_state(&self, _tab_id: &str, _state: Value, _cx: &mut App);
                fn set_tab_state_quiet(&self, _tab_id: &str, _state: Value, _cx: &mut App);
                fn set_tab_state_and_title(&self, _tab_id: &str, _state: Value, _title: Option<String>, _cx: &mut App);
                fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App);
                fn drafts_changed(&self, _cx: &mut App);
                fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool;
                fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool;
                fn launch_default(&self, _entry_id: &'static str, _cx: &mut App);
                fn close_tab(&self, _tab_id: &str, _cx: &mut App);
                fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> TabVisibility;
                fn acquire_keep_alive(&self, _tab_id: &str, _kind: KeepAliveKind, _ttl: Duration, _cx: &mut App) -> KeepAliveId;
                fn renew_keep_alive(&self, _id: KeepAliveId, _ttl: Duration, _cx: &mut App) -> bool;
                fn release_keep_alive(&self, _id: KeepAliveId, _cx: &mut App);
                fn register_tab_task(&self, _tab_id: &str, _abort: AbortHandle, _cancel: Option<Box<dyn FnOnce() + Send>>, _keep_alive: Option<KeepAliveId>, _cx: &mut App) -> u64;
                fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App);
                fn selected_track_ids(&self, _cx: &App) -> Arc<[i64]>;
                fn active_track_id(&self, _cx: &App) -> Option<i64>;
                fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String>;
                fn import_paths_to_worklist(&self, _paths: Vec<String>, _worklist_id: Option<i64>, _cx: &mut App);
                fn reload_library(&self, _cx: &mut App);
                fn last_edit_batch_id(&self, _cx: &App) -> Option<i64>;
                fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App);
                fn reload_after_write(&self, _cx: &mut App);
                fn modal_open(&self, _cx: &App) -> bool;
                fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App);
                fn bump_ai_catalog(&self, _cx: &mut App);
                fn native_dialogs_enabled(&self, _cx: &App) -> bool;
                fn player(&self, _cx: &App) -> PlayerSnapshot;
                fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App);
                fn run_plugin_command(&self, _plugin: &'static str, _command: &'static str, _invocation: Invocation, _cx: &mut App);
                fn push_toast(&self, _message: String, _tone: ToastTone, _cx: &mut App);
                fn track_menu_items(&self, _ctx: &MenuContext, _cx: &App) -> Vec<ResolvedTrackMenuItem>;
                fn set_selection(&self, _worklist_id: Option<i64>, _selected_ids: Arc<[i64]>, _active_id: Option<i64>, _cx: &mut App);
                fn search_query(&self, _cx: &App) -> Option<SharedString>;
            }
        }

        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).unwrap(),
        );
        let pane = size(px(340.), px(340.));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        apply_player_theme(cx, Locale::EnUs, UiFontSize::Default);
        let services = cx.update(|cx| {
            let events = cx.new(|_| HostEventBus);
            Rc::new(InstrumentedHost {
                app: Arc::clone(&app),
                runtime: runtime.clone(),
                events,
                pane_size: RefCell::new(pane),
                display_calls: RefCell::new(Vec::new()),
                thumb_calls: RefCell::new(0),
                full_calls: RefCell::new(0),
                preview_calls: RefCell::new(0),
                tier_state: RefCell::new(HashMap::from([((42, 512), CoverLoad::Loading)])),
                preview_image: RefCell::new(None),
            })
        });
        let host = PluginHost::new(services.clone(), None);
        let mut initial = fabricated_snapshot(PlayerStatus::Playing, "Cold Track");
        initial.player_state.track_id = Some(42);
        initial.player_state.has_cover = true;
        initial.player_state.cover_hash = Some("hash-42".into());
        app.playback()
            .set_preview_for_test(initial.player_state.clone(), initial.playing_track.clone());

        let mut view_handle = None;
        let (window, _) =
            rv_ui_kit::test_support::open_test_window(cx, Some(pane), |window, cx| {
                let view = cx.new(|cx| PlayerView::new("tab-player".into(), host, window, cx));
                view_handle = Some(view.clone());
                view
            });
        let view = view_handle.expect("player view");

        // Initial render hits cover_display (Loading) and checks cached_cover_preview without
        // spawning a duplicate cover_thumbnail or cover_full decode.
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        assert_eq!(
            *services.thumb_calls.borrow(),
            0,
            "must not spawn duplicate thumbnail decode"
        );
        assert_eq!(
            *services.full_calls.borrow(),
            0,
            "player block must not request unbounded cover_full"
        );
        assert!(
            services.display_calls.borrow().contains(&(42, 512)),
            "square widget must request the 512 px display tier: {:?}",
            services.display_calls.borrow()
        );
        assert!(*services.preview_calls.borrow() >= 1);

        // Transition display cover Loading -> Ready and emit CoversChanged.
        let img_512 = cx
            .update_window(window, |_, window, cx| {
                let ImageSource::Custom(load) = sized_image_source(512, 512)(&"c512".into()) else {
                    unreachable!("sized_image_source is synchronous");
                };
                load(window, cx).unwrap().unwrap()
            })
            .unwrap();
        services
            .tier_state
            .borrow_mut()
            .insert((42, 512), CoverLoad::Ready(Arc::clone(&img_512)));
        cx.update(|cx| {
            services
                .events
                .update(cx, |_, cx| cx.emit(HostEvent::CoversChanged));
        });
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        let renders_after_ready = cx.read(|cx| view.read(cx).render_count_for_test);
        let calls_after_ready = services.display_calls.borrow().len();
        let view_notifies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let _view_obs = cx.update(|cx| {
            let counter = Arc::clone(&view_notifies);
            cx.observe(&view, move |_, _| {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        });

        // 1) 20 unrelated CoversChanged bursts (e.g., library table scrolling) must NOT notify or
        // re-render PlayerView once settled.
        for _ in 0..20 {
            cx.update(|cx| {
                services
                    .events
                    .update(cx, |_, cx| cx.emit(HostEvent::CoversChanged));
            });
            cx.run_until_parked();
        }
        assert_eq!(
            view_notifies.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "unrelated CoversChanged bursts must not notify PlayerView once settled"
        );
        assert_eq!(
            cx.read(|cx| view.read(cx).render_count_for_test),
            renders_after_ready,
            "unrelated CoversChanged bursts must not re-render PlayerView once settled"
        );
        assert_eq!(
            services.display_calls.borrow().len(),
            calls_after_ready,
            "settled PlayerView must not re-query cover_display"
        );

        // 2) 10 position-only snapshot updates must NOT notify PlayerView (so gpui-fast retains
        // PlayerView while only PlaybackProgressView repaints) and must never re-query cover_display.
        for tick in 1..=10 {
            let mut snap = initial.clone();
            snap.player_state.current_time = f64::from(tick) * 0.25;
            snap.position_sec = f64::from(tick) * 0.25;
            cx.update_window(window, |_, window, cx| {
                view.update(cx, |this, cx| this.apply_snapshot(snap, window, cx));
            })
            .unwrap();
            cx.run_until_parked();
        }
        assert_eq!(
            view_notifies.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "position-only ticks must not notify PlayerView"
        );
        assert_eq!(
            services.display_calls.borrow().len(),
            calls_after_ready,
            "position-only ticks must never trigger extra cover_display lookups"
        );

        // 3) LibraryChanged invalidates local cover cache and triggers a fresh lookup on next render.
        cx.update(|cx| {
            services.events.update(cx, |_, cx| {
                cx.emit(HostEvent::LibraryChanged { revision: 2 })
            });
        });
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        assert!(
            services.display_calls.borrow().len() > calls_after_ready,
            "LibraryChanged must invalidate PlayerCoverCache"
        );
    }

    #[gpui_kit::test]
    async fn inline_volume_slider_keeps_dragging_after_first_change_event(cx: &mut TestAppContext) {
        let (dir, runtime) = init_runtime(cx);
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path()))
                .expect("open app service"),
        );
        let snapshot = fabricated_snapshot(PlayerStatus::Paused, LONG_TITLE);
        let (_host, window, view, _harness, _pane) = open_docked_player_window(
            Arc::clone(&app),
            runtime.clone(),
            size(px(800.), px(400.)),
            size(px(640.), px(84.)),
            cx,
        );
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.apply_snapshot(snapshot, window, cx));
        })
        .expect("apply fabricated snapshot");
        cx.run_until_parked();

        let track_bounds = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let bounds = window
                    .within("player-volume")
                    .find("slider-bar-container")
                    .bounds();
                let start =
                    gpui_kit::point(bounds.left() + bounds.size.width * 0.2, bounds.center().y);
                window.dispatch_event(
                    MouseDownEvent {
                        button: MouseButton::Left,
                        position: start,
                        modifiers: window.modifiers(),
                        click_count: 1,
                        first_mouse: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                bounds
            })
            .expect("press inline volume at 20%");
        cx.run_until_parked();
        assert!(
            cx.read(|cx| view.read(cx).volume_dragging),
            "pressing inline volume sets volume_dragging"
        );

        // Render with `volume_dragging == true` so any unstable wrapper remount triggers now.
        let drag_end = gpui_kit::point(
            track_bounds.left() + track_bounds.size.width * 0.75,
            track_bounds.bottom() + px(40.),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.dispatch_event(
                MouseMoveEvent {
                    position: drag_end,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: window.modifiers(),
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("drag inline volume continuously");
        cx.run_until_parked();

        let mid_vol = cx.read(|cx| view.read(cx).volume.read(cx).value().end());
        assert!(
            mid_vol >= 65.0,
            "inline volume drag must keep tracking past 20% after first Change (got {mid_vol})"
        );
        assert!(
            cx.read(|cx| view.read(cx).volume_dragging),
            "drag remains active until MouseUp"
        );

        cx.update_window(window, |_, window, cx| {
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: drag_end,
                    modifiers: window.modifiers(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("release inline volume drag");
        cx.run_until_parked();

        assert!(
            !cx.read(|cx| view.read(cx).volume_dragging),
            "releasing inline volume clears volume_dragging"
        );
        assert!(
            cx.read(|cx| view.read(cx).volume.read(cx).value().end()) >= 65.0,
            "released volume preserves dragged value"
        );
    }
}
