//! Read-only lyrics viewer: active-line highlight, bilingual pairs, click-to-seek,
//! timestamped lines, and the floating "return to current line" pill.
//!
//! The caller owns playback state and scroll state. This module only paints and dispatches
//! pointer/scroll callbacks, so the same renderer serves the follow tab and pinned tabs.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement, Role, ScrollHandle, SharedString,
    Styled, Window, div, px,
};
use rv_media::lyrics::{LoadedLyrics, LrcDisplayGroup, LyricsKind};
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{
    AlertBanner, AlertTone, EmptyDensity, EmptyState, MonoButton, MonoButtonSize, MonoButtonVariant,
};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family};

use crate::state::{LyricsAlign, LyricsConfig};

/// Everything the viewer needs for one frame.
pub(crate) struct ViewerProps<'a> {
    pub tab_id: &'a SharedString,
    pub track_id: Option<i64>,
    pub loaded: Option<&'a LoadedLyrics>,
    pub groups: &'a [LrcDisplayGroup],
    pub active_index: Option<usize>,
    pub config: LyricsConfig,
    pub doc_offset_ms: i64,
    pub scroll_handle: &'a ScrollHandle,
    pub show_return_pill: bool,
    pub narrow: bool,
    pub load_error: Option<&'a str>,
    pub loading: bool,
}

/// Viewer callback type shared across viewer actions.
pub(crate) type ViewerAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Viewer interactions owned by the caller.
pub(crate) struct ViewerCallbacks {
    pub on_seek_secs: Rc<dyn Fn(f64, &mut Window, &mut App)>,
    pub on_return_active: ViewerAction,
    pub on_manual_scroll: ViewerAction,
    pub on_start_edit: ViewerAction,
    pub on_import_lrc: Option<ViewerAction>,
}

pub(crate) fn render_viewer(
    props: ViewerProps<'_>,
    callbacks: ViewerCallbacks,
    host: &PluginHost,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let pad = if props.narrow {
        metrics::SPACE_8
    } else {
        metrics::SPACE_16
    };
    let mut viewer = div()
        .id(SharedString::from(format!(
            "lyrics-viewer-{}",
            props.tab_id
        )))
        .test_support()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .text_color(theme.fg);

    if props.loading {
        viewer = viewer.child(loading_state(host, theme, cx));
    } else {
        if let Some(error) = props.load_error {
            viewer = viewer.child(
                div().w_full().min_w(px(0.)).px(pad).pt(pad).child(
                    AlertBanner::new(
                        "lyrics-load-error",
                        AlertTone::Err,
                        host.t("lyrics.error.loadTitle", cx),
                        error.to_owned(),
                        *theme,
                    )
                    .compact(),
                ),
            );
        }
        let body = match (props.track_id, props.loaded) {
            (None, _) => empty_no_track(host, theme, cx),
            (Some(_), None) => empty_no_lyrics(&callbacks, host, theme, cx),
            (Some(_), Some(loaded)) => lyrics_body(&props, &callbacks, loaded, pad, theme, cx),
        };
        viewer = viewer.child(body);
    }

    if props.show_return_pill {
        viewer = viewer.child(return_pill(&callbacks, host, theme, cx));
    }

    viewer.into_any_element()
}

fn loading_state(host: &PluginHost, theme: &MonoTheme, cx: &App) -> AnyElement {
    let label = host.t("lyrics.loading", cx);
    div()
        .id("lyrics-loading")
        .test_support()
        .role(Role::Status)
        .aria_label(label.clone())
        .flex_1()
        .min_h(px(0.))
        .min_w(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .p(metrics::SPACE_24)
        .text_size(metrics::FONT_SIZE_SM)
        .text_color(theme.fg_2)
        .child(label.clone().test_text(label))
        .into_any_element()
}

fn empty_no_track(host: &PluginHost, theme: &MonoTheme, cx: &App) -> AnyElement {
    EmptyState::new(
        "lyrics-empty-no-track",
        IconName::Captions,
        host.t("lyrics.empty.noTrackTitle", cx),
        host.t("lyrics.empty.noTrackDesc", cx),
        *theme,
    )
    .density(EmptyDensity::Panel)
    .into_any_element()
}

fn empty_no_lyrics_desc_key(allow_import: bool) -> &'static str {
    if allow_import {
        "lyrics.empty.noLyricsDesc"
    } else {
        "lyrics.live.noLyricsDesc"
    }
}

fn empty_no_lyrics(
    callbacks: &ViewerCallbacks,
    host: &PluginHost,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let edit = MonoButton::new("lyrics-empty-edit", host.t("lyrics.empty.startEdit", cx))
        .variant(MonoButtonVariant::Secondary)
        .size(MonoButtonSize::Sm)
        .build(theme, cx)
        .on_click({
            let on_start_edit = callbacks.on_start_edit.clone();
            move |_, window, cx| on_start_edit(window, cx)
        });
    let mut actions = div()
        .flex()
        .flex_wrap()
        .justify_center()
        .gap(metrics::SPACE_8)
        .child(edit);
    if let Some(on_import_lrc) = &callbacks.on_import_lrc {
        let import = MonoButton::new("lyrics-empty-import", host.t("lyrics.empty.importLrc", cx))
            .variant(MonoButtonVariant::Ghost)
            .size(MonoButtonSize::Sm)
            .build(theme, cx)
            .on_click({
                let on_import_lrc = on_import_lrc.clone();
                move |_, window, cx| on_import_lrc(window, cx)
            });
        actions = actions.child(import);
    }
    let desc_key = empty_no_lyrics_desc_key(callbacks.on_import_lrc.is_some());
    EmptyState::new(
        "lyrics-empty-no-lyrics",
        IconName::Captions,
        host.t("lyrics.empty.noLyricsTitle", cx),
        host.t(desc_key, cx),
        *theme,
    )
    .density(EmptyDensity::Panel)
    .action(actions)
    .into_any_element()
}

fn lyrics_body(
    props: &ViewerProps<'_>,
    callbacks: &ViewerCallbacks,
    loaded: &LoadedLyrics,
    pad: gpui_kit::Rems,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let synced = loaded.kind == LyricsKind::Synced;
    div()
        .id("lyrics-viewer-list")
        .test_support()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_y_scroll()
        .track_scroll(props.scroll_handle)
        .on_scroll({
            let on_manual_scroll = callbacks.on_manual_scroll.clone();
            move |_, window, cx| on_manual_scroll(window, cx)
        })
        .child(
            div()
                .w_full()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(metrics::SPACE_1)
                .px(pad)
                .py(pad)
                .children(props.groups.iter().enumerate().map(|(index, group)| {
                    if synced {
                        synced_row(index, group, props, callbacks, theme, cx)
                    } else {
                        unsynced_row(index, group, props, theme, cx)
                    }
                })),
        )
        .into_any_element()
}

fn synced_row(
    index: usize,
    group: &LrcDisplayGroup,
    props: &ViewerProps<'_>,
    callbacks: &ViewerCallbacks,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let active = props.active_index == Some(index);
    let center = props.config.align == LyricsAlign::Center;
    let fg = if active {
        theme.fg
    } else if props
        .active_index
        .is_some_and(|active_index| index < active_index)
    {
        theme.fg_3
    } else {
        theme.fg_2
    };
    let mut row = lyric_row(index, center, cx)
        .border_s(metrics::SPACE_2, cx)
        .border_color(if active {
            theme.accent
        } else {
            gpui_kit::transparent_black()
        })
        .when(active, |row| row.bg(theme.bg_sel))
        .when(group.time_ms.is_some(), |row| row.cursor_pointer());

    if props.config.show_timestamps
        && let Some(time_ms) = group.time_ms
    {
        row = row.child(timestamp_label(time_ms, theme, cx));
    }

    row = row.child(
        div()
            .min_w(px(0.))
            .text_size(props.config.font_size.primary_px())
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(fg)
            .child(group.primary.clone().test_text(group.primary.clone())),
    );

    if props.config.show_bilingual
        && let Some(translation) = &group.translation
    {
        row = row.child(
            div()
                .min_w(px(0.))
                .text_size(props.config.font_size.secondary_px())
                .text_color(theme.fg_2)
                .child(translation.clone().test_text(translation.clone())),
        );
    }

    if let Some(time_ms) = group.time_ms {
        let on_seek_secs = callbacks.on_seek_secs.clone();
        let offset_ms = props.doc_offset_ms + i64::from(props.config.offset_ms);
        let effective_ms = time_ms.saturating_sub(offset_ms).max(0);
        let secs = effective_ms as f64 / 1000.0;
        row = row.on_click(move |_, window, cx| on_seek_secs(secs, window, cx));
    }

    row.test_support().into_any_element()
}

fn unsynced_row(
    index: usize,
    group: &LrcDisplayGroup,
    props: &ViewerProps<'_>,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let center = props.config.align == LyricsAlign::Center;
    let mut row = lyric_row(index, center, cx);
    row = row.child(
        div()
            .min_w(px(0.))
            .text_size(props.config.font_size.primary_px())
            .text_color(theme.fg_2)
            .child(group.primary.clone().test_text(group.primary.clone())),
    );
    if props.config.show_bilingual
        && let Some(translation) = &group.translation
    {
        row = row.child(
            div()
                .min_w(px(0.))
                .text_size(props.config.font_size.secondary_px())
                .text_color(theme.fg_3)
                .child(translation.clone().test_text(translation.clone())),
        );
    }
    row.test_support().into_any_element()
}

fn lyric_row(index: usize, center: bool, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(format!("lyrics-line-{index}"))
        .w_full()
        .min_w(px(0.))
        .px(metrics::SPACE_12)
        .py(metrics::SPACE_6)
        .rounded(metrics::RADIUS_SM)
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .when(center, |row| row.items_center().text_center())
        .when(!center, |row| row.items_start().text_start(cx))
}

fn timestamp_label(time_ms: i64, theme: &MonoTheme, cx: &App) -> AnyElement {
    div()
        .font_family(mono_font_family(cx))
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg_3)
        .child(SharedString::from(format_timestamp(time_ms)))
        .into_any_element()
}

fn return_pill(
    callbacks: &ViewerCallbacks,
    host: &PluginHost,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let rtl = LayoutDirection::global(cx).is_rtl();
    let button = MonoButton::new(
        "lyrics-return-active",
        host.t("lyrics.viewer.returnActive", cx),
    )
    .variant(MonoButtonVariant::Secondary)
    .size(MonoButtonSize::Xs)
    .build(theme, cx)
    .on_click({
        let on_return_active = callbacks.on_return_active.clone();
        move |_, window, cx| on_return_active(window, cx)
    });
    div()
        .absolute()
        .bottom(metrics::SPACE_12)
        .when(rtl, |this| this.left(metrics::SPACE_12))
        .when(!rtl, |this| this.right(metrics::SPACE_12))
        .child(button)
        .into_any_element()
}

fn format_timestamp(time_ms: i64) -> String {
    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = (time_ms / 1_000) % 60;
    let centis = (time_ms % 1_000) / 10;
    format!("[{minutes:02}:{seconds:02}.{centis:02}]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, Render, TestAppContext};
    use rv_core::{ColorThemeId, ThemePreference};

    struct SyncedRowHarness {
        active: bool,
    }

    impl Render for SyncedRowHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tab_id = SharedString::from("lyrics-test");
            let group = LrcDisplayGroup {
                time_ms: Some(1_000),
                primary: "First line".into(),
                translation: None,
            };
            let scroll = ScrollHandle::new();
            let props = ViewerProps {
                tab_id: &tab_id,
                track_id: None,
                loaded: None,
                groups: std::slice::from_ref(&group),
                active_index: self.active.then_some(0),
                config: LyricsConfig::default(),
                doc_offset_ms: 0,
                scroll_handle: &scroll,
                show_return_pill: false,
                narrow: false,
                load_error: None,
                loading: false,
            };
            let callbacks = ViewerCallbacks {
                on_seek_secs: Rc::new(|_, _, _| {}),
                on_return_active: Rc::new(|_, _| {}),
                on_manual_scroll: Rc::new(|_, _| {}),
                on_start_edit: Rc::new(|_, _| {}),
                on_import_lrc: None,
            };
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
            div()
                .size_full()
                .child(synced_row(0, &group, &props, &callbacks, &theme, cx))
        }
    }

    #[gpui_kit::test]
    fn active_stripe_mirrors_without_changing_row_geometry(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, view) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| SyncedRowHarness { active: false })
        });
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            cx.update(|cx| direction.set_global(cx));
            let mut previous = None;
            for active in [false, true, false] {
                cx.update(|cx| {
                    view.update(cx, |view, cx| {
                        view.active = active;
                        cx.notify();
                    })
                });
                cx.update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    let bounds = window.find("lyrics-line-0").bounds();
                    if let Some(previous) = previous {
                        assert_eq!(bounds, previous);
                    }
                    previous = Some(bounds);
                    if active {
                        let scale = window.scale_factor();
                        let theme = MonoTheme::resolve(
                            ColorThemeId::StudioStone,
                            ThemePreference::Dark,
                            true,
                        );
                        let stripe = window
                            .painted_quads()
                            .into_iter()
                            .find(|quad| {
                                quad.bounds == bounds.scale(scale)
                                    && quad.border_color == theme.accent
                            })
                            .expect("active lyric accent stripe");
                        let mut expected = gpui_kit::Edges::all(px(0.).scale(scale));
                        let accent = metrics::SPACE_2.to_pixels(window.rem_size()).scale(scale);
                        if direction.is_rtl() {
                            expected.right = accent;
                        } else {
                            expected.left = accent;
                        }
                        assert_eq!(stripe.border_widths, expected);
                    }
                })
                .expect("lyrics test window");
            }
        }
    }

    #[test]
    fn timestamps_use_centisecond_lrc_format() {
        assert_eq!(format_timestamp(0), "[00:00.00]");
        assert_eq!(format_timestamp(1_583), "[00:01.58]");
        assert_eq!(format_timestamp(65_430), "[01:05.43]");
        assert_eq!(format_timestamp(-10), "[00:00.00]");
    }

    struct ViewerLocaleHost;

    impl rv_plugin_api::HostServices for ViewerLocaleHost {
        fn locale(&self, _cx: &App) -> rv_core::Locale {
            rv_core::Locale::EnUs
        }

        fn app(&self, _cx: &App) -> std::sync::Arc<rv_app::AppService> {
            unreachable!()
        }
        fn tokio(&self, _cx: &App) -> tokio::runtime::Handle {
            unreachable!()
        }
        fn theme(&self, _cx: &App) -> MonoTheme {
            unreachable!()
        }
        fn is_rtl(&self, _cx: &App) -> bool {
            false
        }
        fn note_text_editing(&self, _active: bool, _cx: &mut App) {}
        fn pane_size(
            &self,
            _tab_id: &str,
            _window: &Window,
            _cx: &App,
        ) -> gpui_kit::Size<gpui_kit::Pixels> {
            unreachable!()
        }
        fn cover_thumbnail(
            &self,
            _track_id: i64,
            _cover_hash: Option<&str>,
            _cx: &mut App,
        ) -> Option<std::sync::Arc<gpui_kit::RenderImage>> {
            None
        }
        fn cover_full(
            &self,
            _track_id: i64,
            _cover_hash: Option<&str>,
            _cx: &mut App,
        ) -> rv_plugin_api::CoverLoad {
            unreachable!()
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
        fn events(&self, _cx: &App) -> gpui_kit::Entity<rv_plugin_api::HostEventBus> {
            unreachable!()
        }
        fn notify_plugin_settings_changed(&self, _plugin: &'static str, _cx: &mut App) {}
        fn tab(&self, _tab_id: &str, _cx: &App) -> Option<rv_core::TabRecord> {
            None
        }
        fn set_tab_state(&self, _tab_id: &str, _state: serde_json::Value, _cx: &mut App) {}
        fn set_tab_state_quiet(&self, _tab_id: &str, _state: serde_json::Value, _cx: &mut App) {}
        fn set_tab_state_and_title(
            &self,
            _tab_id: &str,
            _state: serde_json::Value,
            _title: Option<String>,
            _cx: &mut App,
        ) {
        }
        fn set_tab_title(&self, _tab_id: &str, _title: Option<String>, _cx: &mut App) {}
        fn drafts_changed(&self, _cx: &mut App) {}
        fn has_running_tab(&self, _entry_id: &str, _run_id: &str, _cx: &App) -> bool {
            false
        }
        fn rebind_tab_run_id(&self, _tab_id: &str, _new_run_id: String, _cx: &mut App) -> bool {
            false
        }
        fn launch_default(&self, _entry_id: &'static str, _cx: &mut App) {}
        fn close_tab(&self, _tab_id: &str, _cx: &mut App) {}
        fn tab_visibility(&self, _tab_id: &str, _cx: &App) -> rv_plugin_api::TabVisibility {
            rv_plugin_api::TabVisibility::Visible
        }
        fn acquire_keep_alive(
            &self,
            _tab_id: &str,
            _kind: rv_plugin_api::KeepAliveKind,
            _ttl: std::time::Duration,
            _cx: &mut App,
        ) -> rv_plugin_api::KeepAliveId {
            unreachable!()
        }
        fn renew_keep_alive(
            &self,
            _id: rv_plugin_api::KeepAliveId,
            _ttl: std::time::Duration,
            _cx: &mut App,
        ) -> bool {
            false
        }
        fn release_keep_alive(&self, _id: rv_plugin_api::KeepAliveId, _cx: &mut App) {}
        fn register_tab_task(
            &self,
            _tab_id: &str,
            _abort: tokio::task::AbortHandle,
            _cancel: Option<Box<dyn FnOnce() + Send>>,
            _keep_alive: Option<rv_plugin_api::KeepAliveId>,
            _cx: &mut App,
        ) -> u64 {
            0
        }
        fn unregister_tab_task(&self, _task_id: u64, _cx: &mut App) {}
        fn worklists(&self, _cx: &App) -> Vec<rv_core::WorklistSummary> {
            Vec::new()
        }
        fn active_worklist_id(&self, _cx: &App) -> Option<i64> {
            None
        }
        fn selected_track_ids(&self, _cx: &App) -> std::sync::Arc<[i64]> {
            std::sync::Arc::from([])
        }
        fn active_track_id(&self, _cx: &App) -> Option<i64> {
            None
        }
        fn cached_track_title(&self, _track_id: i64, _cx: &App) -> Option<String> {
            None
        }
        fn locate_track(&self, _track_id: i64, _worklist_id: Option<i64>, _cx: &mut App) {}
        fn import_paths_to_worklist(
            &self,
            _paths: Vec<String>,
            _worklist_id: Option<i64>,
            _cx: &mut App,
        ) {
        }
        fn reload_library(&self, _cx: &mut App) {}
        fn last_edit_batch_id(&self, _cx: &App) -> Option<i64> {
            None
        }
        fn set_last_edit_batch_id(&self, _id: Option<i64>, _cx: &mut App) {}
        fn reload_after_write(&self, _cx: &mut App) {}
        fn modal_open(&self, _cx: &App) -> bool {
            false
        }
        fn open_settings_page(&self, _plugin: &'static str, _page: &'static str, _cx: &mut App) {}
        fn bump_ai_catalog(&self, _cx: &mut App) {}
        fn native_dialogs_enabled(&self, _cx: &App) -> bool {
            false
        }
        fn player(&self, _cx: &App) -> rv_plugin_api::PlayerSnapshot {
            rv_plugin_api::PlayerSnapshot::default()
        }
        fn seek_or_play_track(&self, _track_id: i64, _seconds: f64, _cx: &mut App) {}
        fn run_plugin_command(
            &self,
            _plugin: &'static str,
            _command: &'static str,
            _invocation: rv_plugin_api::Invocation,
            _cx: &mut App,
        ) {
        }
        fn push_toast(
            &self,
            _message: String,
            _tone: rv_ui_kit::components::ToastTone,
            _cx: &mut App,
        ) {
        }
        fn track_menu_items(
            &self,
            _ctx: &rv_plugin_api::MenuContext,
            _cx: &App,
        ) -> Vec<rv_plugin_api::ResolvedTrackMenuItem> {
            Vec::new()
        }
        fn set_selection(
            &self,
            _worklist_id: Option<i64>,
            _selected_ids: std::sync::Arc<[i64]>,
            _active_id: Option<i64>,
            _cx: &mut App,
        ) {
        }
        fn search_query(&self, _cx: &App) -> Option<SharedString> {
            None
        }
    }

    struct EmptyNoLyricsHarness {
        with_import: bool,
        edit_clicks: Rc<std::cell::Cell<usize>>,
    }

    impl Render for EmptyNoLyricsHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tab_id = SharedString::from("empty-test");
            let scroll = ScrollHandle::new();
            let host = PluginHost::new(Rc::new(ViewerLocaleHost), None);
            let props = ViewerProps {
                tab_id: &tab_id,
                track_id: Some(42),
                loaded: None,
                groups: &[],
                active_index: None,
                config: LyricsConfig::default(),
                doc_offset_ms: 0,
                scroll_handle: &scroll,
                show_return_pill: false,
                narrow: false,
                load_error: None,
                loading: false,
            };
            let edit_clicks = self.edit_clicks.clone();
            let callbacks = ViewerCallbacks {
                on_seek_secs: Rc::new(|_, _, _| {}),
                on_return_active: Rc::new(|_, _| {}),
                on_manual_scroll: Rc::new(|_, _| {}),
                on_start_edit: Rc::new(move |_, _| {
                    edit_clicks.set(edit_clicks.get() + 1);
                }),
                on_import_lrc: self
                    .with_import
                    .then(|| Rc::new(|_: &mut Window, _: &mut App| {}) as ViewerAction),
            };
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
            div()
                .size_full()
                .child(render_viewer(props, callbacks, &host, &theme, cx))
        }
    }

    #[gpui_kit::test]
    fn empty_no_lyrics_omits_import_and_uses_live_copy_when_import_is_absent(
        cx: &mut TestAppContext,
    ) {
        let edit_clicks = Rc::new(std::cell::Cell::new(0));
        cx.update(gpui_kit::init);
        let (window, view) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| EmptyNoLyricsHarness {
                with_import: false,
                edit_clicks: edit_clicks.clone(),
            })
        });
        assert_eq!(empty_no_lyrics_desc_key(false), "lyrics.live.noLyricsDesc");
        assert_eq!(empty_no_lyrics_desc_key(true), "lyrics.empty.noLyricsDesc");
        let (live_desc, track_desc) = cx.read(|cx| {
            let host = PluginHost::new(Rc::new(ViewerLocaleHost), None);
            (
                host.t("lyrics.live.noLyricsDesc", cx),
                host.t("lyrics.empty.noLyricsDesc", cx),
            )
        });
        assert_ne!(live_desc, track_desc);
        assert!(!live_desc.contains(".lrc") || !live_desc.contains("Import"));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("lyrics-empty-no-lyrics").is_some());
            assert!(window.try_find("lyrics-empty-edit").is_some());
            assert!(
                window.try_find("lyrics-empty-import").is_none(),
                "live empty state must omit lyrics-empty-import"
            );
            window.click("lyrics-empty-edit", cx);
        })
        .expect("live empty state");
        assert_eq!(edit_clicks.get(), 1);

        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.with_import = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("lyrics-empty-no-lyrics").is_some());
            assert!(window.try_find("lyrics-empty-edit").is_some());
            assert!(
                window.try_find("lyrics-empty-import").is_some(),
                "track empty state keeps lyrics-empty-import"
            );
        })
        .expect("track empty state");
    }
}
