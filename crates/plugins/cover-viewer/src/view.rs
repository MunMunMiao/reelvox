use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt, TestSupportExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, FocusHandle, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, Render, ScrollEvent, SharedString, Size,
    Subscription, Window, div, img, px,
};
use rv_app::PlayerStatus;
use rv_core::{TrackIdsParams, TrackRow};
use rv_db::TrackQueryOptions;
use rv_plugin_api::{
    CoverLoad, HostEvent, NowPlaying, PlayerSnapshot, PluginHost, tasks::spawn_blocking,
};
use rv_ui_kit::components::cover_placeholder;
use rv_ui_kit::image_zoom::{DOUBLE_CLICK_ZOOM, anchor_zoom, fitted_image_box, wheel_zoom_factor};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::{LiveCoverState, TrackCoverState, gallery, gallery_title};

const PLACEHOLDER_SIDE: Pixels = px(rv_core::SPACE_32 * 4.);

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
    tracks: Option<Rc<[CoverTrack]>>,
    full: CoverLoad,
    load_revision: u64,
    last_title: Option<String>,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<PanDrag>,
    _events: Subscription,
}

impl std::fmt::Debug for CoverViewerView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CoverViewerView")
            .field("tab_id", &self.tab_id)
            .field("zoom", &self.zoom)
            .field("pan", &self.pan)
            .finish_non_exhaustive()
    }
}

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
                if matches!(view.full, CoverLoad::Missing) {
                    view.full = CoverLoad::Loading;
                }
                cx.notify();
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
            tracks,
            full: CoverLoad::Loading,
            load_revision: 0,
            last_title,
            focus: cx.focus_handle(),
            bounds: Rc::default(),
            drag: None,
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
    pub fn expanded_track_id(&self) -> Option<i64> {
        match &self.subject {
            CoverSubject::Track { expanded, .. } => *expanded,
            CoverSubject::Live { .. } => None,
        }
    }

    fn persist_state(&self, cx: &mut App) {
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
                self.host.set_state(
                    &TrackCoverState {
                        track_ids: track_ids.clone(),
                        zoom: self.zoom,
                        pan: self.pan,
                    },
                    cx,
                );
            }
        }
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
                self.tracks = Some(tracks);
                self.full = CoverLoad::Loading;
                cx.notify();
            }
            return;
        }
        *followed_track = track_id;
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
        let CoverSubject::Track { expanded, .. } = &mut self.subject else {
            return;
        };
        *expanded = Some(id);
        self.full = CoverLoad::Loading;
        self.reset_transform(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn reset_transform(&mut self, cx: &mut Context<Self>) {
        // During a drag, the starting pan is the last value saved to the tab.
        let saved_pan = self.drag.take().map_or(self.pan, |drag| drag.pan);
        self.pan = (0., 0.);
        if self.zoom != 1. || self.pan != saved_pan {
            self.zoom = 1.;
            self.persist_state(cx);
        }
    }

    fn zoom_to(&mut self, target: f32, reset_any_subunit: bool, cx: &mut Context<Self>) {
        let (x, y) = self.pan;
        // The image position is expressed relative to the panel center.
        let (zoom, x, y) = anchor_zoom(self.zoom, x, y, target, 0., 0., 0., 0., reset_any_subunit);
        self.zoom = zoom;
        self.pan = (x, y);
        self.persist_state(cx);
        cx.notify();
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
        let (width, height) = fitted_image_box(
            source.width.0 as f32,
            source.height.0 as f32,
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            self.zoom,
        );
        let (x, y) = self.pan;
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
            .overflow_hidden()
            .rounded(metrics::RADIUS_MD)
            .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill));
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
                let delta = -event
                    .delta
                    .pixel_delta(metrics::LINE_HEIGHT_READING.to_pixels(window.rem_size()))
                    .y
                    .as_f32();
                let factor = wheel_zoom_factor(delta, event.modifiers.control);
                if factor != 1. {
                    view.drag = None;
                    view.zoom_to(view.zoom * factor, false, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.focus.focus(window, cx);
                    if event.click_count == 2 {
                        let target = if view.zoom > 1.001 {
                            1.
                        } else {
                            DOUBLE_CLICK_ZOOM
                        };
                        view.drag = None;
                        view.zoom_to(target, true, cx);
                    } else {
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
                    view.pan = (drag.pan.0 + delta.x.as_f32(), drag.pan.1 + delta.y.as_f32());
                    cx.notify();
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
        let viewport = self.bounds.get().size;
        let viewport = if viewport == Size::default() {
            self.host.services().pane_size(&self.tab_id, window, cx)
        } else {
            viewport
        };
        let body = match &self.subject {
            CoverSubject::Track {
                track_ids,
                expanded: None,
            } if track_ids.len() > 1 => {
                if let Some(tracks) = &self.tracks
                    && !tracks.is_empty()
                {
                    gallery::gallery(
                        self.id.clone(),
                        tracks.clone(),
                        viewport.width,
                        self.host.clone(),
                        cx.weak_entity(),
                        window.rem_size(),
                    )
                    .into_any_element()
                } else {
                    self.artwork(viewport, theme, cx)
                }
            }
            _ => self.artwork(viewport, theme, cx),
        };
        let bounds = self.bounds.clone();
        let view = cx.weak_entity();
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
            .on_prepaint(move |actual, window, cx| {
                let previous = bounds.replace(actual);
                if previous.size != actual.size {
                    window.defer(cx, move |_, cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            })
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && let CoverSubject::Track { expanded, .. } = &mut view.subject
                    && expanded.take().is_some()
                {
                    view.full = CoverLoad::Loading;
                    view.reset_transform(cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(body)
    }
}
