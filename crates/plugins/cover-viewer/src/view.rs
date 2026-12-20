use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, FocusHandle, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, PinchEvent, Pixels, Point, Render, ScrollEvent, SharedString, Size,
    Subscription, UniformListScrollHandle, Window, div, img, px,
};
use rv_app::PlayerStatus;
use rv_components::{MonoMenu, MonoPopupMenuItem, SplitPane, cover_placeholder};
use rv_core::{TrackIdsParams, TrackRow};
use rv_db::TrackQueryOptions;
use rv_plugin_api::{
    CoverLoad, HostEvent, Invocation, NowPlaying, PlayerSnapshot, PluginHost, encode_state,
    tasks::spawn_blocking,
};
use rv_ui_kit::image_zoom::{
    DISCRETE_ZOOM_SMOOTH_TAU_SECS, DOUBLE_CLICK_ZOOM, MAX_ZOOM, MIN_ZOOM,
    PRECISE_ZOOM_SMOOTH_TAU_SECS, ZoomSmoother, anchor_zoom, anchor_zoom_in_viewport, clamp_pan,
    clamp_viewport_pan, fitted_image_box, scroll_zoom_factor,
};
use rv_ui_kit::motion::should_animate;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::{LiveCoverState, TrackCoverState, gallery, gallery_title};

const PLACEHOLDER_SIDE: Pixels = px(rv_core::SPACE_32 * 4.);
/// Debounce delay before flushing continuous wheel/pinch zoom state to workspace persistence.
const ZOOM_PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);

pub(super) struct CoverTrack {
    pub(super) id: i64,
    pub(super) has_cover: bool,
    pub(super) hash: Option<String>,
    title: Option<String>,
}

impl CoverTrack {
    fn from_row(row: TrackRow) -> Self {
        Self {
            id: row.id,
            has_cover: row.has_cover,
            hash: row.cover_hash,
            title: row.title,
        }
    }

    fn playing(track: &NowPlaying) -> Self {
        Self {
            id: track.track_id,
            has_cover: track.has_cover,
            hash: track.cover_hash.clone(),
            title: Some(track.title.clone()),
        }
    }

    pub(super) fn title(&self, host: &PluginHost, cx: &App) -> String {
        self.title
            .as_deref()
            .filter(|title| !title.is_empty())
            .map_or_else(|| host.t("coverViewer.untitled", cx), str::to_owned)
    }
}

struct PanDrag {
    origin: Point<Pixels>,
    pan: (f32, f32),
}

enum CoverSubject {
    Live {
        followed_track: Option<i64>,
    },
    Track {
        track_ids: Vec<i64>,
        expanded: Option<i64>,
    },
}

/// Mounted cover viewer pane for either `"cover-viewer.live"` or `"cover-viewer.track"`.
pub struct CoverViewerView {
    tab_id: SharedString,
    id: SharedString,
    host: PluginHost,
    subject: CoverSubject,
    zoom: f32,
    pan: (f32, f32),
    smoother: ZoomSmoother,
    smooth_armed: bool,
    tracks: Option<Rc<[CoverTrack]>>,
    full: CoverLoad,
    load_revision: u64,
    last_title: Option<String>,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    gallery_scroll: UniformListScrollHandle,
    gallery_pending_covers: Rc<Cell<bool>>,
    persist_seq: u64,
    drag: Option<PanDrag>,
    context_menu: Option<(Point<Pixels>, u64)>,
    context_menu_seq: u64,
    _events: Subscription,
}

rv_core::impl_debug_non_exhaustive!(CoverViewerView, tab_id, zoom, pan);

impl CoverViewerView {
    pub(super) fn live(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: LiveCoverState = host.state(cx);
        let player = host.services().player(cx);
        let tracks = Self::player_tracks(&player);
        Self::new_with_subject(
            tab_id,
            host,
            CoverSubject::Live {
                followed_track: player.track_id(),
            },
            state.zoom,
            state.pan,
            tracks,
            None,
            cx,
        )
    }

    pub(super) fn track(tab_id: SharedString, host: PluginHost, cx: &mut Context<Self>) -> Self {
        let state: TrackCoverState = host.state(cx);
        let last_title = host
            .services()
            .tab(&tab_id, cx)
            .and_then(|record| record.title);
        Self::new_with_subject(
            tab_id,
            host,
            CoverSubject::Track {
                track_ids: state.track_ids,
                expanded: None,
            },
            state.zoom,
            state.pan,
            None,
            last_title,
            cx,
        )
    }

    fn new_with_subject(
        tab_id: SharedString,
        host: PluginHost,
        subject: CoverSubject,
        zoom: f32,
        pan: (f32, f32),
        tracks: Option<Rc<[CoverTrack]>>,
        last_title: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| match event {
            HostEvent::PlayerChanged(player)
                if matches!(view.subject, CoverSubject::Live { .. }) =>
            {
                view.follow(player, cx);
            }
            HostEvent::LibraryChanged { .. } => view.load_tracks(cx),
            HostEvent::CoversChanged => {
                let mut should_notify = false;
                if view.has_gallery_strip() && view.gallery_pending_covers.replace(false) {
                    should_notify = true;
                }
                if !matches!(view.full, CoverLoad::Ready(_)) {
                    if matches!(view.full, CoverLoad::Missing) {
                        view.full = CoverLoad::Loading;
                    }
                    should_notify = true;
                }
                if should_notify {
                    cx.notify();
                }
            }
            _ => {}
        });
        let mut view = Self {
            id: format!("cover-viewer-{tab_id}").into(),
            tab_id,
            host,
            subject,
            zoom,
            pan,
            smoother: ZoomSmoother::new(zoom, pan.0, pan.1),
            smooth_armed: false,
            tracks,
            full: CoverLoad::Loading,
            load_revision: 0,
            last_title,
            focus: cx.focus_handle(),
            bounds: Rc::default(),
            gallery_scroll: UniformListScrollHandle::new(),
            gallery_pending_covers: Rc::new(Cell::new(false)),
            persist_seq: 0,
            drag: None,
            context_menu: None,
            context_menu_seq: 0,
            _events: subscription,
        };
        view.load_tracks(cx);
        view
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn live_state_snapshot(&self) -> Option<LiveCoverState> {
        matches!(self.subject, CoverSubject::Live { .. }).then_some(LiveCoverState {
            zoom: self.zoom,
            pan: self.pan,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn track_state_snapshot(&self) -> Option<TrackCoverState> {
        match &self.subject {
            CoverSubject::Track { track_ids, .. } => Some(TrackCoverState {
                track_ids: track_ids.clone(),
                zoom: self.zoom,
                pan: self.pan,
            }),
            CoverSubject::Live { .. } => None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn pan(&self) -> (f32, f32) {
        self.pan
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn gallery_scroll_offset(&self) -> Point<Pixels> {
        self.gallery_scroll.0.borrow().base_handle.offset()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn context_menu_open(&self) -> bool {
        self.context_menu.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn actual_size_zoom_for_test(&self) -> Option<f32> {
        self.actual_size_zoom()
    }

    fn has_gallery_strip(&self) -> bool {
        matches!(
            &self.subject,
            CoverSubject::Track { track_ids, .. } if track_ids.len() > 1
        )
    }

    fn active_track_id(&self) -> Option<i64> {
        let expanded = match &self.subject {
            CoverSubject::Track { expanded, .. } => *expanded,
            CoverSubject::Live { .. } => None,
        };
        self.tracks.as_deref().and_then(|tracks| match expanded {
            Some(id) => tracks.iter().find(|track| track.id == id).map(|t| t.id),
            None => tracks.first().map(|t| t.id),
        })
    }

    fn persist_state_quiet(&self, cx: &mut App) {
        let state = match &self.subject {
            CoverSubject::Live { .. } => encode_state(&LiveCoverState {
                zoom: self.zoom,
                pan: self.pan,
            }),
            CoverSubject::Track { track_ids, .. } => encode_state(&TrackCoverState {
                track_ids: track_ids.clone(),
                zoom: self.zoom,
                pan: self.pan,
            }),
        };
        self.host
            .services()
            .set_tab_state_quiet(&self.tab_id, state, cx);
    }

    fn persist_state(&mut self, cx: &mut App) {
        self.persist_seq = self.persist_seq.wrapping_add(1);
        match &self.subject {
            CoverSubject::Live { .. } => {
                self.host.set_state(
                    &LiveCoverState {
                        zoom: self.zoom,
                        pan: self.pan,
                    },
                    cx,
                );
            }
            CoverSubject::Track { track_ids, .. } => {
                // Track cover tool windows are session-ephemeral and never persisted to workspace
                // settings, so a quiet update keeps tab state synced without re-rendering the
                // main workbench.
                self.host.services().set_tab_state_quiet(
                    &self.tab_id,
                    encode_state(&TrackCoverState {
                        track_ids: track_ids.clone(),
                        zoom: self.zoom,
                        pan: self.pan,
                    }),
                    cx,
                );
            }
        }
    }

    fn persist_state_debounced(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.subject, CoverSubject::Live { .. }) {
            self.persist_state_quiet(cx);
            return;
        }
        // Leave `tab.state` untouched until the debounce settles so `host.set_state` sees the
        // change once and schedules a single workspace persist instead of storming at 60-120 Hz.
        self.persist_seq = self.persist_seq.wrapping_add(1);
        let seq = self.persist_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ZOOM_PERSIST_DEBOUNCE).await;
            let _ = this.update(cx, |view, cx| {
                if view.persist_seq == seq {
                    view.persist_state(cx);
                }
            });
        })
        .detach();
    }

    fn player_tracks(player: &PlayerSnapshot) -> Option<Rc<[CoverTrack]>> {
        let playing = player.track.as_ref();
        if player.status == PlayerStatus::Loading
            && playing.is_some_and(|track| track.title.is_empty() && !track.has_cover)
        {
            return None;
        }
        Some(playing.into_iter().map(CoverTrack::playing).collect())
    }

    fn follow(&mut self, player: &PlayerSnapshot, cx: &mut Context<Self>) {
        let track_id = player.track_id();
        let CoverSubject::Live { followed_track } = &mut self.subject else {
            return;
        };
        if *followed_track == track_id {
            let Some(tracks) = Self::player_tracks(player) else {
                return;
            };
            let changed = match (
                player.track.as_ref(),
                self.tracks.as_deref().and_then(|tracks| tracks.first()),
            ) {
                (Some(next), Some(current)) => {
                    current.has_cover != next.has_cover || current.hash != next.cover_hash
                }
                (Some(_), None) | (None, Some(_)) => true,
                (None, None) => false,
            };
            if changed {
                self.load_revision = self.load_revision.wrapping_add(1);
                self.tracks = Some(tracks);
                self.full = CoverLoad::Loading;
                cx.notify();
            }
            return;
        }
        *followed_track = track_id;
        self.context_menu = None;
        self.tracks = Self::player_tracks(player);
        self.full = CoverLoad::Loading;
        self.reset_transform(cx);
        self.load_tracks(cx);
        cx.notify();
    }

    fn load_tracks(&mut self, cx: &mut Context<Self>) {
        self.load_revision = self.load_revision.wrapping_add(1);
        let revision = self.load_revision;
        let ids = match &self.subject {
            CoverSubject::Live { followed_track } => {
                let Some(id) = *followed_track else {
                    return;
                };
                vec![id]
            }
            CoverSubject::Track { track_ids, .. } => track_ids.clone(),
        };
        let app = self.host.services().app(cx);
        let params = TrackIdsParams { ids };
        spawn_blocking(
            &self.host,
            cx,
            move || {
                app.get_tracks_with_options(&params, TrackQueryOptions::table())
                    .inspect_err(|error| {
                        tracing::warn!(?error, "could not load cover viewer tracks")
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .map(|track| CoverTrack::from_row(track.row))
                    .collect::<Vec<_>>()
            },
            move |view, tracks, cx| {
                if view.load_revision == revision {
                    view.tracks = Some(tracks.into());
                    view.full = CoverLoad::Loading;
                    cx.notify();
                }
            },
        );
    }

    fn sync_title(&mut self, cx: &mut Context<Self>) {
        let CoverSubject::Track { track_ids, .. } = &self.subject else {
            return;
        };
        let title = if track_ids.len() > 1 {
            gallery_title(&self.host, track_ids.len(), cx)
        } else if let Some(tracks) = &self.tracks {
            tracks.first().map_or_else(
                || self.host.t("coverViewer.untitled", cx),
                |track| track.title(&self.host, cx),
            )
        } else {
            return;
        };
        if self.last_title.as_ref() != Some(&title) {
            self.last_title = Some(title.clone());
            let host = self.host.clone();
            cx.defer(move |cx| host.set_title(Some(title), cx));
        }
    }

    pub(super) fn expand(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.active_track_id();
        let CoverSubject::Track { expanded, .. } = &mut self.subject else {
            return;
        };
        *expanded = Some(id);
        self.context_menu = None;
        if prev != Some(id) {
            self.full = CoverLoad::Loading;
            self.reset_transform(cx);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn reset_transform(&mut self, cx: &mut Context<Self>) {
        // During a drag, the starting pan is the last value saved to the tab.
        let saved_pan = self.drag.take().map_or(self.pan, |drag| drag.pan);
        self.pan = (0., 0.);
        self.smoother.snap(1., 0., 0.);
        self.smooth_armed = false;
        if self.zoom != 1. || self.pan != saved_pan {
            self.zoom = 1.;
            self.persist_state(cx);
        }
    }

    fn actual_size_zoom(&self) -> Option<f32> {
        let CoverLoad::Ready(image) = &self.full else {
            return None;
        };
        let bounds = self.bounds.get();
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return Some(1.0);
        }
        let source = image.size(0);
        Some(compute_actual_size_zoom(
            source.width.0.max(1) as f32,
            source.height.0.max(1) as f32,
            bounds.size.width.as_f32(),
            bounds.size.height.as_f32(),
        ))
    }

    fn fit_to_window(&mut self, animate: bool, cx: &mut Context<Self>) {
        self.drag = None;
        let tau = animate.then_some(DISCRETE_ZOOM_SMOOTH_TAU_SECS);
        if !self.zoom_to(1.0, None, tau, true, cx) && self.pan != (0.0, 0.0) {
            self.pan = (0.0, 0.0);
            self.smoother.snap(1.0, 0.0, 0.0);
            self.smooth_armed = false;
            self.persist_state(cx);
            cx.notify();
        }
    }

    fn zoom_to_actual_size(&mut self, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let Some(target) = self.actual_size_zoom() else {
            return;
        };
        self.drag = None;
        self.zoom_to(
            target,
            anchor,
            Some(DISCRETE_ZOOM_SMOOTH_TAU_SECS),
            true,
            cx,
        );
    }

    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drag = None;
        self.focus.focus(window, cx);
        self.context_menu_seq = self.context_menu_seq.wrapping_add(1);
        self.context_menu = Some((position, self.context_menu_seq));
        cx.notify();
    }

    fn render_context_menu(
        &self,
        position: Point<Pixels>,
        session: u64,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ready = matches!(self.full, CoverLoad::Ready(_));
        let fit_view = cx.weak_entity();
        let actual_view = cx.weak_entity();
        let dismiss_view = cx.weak_entity();

        let mut menu = MonoMenu::new(format!("{}-context-menu-surface", self.id), theme)
            .context_popup(format!("{}-context-menu", self.id), position)
            .session(session)
            .on_dismiss(move |_, cx| {
                let _ = dismiss_view.update(cx, |view, cx| {
                    if view.context_menu.is_some_and(|(_, s)| s == session) {
                        view.context_menu = None;
                        cx.notify();
                    }
                });
            })
            .item(
                MonoPopupMenuItem::new(
                    format!("{}-menu-fit", self.id),
                    self.host.t("coverViewer.menu.fitWindow", cx),
                    theme,
                )
                .disabled(!ready)
                .on_click(move |_, _, cx| {
                    let _ = fit_view.update(cx, |view, cx| {
                        view.context_menu = None;
                        view.fit_to_window(true, cx);
                    });
                }),
            )
            .item(
                MonoPopupMenuItem::new(
                    format!("{}-menu-actual-size", self.id),
                    self.host.t("coverViewer.menu.actualSize", cx),
                    theme,
                )
                .disabled(!ready)
                .on_click(move |_, _, cx| {
                    let _ = actual_view.update(cx, |view, cx| {
                        view.context_menu = None;
                        view.zoom_to_actual_size(None, cx);
                    });
                }),
            );

        if let CoverSubject::Live { followed_track } = self.subject {
            let has_cover = ready
                || self
                    .tracks
                    .as_deref()
                    .and_then(|tracks| tracks.first())
                    .is_some_and(|track| track.has_cover);
            let track_to_open = followed_track.filter(|_| has_cover);
            let open_view = cx.weak_entity();
            menu = menu.separator().item(
                MonoPopupMenuItem::new(
                    format!("{}-menu-open-window", self.id),
                    self.host.t("coverViewer.menu.openInWindow", cx),
                    theme,
                )
                .disabled(track_to_open.is_none())
                .on_click(move |_, _, cx| {
                    let _ = open_view.update(cx, |view, cx| {
                        view.context_menu = None;
                        if let Some(track_id) = track_to_open {
                            view.host.services().run_plugin_command(
                                crate::TRACK_ID,
                                "view",
                                Invocation {
                                    track_ids: vec![track_id],
                                    worklist_id: None,
                                    arg: None,
                                },
                                cx,
                            );
                        }
                        cx.notify();
                    });
                }),
            );
        }

        menu.into_any_element()
    }

    fn zoom_to(
        &mut self,
        target: f32,
        anchor: Option<Point<Pixels>>,
        smooth_tau: Option<f32>,
        persist_immediately: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let (x, y) = self.pan;
        let bounds = self.bounds.get();
        let (zoom, x, y) = match (anchor, &self.full) {
            (Some(pos), CoverLoad::Ready(image))
                if bounds.size.width > px(0.) && bounds.size.height > px(0.) =>
            {
                let source = image.size(0);
                anchor_zoom_in_viewport(
                    self.zoom,
                    x,
                    y,
                    target,
                    (pos.x - bounds.origin.x).as_f32(),
                    (pos.y - bounds.origin.y).as_f32(),
                    source.width.0.max(1) as f32,
                    source.height.0.max(1) as f32,
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                )
            }
            _ => {
                let (next_zoom, raw_x, raw_y) =
                    anchor_zoom(self.zoom, x, y, target, 0., 0., 0., 0., true);
                if let CoverLoad::Ready(image) = &self.full
                    && bounds.size.width > px(0.)
                    && bounds.size.height > px(0.)
                {
                    let source = image.size(0);
                    let (w, h) = fitted_image_box(
                        source.width.0.max(1) as f32,
                        source.height.0.max(1) as f32,
                        bounds.size.width.as_f32(),
                        bounds.size.height.as_f32(),
                        next_zoom,
                    );
                    let (cx_pan, cy_pan) = clamp_viewport_pan(
                        raw_x,
                        raw_y,
                        w,
                        h,
                        bounds.size.width.as_f32(),
                        bounds.size.height.as_f32(),
                    );
                    (next_zoom, cx_pan, cy_pan)
                } else {
                    (next_zoom, raw_x, raw_y)
                }
            }
        };
        let changed = (zoom - self.zoom).abs() > f32::EPSILON
            || (x - self.pan.0).abs() > f32::EPSILON
            || (y - self.pan.1).abs() > f32::EPSILON;
        if !changed {
            return false;
        }
        self.zoom = zoom;
        self.pan = (x, y);
        if let Some(tau) = smooth_tau
            && should_animate(cx)
        {
            self.smoother.arm(tau, cx.background_executor().now());
            self.smooth_armed = true;
        } else {
            self.smoother.snap(zoom, x, y);
            self.smooth_armed = false;
        }
        if persist_immediately {
            self.persist_state(cx);
        } else {
            self.persist_state_debounced(cx);
        }
        cx.notify();
        true
    }

    fn clamp_drag_pan(&self, pan_x: f32, pan_y: f32) -> (f32, f32) {
        let viewport = self.bounds.get().size;
        let CoverLoad::Ready(image) = &self.full else {
            return (pan_x, pan_y);
        };
        let source = image.size(0);
        let (image_w, image_h) = fitted_image_box(
            source.width.0 as f32,
            source.height.0 as f32,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            self.zoom,
        );
        clamp_pan(
            pan_x,
            pan_y,
            image_w,
            image_h,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
        )
    }

    fn stop_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            if self.pan != drag.pan {
                self.persist_state(cx);
            }
            cx.notify();
        }
    }

    fn artwork(
        &mut self,
        viewport: Size<Pixels>,
        theme: MonoTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = match &self.subject {
            CoverSubject::Track { expanded, .. } => *expanded,
            CoverSubject::Live { .. } => None,
        };
        let current = self.tracks.as_deref().and_then(|tracks| match expanded {
            Some(id) => tracks.iter().find(|track| track.id == id),
            None => tracks.first(),
        });
        if matches!(self.full, CoverLoad::Loading)
            && let Some(track) = current.filter(|track| track.has_cover)
        {
            self.full = self
                .host
                .services()
                .cover_full(track.id, track.hash.as_deref(), cx);
        }
        let CoverLoad::Ready(image) = &self.full else {
            let loading = self.tracks.is_none()
                || (matches!(self.full, CoverLoad::Loading)
                    && current.is_some_and(|track| track.has_cover));
            let (key, icon) = if loading {
                ("coverViewer.loading", IconName::Image)
            } else {
                ("coverViewer.empty", IconName::ImageOff)
            };
            let side = viewport
                .width
                .min(viewport.height)
                .min(PLACEHOLDER_SIDE)
                .as_f32();
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id(format!("{}-placeholder", self.id))
                        .test_support()
                        .child(cover_placeholder(
                            side,
                            icon,
                            Some(self.host.t(key, cx)),
                            theme,
                        )),
                )
                .into_any_element();
        };
        let source = image.size(0);
        let source_w = source.width.0.max(1) as f32;
        let source_h = source.height.0.max(1) as f32;
        let (render_zoom, x, y) = if self.smooth_armed && should_animate(cx) {
            let (rz, rx, ry, animating) = self.smoother.step(
                self.zoom,
                self.pan.0,
                self.pan.1,
                source_w,
                source_h,
                viewport.width.as_f32(),
                viewport.height.as_f32(),
                cx.background_executor().now(),
            );
            if animating {
                window.request_animation_frame();
            } else {
                self.smooth_armed = false;
            }
            (rz, rx, ry)
        } else {
            self.smoother.snap(self.zoom, self.pan.0, self.pan.1);
            self.smooth_armed = false;
            (self.zoom, self.pan.0, self.pan.1)
        };
        let (width, height) = fitted_image_box(
            source_w,
            source_h,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            render_zoom,
        );
        let art = div()
            .id(format!("{}-image", self.id))
            .test_support()
            .role(gpui_kit::Role::Image)
            .when_some(
                current.map(|track| track.title(&self.host, cx)),
                |art, title| art.aria_label(title),
            )
            .absolute()
            .left((viewport.width - px(width)) / 2. + px(x))
            .top((viewport.height - px(height)) / 2. + px(y))
            .w(px(width))
            .h(px(height))
            .rounded(metrics::RADIUS_MD)
            // Clip corners directly on the sprite to avoid `FastRoundedClip` during 120 Hz zoom/pan.
            .child(
                img(image.clone())
                    .size_full()
                    .rounded(metrics::RADIUS_MD)
                    .object_fit(ObjectFit::Fill),
            );
        self.artwork_stage(cx).child(art).into_any_element()
    }

    fn artwork_stage(&self, cx: &mut Context<Self>) -> gpui_kit::Stateful<Div> {
        div()
            .id("artwork-stage")
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor_grab()
            .when(self.drag.is_some(), |stage| stage.cursor_grabbing())
            .on_scroll(cx.listener(|view, event: &ScrollEvent, window, cx| {
                let line_height = metrics::LINE_HEIGHT_READING.to_pixels(window.rem_size());
                let modified = event.modifiers.control || event.modifiers.platform;
                let factor = scroll_zoom_factor(event.delta, line_height, modified);
                if (factor - 1.0).abs() < f32::EPSILON {
                    return;
                }
                let smooth_tau = if event.delta.precise() {
                    Some(PRECISE_ZOOM_SMOOTH_TAU_SECS)
                } else {
                    Some(DISCRETE_ZOOM_SMOOTH_TAU_SECS)
                };
                view.drag = None;
                if view.zoom_to(
                    view.zoom * factor,
                    Some(event.position),
                    smooth_tau,
                    false,
                    cx,
                ) {
                    cx.stop_propagation();
                }
            }))
            .on_pinch(cx.listener(|view, event: &PinchEvent, _, cx| {
                let factor = 1.0 + event.delta;
                if factor <= 0.0 || (factor - 1.0).abs() < f32::EPSILON {
                    return;
                }
                view.drag = None;
                if view.zoom_to(view.zoom * factor, Some(event.position), None, false, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    if event.click_count >= 2 {
                        view.drag = None;
                        if (view.zoom - 1.0).abs() > 0.01
                            || view.pan.0.abs() > 0.5
                            || view.pan.1.abs() > 0.5
                        {
                            view.fit_to_window(true, cx);
                        } else {
                            let target = view
                                .actual_size_zoom()
                                .filter(|&z| (z - 1.0).abs() > 0.05 && z > 1.0)
                                .unwrap_or(DOUBLE_CLICK_ZOOM);
                            view.zoom_to(
                                target,
                                Some(event.position),
                                Some(DISCRETE_ZOOM_SMOOTH_TAU_SECS),
                                true,
                                cx,
                            );
                        }
                    } else {
                        view.smoother.snap(view.zoom, view.pan.0, view.pan.1);
                        view.smooth_armed = false;
                        view.drag = Some(PanDrag {
                            origin: event.position,
                            pan: view.pan,
                        });
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if let Some(drag) = &view.drag {
                    let delta = event.position - drag.origin;
                    let next = view.clamp_drag_pan(
                        drag.pan.0 + delta.x.as_f32(),
                        drag.pan.1 + delta.y.as_f32(),
                    );
                    if next != view.pan {
                        view.pan = next;
                        view.smoother.snap(view.zoom, next.0, next.1);
                        view.smooth_armed = false;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| view.stop_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| view.stop_drag(cx)),
            )
    }
}

impl Render for CoverViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_title(cx);
        let theme = self.host.services().theme(cx);
        let is_split = self.has_gallery_strip()
            && self
                .tracks
                .as_deref()
                .is_some_and(|tracks| !tracks.is_empty());
        let viewport = self.bounds.get().size;
        let stage_viewport = if viewport == Size::default() {
            let pane = self.host.services().pane_size(&self.tab_id, window, cx);
            if is_split {
                Size {
                    width: (pane.width - gallery::STRIP_WIDTH).max(px(0.)),
                    height: pane.height,
                }
            } else {
                pane
            }
        } else {
            viewport
        };

        let artwork_el = self.artwork(stage_viewport, theme, window, cx);
        let bounds = self.bounds.clone();
        let view = cx.weak_entity();
        let canvas_stage = div()
            .id(format!("{}-stage", self.id))
            .test_support()
            .relative()
            .size_full()
            .min_w(px(0.))
            .bg(theme.brand_tile_bg)
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.open_context_menu(event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_prepaint(move |actual, window, cx| {
                let previous = bounds.replace(actual);
                if previous.size != actual.size {
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .child(artwork_el);

        let body: AnyElement = if is_split {
            let tracks = self.tracks.clone().expect("checked non-empty above");
            let active_id = self.active_track_id();
            let strip = div()
                .id(format!("{}-gallery-strip", self.id))
                .test_support()
                .size_full()
                .bg(theme.bg_subtle)
                .child(gallery::gallery_strip(
                    self.id.clone(),
                    tracks,
                    active_id,
                    &self.gallery_scroll,
                    Rc::clone(&self.gallery_pending_covers),
                    self.host.clone(),
                    cx.weak_entity(),
                ));
            SplitPane::new(SharedString::from(format!("{}-split", self.id)), theme)
                .secondary_size(gallery::STRIP_WIDTH)
                .resizable(false)
                .primary(canvas_stage)
                .secondary(strip)
                .into_any_element()
        } else {
            canvas_stage.into_any_element()
        };

        let context_menu = self
            .context_menu
            .map(|(position, session)| self.render_context_menu(position, session, theme, cx));
        div()
            .id(self.id.clone())
            .test_support()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme.bg)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    if view.context_menu.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    if (view.zoom - 1.0).abs() > f32::EPSILON
                        || view.pan.0.abs() > f32::EPSILON
                        || view.pan.1.abs() > f32::EPSILON
                    {
                        view.reset_transform(cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    if let CoverSubject::Track { expanded, .. } = &mut view.subject
                        && expanded.take().is_some()
                    {
                        view.full = CoverLoad::Loading;
                        view.reset_transform(cx);
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                }
                if !matches!(view.full, CoverLoad::Ready(_))
                    || event.keystroke.modifiers.platform
                    || event.keystroke.modifiers.control
                    || event.keystroke.modifiers.alt
                {
                    return;
                }
                match key {
                    "+" | "=" => {
                        view.drag = None;
                        view.zoom_to(
                            view.zoom * 1.25,
                            None,
                            Some(DISCRETE_ZOOM_SMOOTH_TAU_SECS),
                            true,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                    "-" | "_" => {
                        view.drag = None;
                        view.zoom_to(
                            view.zoom * 0.8,
                            None,
                            Some(DISCRETE_ZOOM_SMOOTH_TAU_SECS),
                            true,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                    "0" => {
                        view.reset_transform(cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(body)
            .children(context_menu)
    }
}

fn compute_actual_size_zoom(source_w: f32, source_h: f32, viewport_w: f32, viewport_h: f32) -> f32 {
    let (fit_w, _) = fitted_image_box(source_w, source_h, viewport_w, viewport_h, 1.0);
    (source_w.max(1.0) / fit_w.max(1.0)).clamp(MIN_ZOOM, MAX_ZOOM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actual_size_zoom_restores_exact_one_to_one_pixel_dimensions() {
        // High-res 1200x1200 cover inside a 400x400 pane: 1:1 zoom expands rendered box to 1200x1200.
        let zoom_hi = compute_actual_size_zoom(1200.0, 1200.0, 400.0, 400.0);
        assert!(zoom_hi > 1.0);
        let (w_hi, h_hi) = fitted_image_box(1200.0, 1200.0, 400.0, 400.0, zoom_hi);
        assert!((w_hi - 1200.0).abs() < 0.05);
        assert!((h_hi - 1200.0).abs() < 0.05);

        // Small 100x100 cover inside a 600x600 pane: 1:1 zoom shrinks upscaled fit back to 100x100.
        let zoom_lo = compute_actual_size_zoom(100.0, 100.0, 600.0, 600.0);
        assert!((zoom_lo - 0.4).abs() < 0.001);
        let (w_lo, h_lo) = fitted_image_box(100.0, 100.0, 600.0, 600.0, zoom_lo);
        assert!((w_lo - 100.0).abs() < 0.05);
        assert!((h_lo - 100.0).abs() < 0.05);
    }
}
