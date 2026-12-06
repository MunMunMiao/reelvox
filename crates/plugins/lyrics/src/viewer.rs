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

/// Viewer interactions owned by the caller.
pub(crate) struct ViewerCallbacks {
    pub on_seek_secs: Rc<dyn Fn(f64, &mut Window, &mut App)>,
    pub on_return_active: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_manual_scroll: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_start_edit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_import_lrc: Rc<dyn Fn(&mut Window, &mut App)>,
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
    let import = MonoButton::new("lyrics-empty-import", host.t("lyrics.empty.importLrc", cx))
        .variant(MonoButtonVariant::Ghost)
        .size(MonoButtonSize::Sm)
        .build(theme, cx)
        .on_click({
            let on_import_lrc = callbacks.on_import_lrc.clone();
            move |_, window, cx| on_import_lrc(window, cx)
        });
    EmptyState::new(
        "lyrics-empty-no-lyrics",
        IconName::Captions,
        host.t("lyrics.empty.noLyricsTitle", cx),
        host.t("lyrics.empty.noLyricsDesc", cx),
        *theme,
    )
    .density(EmptyDensity::Panel)
    .action(
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(metrics::SPACE_8)
            .child(edit)
            .child(import),
    )
    .into_any_element()
}

fn lyrics_body(
    props: &ViewerProps<'_>,
    callbacks: &ViewerCallbacks,
    loaded: &LoadedLyrics,
    pad: gpui_kit::Pixels,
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
    use rv_core::ThemePreference;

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
                on_import_lrc: Rc::new(|_, _| {}),
            };
            let theme = MonoTheme::resolve(ThemePreference::Dark, true);
            div()
                .size_full()
                .child(synced_row(0, &group, &props, &callbacks, &theme, cx))
        }
    }

    #[gpui_kit::test]
    fn active_stripe_mirrors_without_changing_row_geometry(cx: &mut TestAppContext) {
        let (window, view) = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, |_, cx| {
                cx.new(|_| SyncedRowHarness { active: false })
            })
            .expect("lyrics test window")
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
                        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
                        let stripe = window
                            .painted_quads()
                            .into_iter()
                            .find(|quad| {
                                quad.bounds == bounds.scale(scale)
                                    && quad.border_color == theme.accent
                            })
                            .expect("active lyric accent stripe");
                        let mut expected = gpui_kit::Edges::all(px(0.).scale(scale));
                        if direction.is_rtl() {
                            expected.right = metrics::SPACE_2.scale(scale);
                        } else {
                            expected.left = metrics::SPACE_2.scale(scale);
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
}
