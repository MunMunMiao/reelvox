//! Playback-following read-only lyrics pane (`"lyrics.live"`).
//!
//! Follows `HostEvent::PlayerChanged` with live playhead sync and top-right `•••` cascading
//! menu controls, holding no editor draft or frozen editing subject. Triggering Edit or
//! Import dispatches `"edit"` to [`LYRICS_TRACK_ENTRY`](crate::LYRICS_TRACK_ENTRY).

use std::fmt;
use std::rc::Rc;

use gpui_kit::{App, Context, IntoElement, Render, SharedString, Subscription, Window};
use rv_plugin_api::{HostEvent, Invocation, PluginHost, TabVisibility};

use crate::chrome::{
    HeaderProps, LyricsViewerHost, LyricsViewerState, is_narrow, load_plugin_settings, load_track,
    render_header, render_root_shell, render_viewer_body, sync_playhead,
};
use crate::state::{LYRICS_PLUGIN, LiveLyricsTabState, LyricsConfig};

/// Read-only playback-following lyrics pane.
pub struct LiveLyricsView {
    viewer: LyricsViewerState,
    state: LiveLyricsTabState,
    active_track_id: Option<i64>,
    _subscription: Subscription,
}

impl fmt::Debug for LiveLyricsView {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveLyricsView")
            .field("tab_id", &self.viewer.tab_id)
            .finish_non_exhaustive()
    }
}

impl LiveLyricsView {
    /// Build the live-following lyrics view for `tab_id`.
    pub fn new(
        tab_id: SharedString,
        host: PluginHost,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = host.state::<LiveLyricsTabState>(cx).normalized();
        let player = host.services().player(cx);
        let active_track_id = player.track_id().filter(|&id| id > 0);
        let track_title = player
            .track
            .as_ref()
            .map(|playing| playing.title.clone())
            .unwrap_or_default();
        let viewer = LyricsViewerState::new(tab_id, host.clone(), track_title, cx);
        let events = host.services().events(cx);
        let subscription = cx.subscribe(&events, |view: &mut Self, _, event, cx| {
            view.on_host_event(event, cx);
        });
        let mut view = Self {
            viewer,
            state,
            active_track_id,
            _subscription: subscription,
        };
        load_plugin_settings(&mut view, cx);
        load_track(&mut view, cx);
        view
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn playhead_for_test(&self) -> (Option<usize>, bool, bool) {
        self.viewer.playhead_for_test()
    }

    fn on_host_event(&mut self, event: &HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::PlayerChanged(player) => {
                let previous = self.active_track_id;
                self.active_track_id = player.track_id().filter(|&id| id > 0);
                match &player.track {
                    Some(playing) if !playing.title.trim().is_empty() => {
                        self.viewer.track_title.clone_from(&playing.title);
                    }
                    Some(_) if self.active_track_id != previous => {
                        self.viewer.track_title.clear();
                    }
                    None => self.viewer.track_title.clear(),
                    _ => {}
                }
                if self.active_track_id != previous {
                    load_track(self, cx);
                }
                sync_playhead(self, player, cx);
                cx.notify();
            }
            HostEvent::TabVisibilityChanged { tab_id, visibility }
                if tab_id == &self.viewer.tab_id =>
            {
                self.viewer.visible = *visibility == TabVisibility::Visible;
                if self.viewer.visible {
                    self.viewer.active_line = None;
                    crate::chrome::ensure_playhead_timer(self, cx);
                    cx.notify();
                } else {
                    self.viewer.playhead_task = None;
                }
            }
            HostEvent::LibraryChanged { .. } => {
                load_track(self, cx);
            }
            HostEvent::PluginSettingsChanged { plugin } if *plugin == LYRICS_PLUGIN => {
                load_plugin_settings(self, cx);
            }
            HostEvent::TabStateChanged { tab_id } if tab_id == &self.viewer.tab_id => {
                let next = self
                    .viewer
                    .host
                    .state::<LiveLyricsTabState>(cx)
                    .normalized();
                if next != self.state {
                    self.state = next;
                    self.viewer.rebuild_groups(self.state.config.show_bilingual);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn open_track_editor(&self, cx: &mut App) {
        let Some(track_id) = self.active_track_id else {
            return;
        };
        let services = self.viewer.host.services();
        services.run_plugin_command(
            crate::LYRICS_TRACK_ENTRY,
            "edit",
            Invocation {
                track_ids: vec![track_id],
                worklist_id: services.active_worklist_id(cx),
                arg: None,
            },
            cx,
        );
    }

    fn open_track_import(&self, cx: &mut App) {
        let Some(track_id) = self.active_track_id else {
            return;
        };
        crate::request_pending_import(track_id);
        self.open_track_editor(cx);
    }
}

impl LyricsViewerHost for LiveLyricsView {
    fn viewer(&self) -> &LyricsViewerState {
        &self.viewer
    }

    fn viewer_mut(&mut self) -> &mut LyricsViewerState {
        &mut self.viewer
    }

    fn viewer_track_id(&self) -> Option<i64> {
        self.active_track_id
    }

    fn viewer_config(&self) -> LyricsConfig {
        self.state.config
    }

    fn viewer_config_mut(&mut self) -> &mut LyricsConfig {
        &mut self.state.config
    }

    fn persist_viewer_state(&mut self, cx: &mut Context<Self>) {
        self.state.config = self.state.config.sanitized();
        self.viewer.host.set_state(&self.state, cx);
    }
}

impl Render for LiveLyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.viewer.host.services().theme(cx);
        let narrow = is_narrow(&self.viewer.host, &self.viewer.tab_id, window, cx);
        let title = if self.viewer.track_title.trim().is_empty() {
            self.viewer.host.t("lyrics.name", cx)
        } else {
            self.viewer.track_title.clone()
        };
        let header = render_header(
            self,
            narrow,
            HeaderProps {
                title,
                show_live_icon: true,
                show_edit_button: false,
                editing: false,
                edit_disabled: self.active_track_id.is_none(),
            },
            |view, cx| view.open_track_editor(cx),
            &theme,
            cx,
        );
        let entity = cx.entity();
        let on_start_edit = Rc::new({
            let entity = entity.clone();
            move |_: &mut Window, cx: &mut App| {
                entity.update(cx, |view, cx| view.open_track_editor(cx));
            }
        });
        let on_import_lrc = Rc::new(move |_: &mut Window, cx: &mut App| {
            entity.update(cx, |view, cx| view.open_track_import(cx));
        });
        let body = render_viewer_body(self, narrow, on_start_edit, Some(on_import_lrc), &theme, cx);
        render_root_shell(
            &self.viewer.tab_id,
            &self.viewer.focus,
            header,
            body,
            &theme,
        )
    }
}
