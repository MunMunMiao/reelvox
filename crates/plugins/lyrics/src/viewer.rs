//! Read-only lyrics reading canvas: active-line highlight, bilingual pairs, click-to-seek,
//! hover-revealed right-aligned `mm:ss` timestamps via [`RevealActions`], clean unsynced text,
//! and the floating "return to current line" pill.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LayoutDirection, LogicalStyledExt as _, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, FontWeight, IntoElement, ParentElement, Pixels, Role, ScrollHandle,
    SharedString, Styled, Window, div, px,
};
use rv_components::{
    AlertBanner, AlertTone, ControlSize, EmptyDensity, EmptyState, Icon, MonoButton,
    MonoButtonVariant, RevealActions, StatusDot, StatusDotSize, SurfaceCard,
};
use rv_media::lyrics::{LoadedLyrics, LrcDisplayGroup, LyricsKind};
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use crate::state::{LyricsAlign, LyricsConfig};

/// Instrumental gap threshold (`>= 6s`) before rendering the 3-dot interlude breathing indicator.
const INTERLUDE_GAP_MS: i64 = 6_000;
const ACTIVE_ACCENT_BAR_W: Pixels = px(3.);

/// Everything the viewer needs for one frame.
pub(crate) struct ViewerProps<'a> {
    pub tab_id: &'a SharedString,
    pub track_id: Option<i64>,
    pub loaded: Option<&'a LoadedLyrics>,
    pub groups: &'a [LrcDisplayGroup],
    pub active_index: Option<usize>,
    pub hovered_index: Option<usize>,
    pub config: LyricsConfig,
    pub doc_offset_ms: i64,
    pub play_ms: Option<i64>,
    pub playing: bool,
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
    pub on_hover_line: Rc<dyn Fn(usize, bool, &mut Window, &mut App)>,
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
        .size(ControlSize::Default)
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
            .size(ControlSize::Default)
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

fn has_long_intro_interlude(props: &ViewerProps<'_>) -> bool {
    if props.active_index.is_some() {
        return false;
    }
    let Some(play_ms) = props.play_ms else {
        return false;
    };
    let Some(first_ms) = props.groups.first().and_then(|g| g.time_ms) else {
        return false;
    };
    let offset_ms = props.doc_offset_ms + i64::from(props.config.offset_ms);
    let effective_first = first_ms.saturating_sub(offset_ms).max(0);
    effective_first >= INTERLUDE_GAP_MS && play_ms < effective_first
}

fn has_long_interlude_after(groups: &[LrcDisplayGroup], active_idx: usize) -> bool {
    let Some(curr_ms) = groups.get(active_idx).and_then(|g| g.time_ms) else {
        return false;
    };
    let Some(next_ms) = groups[active_idx + 1..].iter().find_map(|g| g.time_ms) else {
        return false;
    };
    next_ms.saturating_sub(curr_ms) >= INTERLUDE_GAP_MS
}

fn interlude_breathing_indicator(
    center: bool,
    playing: bool,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let opacities = [0.82_f32, 0.56, 0.34];
    let mut row = div()
        .id("lyrics-interlude-dots")
        .test_support()
        .role(Role::Status)
        .w_full()
        .px(metrics::SPACE_12)
        .py(metrics::SPACE_6)
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_6)
        .when(center, |this| this.justify_center())
        .when(!center, |this| this.justify_start());

    for (dot_idx, &alpha) in opacities.iter().enumerate() {
        row = row.child(
            StatusDot::new(
                SharedString::from(format!("lyrics-interlude-dot-{dot_idx}")),
                theme.accent.opacity(alpha),
            )
            .size(StatusDotSize::Sm)
            .pulse(playing),
        );
    }
    row.into_any_element()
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
    let center = props.config.align == LyricsAlign::Center;
    let show_intro_interlude = synced && has_long_intro_interlude(props);
    let interlude_after = synced
        .then_some(props.active_index)
        .flatten()
        .filter(|&idx| has_long_interlude_after(props.groups, idx));

    let mut items = Vec::with_capacity(props.groups.len() + 1);
    if show_intro_interlude {
        items.push(interlude_breathing_indicator(
            center,
            props.playing,
            theme,
            cx,
        ));
    }
    for (index, group) in props.groups.iter().enumerate() {
        if synced {
            items.push(synced_row(index, group, props, callbacks, theme, cx));
            if interlude_after == Some(index) {
                items.push(interlude_breathing_indicator(
                    center,
                    props.playing,
                    theme,
                    cx,
                ));
            }
        } else {
            items.push(unsynced_row(index, group, props, theme, cx));
        }
    }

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
                .children(items),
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
    let hovered = props.hovered_index == Some(index);
    let show_timestamp = hovered || props.config.show_timestamps;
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

    let mut text_col = div()
        .flex_1()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .when(center, |col| col.items_center().text_center())
        .when(!center, |col| col.items_start().text_start(cx))
        .child(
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
        text_col = text_col.child(
            div()
                .min_w(px(0.))
                .text_size(props.config.font_size.secondary_px())
                .text_color(if active { theme.accent } else { theme.fg_2 })
                .child(translation.clone().test_text(translation.clone())),
        );
    }

    let accent_bar = div()
        .id(SharedString::from(format!("lyrics-line-bar-{index}")))
        .test_support()
        .w(ACTIVE_ACCENT_BAR_W)
        .self_stretch()
        .flex_shrink_0()
        .rounded(metrics::RADIUS_FULL)
        .bg(if active {
            theme.accent
        } else {
            gpui_kit::transparent_black()
        });

    let on_hover = callbacks.on_hover_line.clone();
    let mut row = div()
        .id(format!("lyrics-line-{index}"))
        .test_support()
        .w_full()
        .min_w(px(0.))
        .px(metrics::SPACE_10)
        .py(metrics::SPACE_6)
        .rounded(metrics::RADIUS_SM)
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .when(!active && hovered, |row| row.bg(theme.bg_hover))
        .when(group.time_ms.is_some(), |row| row.cursor_pointer())
        .on_hover(move |&is_hovered, window, cx| {
            on_hover(index, is_hovered, window, cx);
        })
        .child(accent_bar)
        .child(text_col);

    if let Some(time_ms) = group.time_ms {
        let offset_ms = props.doc_offset_ms + i64::from(props.config.offset_ms);
        let effective_ms = time_ms.saturating_sub(offset_ms).max(0);
        let reveal = RevealActions::new(
            SharedString::from(format!("lyrics-line-reveal-{index}")),
            show_timestamp,
        )
        .immediate(props.config.show_timestamps)
        .flex_shrink_0()
        .when(show_timestamp, |bar| {
            bar.child(hover_timestamp_label(
                index,
                effective_ms,
                active,
                theme,
                cx,
            ))
        });
        row = row.child(reveal);

        let on_seek_secs = callbacks.on_seek_secs.clone();
        let secs = effective_ms as f64 / 1_000.0;
        row = row.on_click(move |_, window, cx| on_seek_secs(secs, window, cx));
    }

    row.into_any_element()
}

fn unsynced_row(
    index: usize,
    group: &LrcDisplayGroup,
    props: &ViewerProps<'_>,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let center = props.config.align == LyricsAlign::Center;
    let mut row = div()
        .id(format!("lyrics-line-{index}"))
        .test_support()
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
        .child(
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
    row.into_any_element()
}

fn hover_timestamp_label(
    index: usize,
    time_ms: i64,
    active: bool,
    theme: &MonoTheme,
    cx: &App,
) -> AnyElement {
    let label = format_hover_mm_ss(time_ms);
    if active {
        div()
            .id(SharedString::from(format!("lyrics-line-time-{index}")))
            .test_support()
            .font_family(mono_font_family(cx))
            .font_features(tabular_font_features())
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(theme.accent)
            .child(label.clone().test_text(label))
            .into_any_element()
    } else {
        SurfaceCard::subtle(*theme)
            .id(SharedString::from(format!("lyrics-line-time-{index}")))
            .rounded(metrics::RADIUS_FULL)
            .px(metrics::SPACE_6)
            .py(metrics::SPACE_2)
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_4)
            .child(Icon::new(IconName::Play).xsmall().text_color(theme.fg_2))
            .child(
                div()
                    .font_family(mono_font_family(cx))
                    .font_features(tabular_font_features())
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_2)
                    .child(label.clone().test_text(label)),
            )
            .into_any_element()
    }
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
    .size(ControlSize::Compact)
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

fn format_hover_mm_ss(time_ms: i64) -> String {
    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = (time_ms / 1_000) % 60;
    format!("{minutes:02}:{seconds:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, Render, TestAppContext};
    use rv_core::{ColorThemeId, ThemePreference};

    struct SyncedRowHarness {
        active: bool,
        hovered: bool,
    }

    impl Render for SyncedRowHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tab_id = SharedString::from("lyrics-test");
            let group = LrcDisplayGroup {
                time_ms: Some(65_430),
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
                hovered_index: self.hovered.then_some(0),
                config: LyricsConfig::default(),
                doc_offset_ms: 0,
                play_ms: None,
                playing: false,
                scroll_handle: &scroll,
                show_return_pill: false,
                narrow: false,
                load_error: None,
                loading: false,
            };
            let callbacks = ViewerCallbacks {
                on_seek_secs: Rc::new(|_, _, _| {}),
                on_hover_line: Rc::new(|_, _, _, _| {}),
                on_return_active: Rc::new(|_, _| {}),
                on_manual_scroll: Rc::new(|_, _| {}),
                on_start_edit: Rc::new(|_, _| {}),
                on_import_lrc: None,
            };
            let theme = MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true);
            div()
                .size_full()
                .child(synced_row(0, &group, &props, &callbacks, &theme, cx))
        }
    }

    #[gpui_kit::test]
    fn active_stripe_mirrors_without_changing_row_geometry(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, view) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| SyncedRowHarness {
                active: false,
                hovered: false,
            })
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
                            ColorThemeId::default(),
                            ThemePreference::Dark,
                            true,
                        );
                        let bar_bounds = window.find("lyrics-line-bar-0").bounds();
                        assert!(
                            (bar_bounds.size.width - ACTIVE_ACCENT_BAR_W).abs() <= px(0.5),
                            "active bar must be 3px wide, got {:?}",
                            bar_bounds.size.width
                        );
                        if direction.is_rtl() {
                            assert!(
                                bar_bounds.center().x > bounds.center().x,
                                "in RTL active accent bar mirrors to inline-start (right)"
                            );
                        } else {
                            assert!(
                                bar_bounds.center().x < bounds.center().x,
                                "in LTR active accent bar sits on inline-start (left)"
                            );
                        }
                        let painted_bar = window.painted_quads().into_iter().any(|quad| {
                            quad.bounds == bar_bounds.scale(scale)
                                && quad.background == theme.accent.into()
                        });
                        assert!(painted_bar, "active lyric 3px vermilion accent bar painted");
                    }
                })
                .expect("lyrics test window");
            }
        }
    }

    #[gpui_kit::test]
    fn synced_row_hides_timestamp_by_default_and_reveals_mm_ss_on_hover(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, view) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| SyncedRowHarness {
                active: false,
                hovered: false,
            })
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("lyrics-line-time-0").is_none());
            let painted: Vec<String> = texts(window)
                .into_iter()
                .map(|t| t.text().to_owned())
                .collect();
            assert!(!painted.iter().any(|t| t.contains("01:05")));
        })
        .expect("default hidden timestamp");

        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.hovered = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("lyrics-line-time-0").is_some());
            let painted: Vec<String> = texts(window)
                .into_iter()
                .map(|t| t.text().to_owned())
                .collect();
            assert!(painted.iter().any(|t| t == "01:05"));
        })
        .expect("hover revealed mm:ss");
    }

    #[test]
    fn hover_timestamps_use_mm_ss_format() {
        assert_eq!(format_hover_mm_ss(0), "00:00");
        assert_eq!(format_hover_mm_ss(1_583), "00:01");
        assert_eq!(format_hover_mm_ss(65_430), "01:05");
        assert_eq!(format_hover_mm_ss(-10), "00:00");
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
        fn push_toast(&self, _message: String, _tone: rv_components::ToastTone, _cx: &mut App) {}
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
        import_clicks: Rc<std::cell::Cell<usize>>,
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
                hovered_index: None,
                config: LyricsConfig::default(),
                doc_offset_ms: 0,
                play_ms: None,
                playing: false,
                scroll_handle: &scroll,
                show_return_pill: false,
                narrow: false,
                load_error: None,
                loading: false,
            };
            let edit_clicks = self.edit_clicks.clone();
            let import_clicks = self.import_clicks.clone();
            let callbacks = ViewerCallbacks {
                on_seek_secs: Rc::new(|_, _, _| {}),
                on_hover_line: Rc::new(|_, _, _, _| {}),
                on_return_active: Rc::new(|_, _| {}),
                on_manual_scroll: Rc::new(|_, _| {}),
                on_start_edit: Rc::new(move |_, _| {
                    edit_clicks.set(edit_clicks.get() + 1);
                }),
                on_import_lrc: self.with_import.then(|| {
                    Rc::new(move |_: &mut Window, _: &mut App| {
                        import_clicks.set(import_clicks.get() + 1);
                    }) as ViewerAction
                }),
            };
            let theme = MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true);
            div()
                .size_full()
                .child(render_viewer(props, callbacks, &host, &theme, cx))
        }
    }

    #[gpui_kit::test]
    fn empty_no_lyrics_renders_write_edit_and_import_lrc_actions(cx: &mut TestAppContext) {
        let edit_clicks = Rc::new(std::cell::Cell::new(0));
        let import_clicks = Rc::new(std::cell::Cell::new(0));
        cx.update(gpui_kit::init);
        let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| EmptyNoLyricsHarness {
                with_import: true,
                edit_clicks: edit_clicks.clone(),
                import_clicks: import_clicks.clone(),
            })
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("lyrics-empty-no-lyrics").is_some());
            assert!(window.try_find("lyrics-empty-edit").is_some());
            assert!(window.try_find("lyrics-empty-import").is_some());
            window.click("lyrics-empty-edit", cx);
            window.click("lyrics-empty-import", cx);
        })
        .expect("empty lyrics actions");
        assert_eq!(edit_clicks.get(), 1);
        assert_eq!(import_clicks.get(), 1);
    }

    #[test]
    fn interlude_gap_detection_requires_at_least_six_seconds() {
        let short_gap = vec![
            LrcDisplayGroup {
                time_ms: Some(1_000),
                primary: "A".into(),
                translation: None,
            },
            LrcDisplayGroup {
                time_ms: Some(6_900),
                primary: "B".into(),
                translation: None,
            },
        ];
        assert!(!has_long_interlude_after(&short_gap, 0));

        let long_gap = vec![
            LrcDisplayGroup {
                time_ms: Some(1_000),
                primary: "A".into(),
                translation: None,
            },
            LrcDisplayGroup {
                time_ms: Some(7_000),
                primary: "B".into(),
                translation: None,
            },
        ];
        assert!(has_long_interlude_after(&long_gap, 0));
        assert!(!has_long_interlude_after(&long_gap, 1));
    }
}
