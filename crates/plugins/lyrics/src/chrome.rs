//! Shared viewer state, playback tracking, persisted-settings sync, and header `•••` overflow
//! menu chrome for [`LiveLyricsView`](crate::LiveLyricsView) and
//! [`TrackLyricsView`](crate::TrackLyricsView).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, IntoElement, ParentElement, Pixels, Render,
    ScrollHandle, SharedString, Task, WeakEntity, Window, div, point, px,
};
use rv_audio::PlayerStatus;
use rv_components::{
    BadgeVariant, ControlSize, MonoButton, MonoButtonVariant, MonoPopupMenuItem, MonoSubmenu,
    OverflowMenuButton, PaneHeader, PaneHeaderDensity, StatusBadge,
};
use rv_core::{LyricsSettings, RpcErrorPayload};
use rv_media::lyrics::{
    LoadedLyrics, LrcDisplayGroup, LyricsSourceKind, TrackLyricsSnapshot, active_line_index,
    build_display_groups, parse_lyrics,
};
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_plugin_api::{PlayerSnapshot, PluginHost, TabVisibility};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

use crate::state::{
    LyricsAlign, LyricsConfig, LyricsFontSize, LyricsSettingsSync, OFFSET_MENU_STEP_MS,
};
use crate::viewer::{ViewerAction, ViewerCallbacks, ViewerProps, render_viewer};

pub(crate) const NARROW_PANE_W: Pixels = px(300.);
const PLAYHEAD_TICK: Duration = Duration::from_millis(66);
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(5);

/// Shared viewer and playback-sync state owned by both lyrics pane views.
pub(crate) struct LyricsViewerState {
    pub tab_id: SharedString,
    pub host: PluginHost,
    pub settings_sync: LyricsSettingsSync,
    pub track_title: String,
    pub snapshot: Option<TrackLyricsSnapshot>,
    pub groups: Vec<LrcDisplayGroup>,
    pub doc_offset_ms: i64,
    pub active_line: Option<usize>,
    pub hovered_line: Option<usize>,
    pub loading: bool,
    pub load_error: Option<String>,
    pub load_generation: u64,
    pub scroll_handle: ScrollHandle,
    pub manual_scroll_until: Option<Instant>,
    pub visible: bool,
    pub playhead_task: Option<Task<()>>,
    pub focus: FocusHandle,
}

impl LyricsViewerState {
    pub(crate) fn new<V: 'static>(
        tab_id: SharedString,
        host: PluginHost,
        track_title: String,
        cx: &mut Context<V>,
    ) -> Self {
        let visible = host.services().tab_visibility(&tab_id, cx) == TabVisibility::Visible;
        Self {
            tab_id,
            host,
            settings_sync: LyricsSettingsSync::default(),
            track_title,
            snapshot: None,
            groups: Vec::new(),
            doc_offset_ms: 0,
            active_line: None,
            hovered_line: None,
            loading: false,
            load_error: None,
            load_generation: 0,
            scroll_handle: ScrollHandle::new(),
            manual_scroll_until: None,
            visible,
            playhead_task: None,
            focus: cx.focus_handle(),
        }
    }

    pub(crate) const fn plugin_settings(&self) -> LyricsSettings {
        self.settings_sync.current()
    }

    pub(crate) fn loaded(&self) -> Option<&LoadedLyrics> {
        let settings = self.plugin_settings();
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.resolve_with_settings(&settings))
    }

    pub(crate) fn clear_loaded(&mut self) {
        self.snapshot = None;
        self.groups.clear();
        self.doc_offset_ms = 0;
        self.active_line = None;
        self.hovered_line = None;
    }

    pub(crate) fn rebuild_groups(&mut self, show_bilingual: bool) {
        match self.loaded().map(|loaded| parse_lyrics(&loaded.text)) {
            Some(doc) => {
                self.doc_offset_ms = doc.offset_ms;
                self.groups = build_display_groups(&doc, show_bilingual);
                if self
                    .hovered_line
                    .is_some_and(|idx| idx >= self.groups.len())
                {
                    self.hovered_line = None;
                }
            }
            None => {
                self.groups.clear();
                self.doc_offset_ms = 0;
                self.active_line = None;
                self.hovered_line = None;
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn playhead_for_test(&self) -> (Option<usize>, bool, bool) {
        (
            self.active_line,
            self.playhead_task.is_some(),
            self.manual_scroll_until.is_some(),
        )
    }
}

/// View contract allowing shared playback, loading, and overflow menu chrome to drive either entry.
pub(crate) trait LyricsViewerHost: Render + Sized + 'static {
    fn viewer(&self) -> &LyricsViewerState;
    fn viewer_mut(&mut self) -> &mut LyricsViewerState;
    fn viewer_track_id(&self) -> Option<i64>;
    fn viewer_config(&self) -> LyricsConfig;
    fn viewer_config_mut(&mut self) -> &mut LyricsConfig;
    fn persist_viewer_state(&mut self, cx: &mut Context<Self>);

    fn is_viewing_mode(&self) -> bool {
        true
    }

    fn on_track_loaded(&mut self, _track_id: i64, _loaded_ok: bool, _cx: &mut Context<Self>) {}

    fn on_plugin_settings_reloaded(&mut self, _cx: &mut Context<Self>) {}
}

pub(crate) struct HeaderProps {
    pub title: String,
    pub show_live_icon: bool,
    pub show_edit_button: bool,
    pub editing: bool,
    pub edit_disabled: bool,
}

pub(crate) fn is_narrow(
    host: &PluginHost,
    tab_id: &SharedString,
    window: &Window,
    cx: &App,
) -> bool {
    host.services().pane_size(tab_id, window, cx).width < NARROW_PANE_W
}

pub(crate) fn load_track<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    let target_track = view.viewer_track_id();
    let (generation, track_id, host) = {
        let viewer = view.viewer_mut();
        viewer.load_generation = viewer.load_generation.wrapping_add(1);
        if target_track != viewer.snapshot.as_ref().map(|snapshot| snapshot.track_id) {
            viewer.clear_loaded();
            viewer.manual_scroll_until = None;
            viewer.scroll_handle.set_offset(point(px(0.), px(0.)));
        }
        let Some(track_id) = target_track else {
            viewer.clear_loaded();
            viewer.loading = false;
            viewer.load_error = None;
            viewer.playhead_task = None;
            cx.notify();
            return;
        };
        viewer.loading = true;
        viewer.load_error = None;
        cx.notify();
        (viewer.load_generation, track_id, viewer.host.clone())
    };
    let app = host.services().app(cx);
    spawn_task(
        &host,
        cx,
        async move { app.load_track_lyrics(track_id).await },
        move |view, result, cx| finish_load(view, generation, track_id, result, cx),
    );
}

fn rebuild_groups<V: LyricsViewerHost>(view: &mut V) {
    let show_bilingual = view.viewer_config().show_bilingual;
    view.viewer_mut().rebuild_groups(show_bilingual);
}

fn finish_load<V: LyricsViewerHost>(
    view: &mut V,
    generation: u64,
    track_id: i64,
    result: Result<TrackLyricsSnapshot, RpcErrorPayload>,
    cx: &mut Context<V>,
) {
    if generation != view.viewer().load_generation {
        return;
    }
    view.viewer_mut().loading = false;
    match result {
        Ok(snapshot) => {
            let untitled = view.viewer().host.t("lyrics.untitledTrack", cx);
            let title = snapshot
                .title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
                .unwrap_or(untitled);
            {
                let viewer = view.viewer_mut();
                viewer.load_error = None;
                viewer.track_title = title;
                viewer.snapshot = Some(snapshot);
            }
            rebuild_groups(view);
            view.on_track_loaded(track_id, true, cx);
        }
        Err(error) => {
            {
                let viewer = view.viewer_mut();
                viewer.clear_loaded();
                viewer.load_error = Some(error.message);
            }
            view.on_track_loaded(track_id, false, cx);
        }
    }
    ensure_playhead_timer(view, cx);
    cx.notify();
}

pub(crate) fn ensure_playhead_timer<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    let player = view.viewer().host.services().player(cx);
    sync_playhead(view, &player, cx);
}

pub(crate) fn sync_playhead<V: LyricsViewerHost>(
    view: &mut V,
    player: &PlayerSnapshot,
    cx: &mut Context<V>,
) {
    if !update_active_line(view, player) {
        view.viewer_mut().playhead_task = None;
        return;
    }
    if view.viewer().playhead_task.is_some() {
        return;
    }
    view.viewer_mut().playhead_task = Some(cx.spawn(async move |this: WeakEntity<V>, cx| {
        loop {
            cx.background_executor().timer(PLAYHEAD_TICK).await;
            let keep = this
                .update(cx, |view, cx| {
                    let player = view.viewer().host.services().player(cx);
                    let keep = update_active_line(view, &player);
                    if !keep {
                        view.viewer_mut().playhead_task = None;
                    }
                    cx.notify();
                    keep
                })
                .unwrap_or(false);
            if !keep {
                break;
            }
        }
    }));
}

fn update_active_line<V: LyricsViewerHost>(view: &mut V, player: &PlayerSnapshot) -> bool {
    let target_track = view.viewer_track_id();
    let config = view.viewer_config();
    let viewing = view.is_viewing_mode();
    let viewer = view.viewer_mut();
    let matching = player.track_id().is_some() && player.track_id() == target_track;
    let next = if matching && matches!(player.status, PlayerStatus::Paused | PlayerStatus::Playing)
    {
        let play_ms = (player.current_time * 1_000.0).round() as i64;
        let offset = viewer.doc_offset_ms + i64::from(config.offset_ms);
        active_line_index(&viewer.groups, play_ms, offset)
    } else {
        None
    };
    if next != viewer.active_line {
        viewer.active_line = next;
        if viewer.visible
            && viewing
            && config.auto_scroll
            && viewer
                .manual_scroll_until
                .is_none_or(|until| Instant::now() >= until)
            && let Some(index) = next
        {
            viewer.scroll_handle.scroll_to_item(index);
        }
    }
    viewer.visible && viewing && matching && player.status == PlayerStatus::Playing
}

pub(crate) fn seek_secs<V: LyricsViewerHost>(view: &mut V, seconds: f64, cx: &mut Context<V>) {
    let Some(track_id) = view.viewer_track_id() else {
        return;
    };
    view.viewer()
        .host
        .services()
        .seek_or_play_track(track_id, seconds.max(0.0), cx);
    ensure_playhead_timer(view, cx);
}

pub(crate) fn note_manual_scroll<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    view.viewer_mut().manual_scroll_until = Some(Instant::now() + MANUAL_SCROLL_HOLD);
    cx.notify();
}

pub(crate) fn return_active<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    let viewer = view.viewer_mut();
    viewer.manual_scroll_until = None;
    if let Some(index) = viewer.active_line {
        viewer.scroll_handle.scroll_to_item(index);
    }
    cx.notify();
}

pub(crate) fn set_hovered_line<V: LyricsViewerHost>(
    view: &mut V,
    index: usize,
    hovered: bool,
    cx: &mut Context<V>,
) {
    let viewer = view.viewer_mut();
    let next = if hovered {
        Some(index)
    } else if viewer.hovered_line == Some(index) {
        None
    } else {
        viewer.hovered_line
    };
    if viewer.hovered_line != next {
        viewer.hovered_line = next;
        cx.notify();
    }
}

pub(crate) fn edit_config<V: LyricsViewerHost>(
    view: &mut V,
    cx: &mut Context<V>,
    edit: impl FnOnce(&mut LyricsConfig),
) {
    {
        let config = view.viewer_config_mut();
        edit(config);
        *config = config.sanitized();
    }
    view.persist_viewer_state(cx);
    if view.is_viewing_mode() {
        rebuild_groups(view);
        let player = view.viewer().host.services().player(cx);
        let _ = update_active_line(view, &player);
    }
    cx.notify();
}

pub(crate) fn load_plugin_settings<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    let Some(generation) = view.viewer_mut().settings_sync.begin_read() else {
        return;
    };
    let host = view.viewer().host.clone();
    let app = host.services().app(cx);
    spawn_blocking(
        &host,
        cx,
        move || app.get_lyrics_settings(),
        move |view, result, cx| finish_plugin_settings_load(view, generation, result, cx),
    );
}

fn finish_plugin_settings_load<V: LyricsViewerHost>(
    view: &mut V,
    generation: u64,
    result: Result<LyricsSettings, RpcErrorPayload>,
    cx: &mut Context<V>,
) {
    let Ok(settings) = result else {
        return;
    };
    if !view
        .viewer_mut()
        .settings_sync
        .finish_read(generation, settings)
    {
        return;
    }
    rebuild_groups(view);
    view.on_plugin_settings_reloaded(cx);
    cx.notify();
}

fn format_offset_seconds(offset_ms: i32) -> String {
    let secs = f64::from(offset_ms) / 1_000.0;
    if offset_ms > 0 {
        format!("+{secs:.1}s")
    } else {
        format!("{secs:.1}s")
    }
}

pub(crate) fn render_header<V: LyricsViewerHost>(
    view: &V,
    narrow: bool,
    props: HeaderProps,
    on_edit: impl Fn(&mut V, &mut Context<V>) + 'static,
    theme: &MonoTheme,
    cx: &mut Context<V>,
) -> AnyElement {
    let viewer = view.viewer();
    let config = view.viewer_config();
    let on_edit = Rc::new(on_edit);

    let font_menu_title = SharedString::from(viewer.host.t("lyrics.config.fontSize", cx));
    let font_item_ids: [&'static str; 3] = ["lyrics-font-sm", "lyrics-font-md", "lyrics-font-lg"];
    let font_choices: [(&'static str, LyricsFontSize, SharedString); 3] =
        std::array::from_fn(|idx| {
            let size = LyricsFontSize::MENU_CHOICES[idx];
            (
                font_item_ids[idx],
                size,
                SharedString::from(viewer.host.t(size.label_key(), cx)),
            )
        });

    let align_menu_title = SharedString::from(viewer.host.t("lyrics.config.align", cx));
    let align_center_label = SharedString::from(viewer.host.t("lyrics.config.alignCenter", cx));
    let align_left_label = SharedString::from(viewer.host.t("lyrics.config.alignLeft", cx));

    let offset_menu_title = SharedString::from(viewer.host.t("lyrics.config.offset", cx));
    let offset_minus_label = SharedString::from(viewer.host.t("lyrics.config.offsetMinusHalf", cx));
    let offset_plus_label = SharedString::from(viewer.host.t("lyrics.config.offsetPlusHalf", cx));
    let offset_reset_label = SharedString::from(viewer.host.t("lyrics.config.offsetReset", cx));
    let offset_trailing = SharedString::from(format_offset_seconds(config.offset_ms));
    let mono_family = mono_font_family(cx);

    let edit_current_label = SharedString::from(viewer.host.t("lyrics.menu.editCurrent", cx));
    let overflow_label = SharedString::from(viewer.host.t("lyrics.header.config", cx));
    let menu_theme = *theme;
    let entity = cx.entity();
    let edit_disabled = props.edit_disabled;
    let menu_on_edit = on_edit.clone();

    let overflow_button = OverflowMenuButton::new(
        "lyrics-overflow-menu",
        overflow_label,
        *theme,
        move |menu, _, _| {
            let mut font_submenu = MonoSubmenu::new(font_menu_title.clone());
            for (item_id, size, label) in &font_choices {
                let target_size = *size;
                let view_entity = entity.clone();
                font_submenu = font_submenu.item(
                    MonoPopupMenuItem::new(*item_id, label.clone(), menu_theme)
                        .checked(config.font_size == target_size)
                        .on_click(move |_, _, cx| {
                            view_entity.update(cx, |view, cx| {
                                edit_config(view, cx, |c| c.font_size = target_size);
                            });
                        }),
                );
            }

            let e_center = entity.clone();
            let e_left = entity.clone();
            let align_submenu = MonoSubmenu::new(align_menu_title.clone())
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-align-center",
                        align_center_label.clone(),
                        menu_theme,
                    )
                    .checked(config.align == LyricsAlign::Center)
                    .on_click(move |_, _, cx| {
                        e_center.update(cx, |view, cx| {
                            edit_config(view, cx, |c| c.align = LyricsAlign::Center);
                        });
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-align-left",
                        align_left_label.clone(),
                        menu_theme,
                    )
                    .checked(config.align == LyricsAlign::Left)
                    .on_click(move |_, _, cx| {
                        e_left.update(cx, |view, cx| {
                            edit_config(view, cx, |c| c.align = LyricsAlign::Left);
                        });
                    }),
                );

            let e_minus = entity.clone();
            let e_plus = entity.clone();
            let e_reset = entity.clone();
            let trailing_offset = offset_trailing.clone();
            let trailing_mono = mono_family.clone();
            let offset_submenu = MonoSubmenu::new(offset_menu_title.clone())
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-offset-minus",
                        offset_minus_label.clone(),
                        menu_theme,
                    )
                    .on_click(move |_, _, cx| {
                        e_minus.update(cx, |view, cx| {
                            edit_config(view, cx, |c| c.offset_ms -= OFFSET_MENU_STEP_MS);
                        });
                    }),
                )
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-offset-plus",
                        offset_plus_label.clone(),
                        menu_theme,
                    )
                    .on_click(move |_, _, cx| {
                        e_plus.update(cx, |view, cx| {
                            edit_config(view, cx, |c| c.offset_ms += OFFSET_MENU_STEP_MS);
                        });
                    }),
                )
                .separator()
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-offset-reset",
                        offset_reset_label.clone(),
                        menu_theme,
                    )
                    .disabled(config.offset_ms == 0)
                    .trailing(move |_, _| {
                        div()
                            .font_family(trailing_mono.clone())
                            .text_size(metrics::FONT_SIZE_2XS)
                            .text_color(menu_theme.fg_3)
                            .child(trailing_offset.clone())
                            .into_any_element()
                    })
                    .on_click(move |_, _, cx| {
                        e_reset.update(cx, |view, cx| {
                            edit_config(view, cx, |c| c.offset_ms = 0);
                        });
                    }),
                );

            let edit_entity = entity.clone();
            let run_edit = menu_on_edit.clone();
            menu.submenu(font_submenu)
                .submenu(align_submenu)
                .submenu(offset_submenu)
                .separator()
                .item(
                    MonoPopupMenuItem::new(
                        "lyrics-menu-edit",
                        edit_current_label.clone(),
                        menu_theme,
                    )
                    .icon(IconName::Pencil)
                    .disabled(edit_disabled)
                    .on_click(move |_, _, cx| {
                        let cb = run_edit.clone();
                        edit_entity.update(cx, |view, cx| cb(view, cx));
                    }),
                )
        },
    );

    let mut header = PaneHeader::new("lyrics-header", *theme)
        .density(PaneHeaderDensity::Compact)
        .divider(false)
        .title(props.title);
    if props.show_live_icon {
        header = header.icon(IconName::Music);
    }
    if let Some(loaded) = viewer.loaded() {
        header = header.leading(StatusBadge::new(
            "lyrics-source-badge",
            loaded.tag_label.clone(),
            if loaded.source == LyricsSourceKind::SidecarLrc {
                BadgeVariant::Cue
            } else {
                BadgeVariant::Neutral
            },
            *theme,
        ));
    }
    if config.offset_ms != 0 {
        header = header.leading(StatusBadge::new(
            "lyrics-offset-badge",
            format_offset_seconds(config.offset_ms),
            BadgeVariant::Neutral,
            *theme,
        ));
    }

    if props.show_edit_button {
        let edit_label = viewer.host.t(
            if props.editing {
                "lyrics.header.done"
            } else {
                "lyrics.header.edit"
            },
            cx,
        );
        let edit_icon = if props.editing {
            IconName::Check
        } else {
            IconName::Pencil
        };
        let edit_button = if narrow {
            MonoButton::icon_only("lyrics-edit-toggle", edit_icon, edit_label)
        } else {
            MonoButton::new("lyrics-edit-toggle", edit_label).icon(edit_icon)
        };
        let btn_on_edit = on_edit;
        let edit_button = edit_button
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .disabled(props.edit_disabled)
            .on_click(cx.listener(move |view, _, _window, cx| btn_on_edit(view, cx)));
        header = header.trailing(edit_button);
    }

    header.trailing(overflow_button).into_any_element()
}

pub(crate) fn render_viewer_body<V: LyricsViewerHost>(
    view: &V,
    narrow: bool,
    on_start_edit: ViewerAction,
    on_import_lrc: Option<ViewerAction>,
    theme: &MonoTheme,
    cx: &mut Context<V>,
) -> AnyElement {
    let viewer = view.viewer();
    let entity = cx.entity();
    let show_return_pill = viewer
        .manual_scroll_until
        .is_some_and(|until| Instant::now() < until);
    let player = viewer.host.services().player(cx);
    let matching = player.track_id().is_some() && player.track_id() == view.viewer_track_id();
    let play_ms = (matching
        && matches!(player.status, PlayerStatus::Paused | PlayerStatus::Playing))
    .then(|| (player.current_time * 1_000.0).round() as i64);
    let playing = matching && player.status == PlayerStatus::Playing;
    let props = ViewerProps {
        tab_id: &viewer.tab_id,
        track_id: view.viewer_track_id(),
        loaded: viewer.loaded(),
        groups: &viewer.groups,
        active_index: viewer.active_line,
        hovered_index: viewer.hovered_line,
        config: view.viewer_config(),
        doc_offset_ms: viewer.doc_offset_ms,
        play_ms,
        playing,
        scroll_handle: &viewer.scroll_handle,
        show_return_pill,
        narrow,
        load_error: viewer.load_error.as_deref(),
        loading: viewer.loading,
    };
    let callbacks = ViewerCallbacks {
        on_seek_secs: Rc::new({
            let entity = entity.clone();
            move |seconds, _, cx| {
                entity.update(cx, |view, cx| seek_secs(view, seconds, cx));
            }
        }),
        on_hover_line: Rc::new({
            let entity = entity.clone();
            move |index, hovered, _, cx| {
                entity.update(cx, |view, cx| set_hovered_line(view, index, hovered, cx));
            }
        }),
        on_return_active: Rc::new({
            let entity = entity.clone();
            move |_, cx| {
                entity.update(cx, |view, cx| return_active(view, cx));
            }
        }),
        on_manual_scroll: Rc::new(move |_, cx| {
            entity.update(cx, |view, cx| note_manual_scroll(view, cx));
        }),
        on_start_edit,
        on_import_lrc,
    };
    render_viewer(props, callbacks, &viewer.host, theme, cx)
}

pub(crate) fn render_root_shell(
    tab_id: &SharedString,
    focus: &FocusHandle,
    header: AnyElement,
    body: AnyElement,
    theme: &MonoTheme,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("lyrics-view-{tab_id}")))
        .test_support()
        .track_focus(focus)
        .size_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .bg(theme.bg)
        .text_color(theme.fg)
        .p(metrics::SPACE_10)
        .child(header)
        .child(div().flex_1().min_h(px(0.)).flex().flex_col().child(body))
        .into_any_element()
}
