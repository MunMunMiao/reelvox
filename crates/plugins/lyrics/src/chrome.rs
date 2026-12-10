//! Shared viewer state, playback tracking, persisted-settings sync, header chrome, and
//! configuration popover for [`LiveLyricsView`](crate::LiveLyricsView) and
//! [`TrackLyricsView`](crate::TrackLyricsView).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FocusHandle, IntoElement, ParentElement, Pixels, Render,
    ScrollHandle, SharedString, Task, WeakEntity, Window, div, point, px,
};
use rv_audio::PlayerStatus;
use rv_core::RpcErrorPayload;
use rv_media::lyrics::{
    LoadedLyrics, LrcDisplayGroup, LyricsPluginSettings, LyricsReadSource, LyricsSaveTarget,
    LyricsSourceKind, TrackLyricsSnapshot, active_line_index, build_display_groups, parse_lyrics,
};
use rv_plugin_api::tasks::{spawn_blocking, spawn_task};
use rv_plugin_api::{PlayerSnapshot, PluginHost, TabVisibility};
use rv_ui_kit::components::{
    BadgeVariant, BlockSettingsOption, BlockSettingsPopover, BlockSettingsRow,
    BlockSettingsSection, BlockSettingsSegment, MonoButton, MonoButtonSize, MonoButtonVariant,
    StatusBadge, ToastTone,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::state::{
    LYRICS_PLUGIN, LyricsAlign, LyricsConfig, LyricsFontSize, LyricsSettingsSync, OFFSET_STEP_MS,
};
use crate::viewer::{ViewerAction, ViewerCallbacks, ViewerProps, render_viewer};

pub(crate) const NARROW_PANE_W: Pixels = px(300.);
const PLAYHEAD_TICK: Duration = Duration::from_millis(66);
const MANUAL_SCROLL_HOLD: Duration = Duration::from_secs(5);

/// Shared viewer, playback-sync, and popover state owned by both lyrics pane views.
pub(crate) struct LyricsViewerState {
    pub tab_id: SharedString,
    pub host: PluginHost,
    pub settings_sync: LyricsSettingsSync,
    pub track_title: String,
    pub snapshot: Option<TrackLyricsSnapshot>,
    pub groups: Vec<LrcDisplayGroup>,
    pub doc_offset_ms: i64,
    pub active_line: Option<usize>,
    pub loading: bool,
    pub load_error: Option<String>,
    pub load_generation: u64,
    pub config_open: bool,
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
            loading: false,
            load_error: None,
            load_generation: 0,
            config_open: false,
            scroll_handle: ScrollHandle::new(),
            manual_scroll_until: None,
            visible,
            playhead_task: None,
            focus: cx.focus_handle(),
        }
    }

    pub(crate) const fn plugin_settings(&self) -> LyricsPluginSettings {
        self.settings_sync.current()
    }

    pub(crate) fn loaded(&self) -> Option<&LoadedLyrics> {
        let read_source = self.plugin_settings().read_source;
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.resolve(read_source))
    }

    pub(crate) fn rebuild_groups(&mut self, show_bilingual: bool) {
        let doc = self.loaded().map(|loaded| parse_lyrics(&loaded.text));
        match doc {
            Some(doc) => {
                self.doc_offset_ms = doc.offset_ms;
                self.groups = build_display_groups(&doc, show_bilingual);
            }
            None => {
                self.groups.clear();
                self.doc_offset_ms = 0;
                self.active_line = None;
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

/// View contract allowing shared playback, loading, and settings chrome to drive either entry.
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
    let host = {
        let viewer = view.viewer_mut();
        viewer.load_generation = viewer.load_generation.wrapping_add(1);
        if target_track != viewer.snapshot.as_ref().map(|snapshot| snapshot.track_id) {
            viewer.snapshot = None;
            viewer.groups.clear();
            viewer.doc_offset_ms = 0;
            viewer.active_line = None;
            viewer.manual_scroll_until = None;
            viewer.scroll_handle.set_offset(point(px(0.), px(0.)));
        }
        let Some(track_id) = target_track else {
            viewer.snapshot = None;
            viewer.groups.clear();
            viewer.doc_offset_ms = 0;
            viewer.active_line = None;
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
    let (generation, track_id, host) = host;
    let app = host.services().app(cx);
    spawn_task(
        &host,
        cx,
        async move { app.load_track_lyrics(track_id).await },
        move |view, result, cx| finish_load(view, generation, track_id, result, cx),
    );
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
            let show_bilingual = view.viewer_config().show_bilingual;
            {
                let viewer = view.viewer_mut();
                viewer.load_error = None;
                viewer.track_title = title;
                viewer.snapshot = Some(snapshot);
                viewer.rebuild_groups(show_bilingual);
            }
            view.on_track_loaded(track_id, true, cx);
        }
        Err(error) => {
            {
                let viewer = view.viewer_mut();
                viewer.snapshot = None;
                viewer.groups.clear();
                viewer.doc_offset_ms = 0;
                viewer.active_line = None;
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

fn edit_config<V: LyricsViewerHost>(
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
        let show_bilingual = view.viewer_config().show_bilingual;
        view.viewer_mut().rebuild_groups(show_bilingual);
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
    result: Result<LyricsPluginSettings, RpcErrorPayload>,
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
    let show_bilingual = view.viewer_config().show_bilingual;
    view.viewer_mut().rebuild_groups(show_bilingual);
    view.on_plugin_settings_reloaded(cx);
    cx.notify();
}

fn apply_read_source<V: LyricsViewerHost>(
    view: &mut V,
    source: LyricsReadSource,
    cx: &mut Context<V>,
) {
    let mut next = view.viewer().plugin_settings();
    if next.read_source == source {
        return;
    }
    next.read_source = source;
    enqueue_plugin_settings(view, next, cx);
    let show_bilingual = view.viewer_config().show_bilingual;
    view.viewer_mut().rebuild_groups(show_bilingual);
    cx.notify();
}

fn apply_save_target<V: LyricsViewerHost>(
    view: &mut V,
    target: LyricsSaveTarget,
    cx: &mut Context<V>,
) {
    let mut next = view.viewer().plugin_settings();
    if next.save_target == target {
        return;
    }
    next.save_target = target;
    enqueue_plugin_settings(view, next, cx);
    cx.notify();
}

fn reset_defaults<V: LyricsViewerHost>(view: &mut V, cx: &mut Context<V>) {
    *view.viewer_config_mut() = LyricsConfig::default();
    view.persist_viewer_state(cx);
    enqueue_plugin_settings(view, LyricsPluginSettings::default(), cx);
    let show_bilingual = view.viewer_config().show_bilingual;
    view.viewer_mut().rebuild_groups(show_bilingual);
    cx.notify();
}

fn enqueue_plugin_settings<V: LyricsViewerHost>(
    view: &mut V,
    next: LyricsPluginSettings,
    cx: &mut Context<V>,
) {
    if let Some((generation, settings)) = view.viewer_mut().settings_sync.enqueue_write(next) {
        flush_plugin_settings_write(view, generation, settings, cx);
    }
}

fn flush_plugin_settings_write<V: LyricsViewerHost>(
    view: &mut V,
    generation: u64,
    settings: LyricsPluginSettings,
    cx: &mut Context<V>,
) {
    let host = view.viewer().host.clone();
    let app = host.services().app(cx);
    spawn_blocking(
        &host,
        cx,
        move || app.set_lyrics_settings(settings),
        move |view, result, cx| finish_plugin_settings_write(view, generation, result, cx),
    );
}

fn finish_plugin_settings_write<V: LyricsViewerHost>(
    view: &mut V,
    generation: u64,
    result: Result<LyricsPluginSettings, RpcErrorPayload>,
    cx: &mut Context<V>,
) {
    match result {
        Ok(persisted) => {
            let outcome = view
                .viewer_mut()
                .settings_sync
                .finish_write_ok(generation, persisted);
            if outcome.broadcast {
                view.viewer()
                    .host
                    .services()
                    .notify_plugin_settings_changed(LYRICS_PLUGIN, cx);
            }
            if let Some((next_gen, next_settings)) = outcome.next_write {
                flush_plugin_settings_write(view, next_gen, next_settings, cx);
            } else if outcome.changed {
                let show_bilingual = view.viewer_config().show_bilingual;
                view.viewer_mut().rebuild_groups(show_bilingual);
                cx.notify();
            }
        }
        Err(error) => {
            let outcome = view.viewer_mut().settings_sync.finish_write_err(generation);
            if let Some((next_gen, next_settings)) = outcome.next_write {
                flush_plugin_settings_write(view, next_gen, next_settings, cx);
                return;
            }
            if outcome.rolled_back {
                let host = &view.viewer().host;
                let message = host.t_args(
                    "lyrics.error.saveFailed",
                    &[("reason", error.message.as_str())],
                    cx,
                );
                host.services().push_toast(message, ToastTone::Err, cx);
                if outcome.changed {
                    let show_bilingual = view.viewer_config().show_bilingual;
                    view.viewer_mut().rebuild_groups(show_bilingual);
                }
                cx.notify();
            }
        }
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
    let mut left = div()
        .min_w(px(0.))
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .when(props.show_live_icon, |left| {
            left.child(
                gpui_kit::component::Icon::new(IconName::Music)
                    .size(metrics::ICON_SIZE_SM)
                    .text_color(theme.fg_3),
            )
        })
        .child(
            div()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(metrics::FONT_SIZE_SM)
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.fg)
                .child(props.title),
        );
    if let Some(loaded) = viewer.loaded() {
        left = left.child(StatusBadge::new(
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
    let edit_button = edit_button
        .variant(MonoButtonVariant::Secondary)
        .size(MonoButtonSize::Xs)
        .build(theme, cx)
        .disabled(props.edit_disabled)
        .on_click(cx.listener(move |view, _, _window, cx| on_edit(view, cx)));

    let title = viewer.host.t("lyrics.header.config", cx);
    let reset_label = viewer.host.t("lyrics.config.resetDefaults", cx);
    let back_label = viewer.host.t("shell.blockSettings.back", cx);
    let reset_entity = cx.entity();
    let toggle_entity = cx.entity();
    let mut popover = BlockSettingsPopover::new(
        "lyrics-config-popover",
        "lyrics-config-btn",
        title.clone(),
        title,
        *theme,
    )
    .open(viewer.config_open)
    .back_label(back_label)
    .reset("lyrics-config-reset", reset_label, move |_, cx| {
        reset_entity.update(cx, |view, cx| reset_defaults(view, cx));
    })
    .on_open_change(move |open, _, cx| {
        toggle_entity.update(cx, |view, cx| {
            view.viewer_mut().config_open = open;
            cx.notify();
        });
    });
    if viewer.config_open {
        popover = popover.sections(render_config_sections(view, cx));
    }

    div()
        .id("lyrics-header")
        .flex_row_dir(cx)
        .items_center()
        .justify_between()
        .gap(metrics::SPACE_8)
        .pb(metrics::SPACE_8)
        .child(left)
        .child(
            div()
                .flex_shrink_0()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .child(edit_button)
                .child(popover),
        )
        .into_any_element()
}

fn render_config_sections<V: LyricsViewerHost>(
    view: &V,
    cx: &mut Context<V>,
) -> Vec<BlockSettingsSection> {
    let viewer = view.viewer();
    let host = &viewer.host;
    let config = view.viewer_config();
    let entity = cx.entity();

    let font_idx = LyricsFontSize::ALL
        .iter()
        .position(|value| *value == config.font_size)
        .unwrap_or(1);
    let font_entity = entity.clone();
    let font_row = BlockSettingsRow::segmented(
        "lyrics-config-font-size",
        host.t("lyrics.config.fontSize", cx),
        LyricsFontSize::ALL
            .into_iter()
            .map(|value| {
                BlockSettingsSegment::new(
                    format!("lyrics-config-font-size-{}", value.label_key()),
                    host.t(value.label_key(), cx),
                )
            })
            .collect(),
        font_idx,
        move |ix, _, cx| {
            if let Some(&value) = LyricsFontSize::ALL.get(ix) {
                font_entity.update(cx, |view, cx| {
                    edit_config(view, cx, |config| config.font_size = value);
                });
            }
        },
    );

    let align_choices = [LyricsAlign::Center, LyricsAlign::Left];
    let align_idx = align_choices
        .iter()
        .position(|value| *value == config.align)
        .unwrap_or(0);
    let align_entity = entity.clone();
    let align_row = BlockSettingsRow::segmented(
        "lyrics-config-align",
        host.t("lyrics.config.align", cx),
        align_choices
            .into_iter()
            .map(|value| {
                BlockSettingsSegment::new(
                    format!("lyrics-config-align-{}", align_label_key(value)),
                    host.t(align_label_key(value), cx),
                )
            })
            .collect(),
        align_idx,
        move |ix, _, cx| {
            if let Some(&value) = align_choices.get(ix) {
                align_entity.update(cx, |view, cx| {
                    edit_config(view, cx, |config| config.align = value);
                });
            }
        },
    );

    let bilingual_entity = entity.clone();
    let bilingual_row = BlockSettingsRow::switch(
        "lyrics-config-bilingual",
        host.t("lyrics.config.showBilingual", cx),
        config.show_bilingual,
        move |checked, _, cx| {
            bilingual_entity.update(cx, |view, cx| {
                edit_config(view, cx, |config| config.show_bilingual = checked);
            });
        },
    );

    let timestamps_entity = entity.clone();
    let timestamps_row = BlockSettingsRow::switch(
        "lyrics-config-timestamps",
        host.t("lyrics.config.showTimestamps", cx),
        config.show_timestamps,
        move |checked, _, cx| {
            timestamps_entity.update(cx, |view, cx| {
                edit_config(view, cx, |config| config.show_timestamps = checked);
            });
        },
    );

    let autoscroll_entity = entity.clone();
    let autoscroll_row = BlockSettingsRow::switch(
        "lyrics-config-autoscroll",
        host.t("lyrics.config.autoScroll", cx),
        config.auto_scroll,
        move |checked, _, cx| {
            autoscroll_entity.update(cx, |view, cx| {
                edit_config(view, cx, |config| config.auto_scroll = checked);
            });
        },
    );

    let minus_entity = entity.clone();
    let plus_entity = entity;
    let offset_row = BlockSettingsRow::stepper(
        host.t("lyrics.config.offset", cx),
        format!("{} ms", config.offset_ms),
        "lyrics-config-offset-minus",
        host.t("lyrics.editor.nudgeMinus", cx),
        move |_, cx| {
            minus_entity.update(cx, |view, cx| {
                edit_config(view, cx, |config| {
                    config.offset_ms -= OFFSET_STEP_MS;
                });
            });
        },
        "lyrics-config-offset-plus",
        host.t("lyrics.editor.nudgePlus", cx),
        move |_, cx| {
            plus_entity.update(cx, |view, cx| {
                edit_config(view, cx, |config| {
                    config.offset_ms += OFFSET_STEP_MS;
                });
            });
        },
    );

    let display_section = BlockSettingsSection::titled(host.t("lyrics.config.sectionDisplay", cx))
        .row(font_row)
        .row(align_row)
        .row(bilingual_row)
        .row(timestamps_row)
        .row(autoscroll_row)
        .row(offset_row);

    let storage_section = BlockSettingsSection::titled(host.t("lyrics.config.sectionStorage", cx))
        .row(read_source_row(view, cx))
        .row(save_target_row(view, cx));

    vec![display_section, storage_section]
}

fn read_source_row<V: LyricsViewerHost>(view: &V, cx: &mut Context<V>) -> BlockSettingsRow {
    let host = &view.viewer().host;
    let current_read_source = view.viewer().plugin_settings().read_source;
    let current_label = host.t(
        match current_read_source {
            LyricsReadSource::EmbeddedFirst => "lyrics.settings.readEmbeddedFirst",
            LyricsReadSource::SidecarFirst => "lyrics.settings.readSidecarFirst",
            LyricsReadSource::EmbeddedOnly => "lyrics.settings.readEmbeddedOnly",
            LyricsReadSource::SidecarOnly => "lyrics.settings.readSidecarOnly",
        },
        cx,
    );
    let entity = cx.entity();
    let options = [
        (
            "lyrics.settings.readEmbeddedFirst",
            LyricsReadSource::EmbeddedFirst,
        ),
        (
            "lyrics.settings.readSidecarFirst",
            LyricsReadSource::SidecarFirst,
        ),
        (
            "lyrics.settings.readEmbeddedOnly",
            LyricsReadSource::EmbeddedOnly,
        ),
        (
            "lyrics.settings.readSidecarOnly",
            LyricsReadSource::SidecarOnly,
        ),
    ]
    .into_iter()
    .map(|(key, value)| {
        let entity = entity.clone();
        BlockSettingsOption::new(
            key,
            host.t(key, cx),
            value == current_read_source,
            move |_, cx| {
                entity.update(cx, |view, cx| apply_read_source(view, value, cx));
            },
        )
    })
    .collect();
    BlockSettingsRow::drill(
        "lyrics-config-read-source",
        "read-source",
        host.t("lyrics.settings.readSource", cx),
        current_label,
        None,
        options,
    )
}

fn save_target_row<V: LyricsViewerHost>(view: &V, cx: &mut Context<V>) -> BlockSettingsRow {
    let host = &view.viewer().host;
    let current_save_target = view.viewer().plugin_settings().save_target;
    let current_label = host.t(
        match current_save_target {
            LyricsSaveTarget::EmbeddedOnly => "lyrics.settings.saveEmbeddedOnly",
            LyricsSaveTarget::SidecarOnly => "lyrics.settings.saveSidecarOnly",
            LyricsSaveTarget::EmbeddedAndSidecar => "lyrics.settings.saveBoth",
        },
        cx,
    );
    let entity = cx.entity();
    let options = [
        (
            "lyrics.settings.saveEmbeddedOnly",
            LyricsSaveTarget::EmbeddedOnly,
        ),
        (
            "lyrics.settings.saveSidecarOnly",
            LyricsSaveTarget::SidecarOnly,
        ),
        (
            "lyrics.settings.saveBoth",
            LyricsSaveTarget::EmbeddedAndSidecar,
        ),
    ]
    .into_iter()
    .map(|(key, value)| {
        let entity = entity.clone();
        BlockSettingsOption::new(
            key,
            host.t(key, cx),
            value == current_save_target,
            move |_, cx| {
                entity.update(cx, |view, cx| apply_save_target(view, value, cx));
            },
        )
    })
    .collect();
    BlockSettingsRow::drill(
        "lyrics-config-save-target",
        "save-target",
        host.t("lyrics.settings.saveTarget", cx),
        current_label,
        None,
        options,
    )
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
    let props = ViewerProps {
        tab_id: &viewer.tab_id,
        track_id: view.viewer_track_id(),
        loaded: viewer.loaded(),
        groups: &viewer.groups,
        active_index: viewer.active_line,
        config: view.viewer_config(),
        doc_offset_ms: viewer.doc_offset_ms,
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

fn align_label_key(align: LyricsAlign) -> &'static str {
    match align {
        LyricsAlign::Center => "lyrics.config.alignCenter",
        LyricsAlign::Left => "lyrics.config.alignLeft",
    }
}
