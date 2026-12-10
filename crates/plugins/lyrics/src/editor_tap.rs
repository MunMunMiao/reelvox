//! Tap-to-sync workbench: timestamp toolbar and the focusable lyric line list.

use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, FocusHandle, FontWeight, IntoElement, KeyDownEvent, ParentElement,
    SharedString, Styled, Window, div,
};
use rv_media::lyrics::LrcLine;
use rv_plugin_api::PluginHost;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, SurfaceCard};
use rv_ui_kit::theme::{MonoTheme, metrics};

/// Callbacks the workbench invokes; all mutate the owning view.
pub(crate) struct TapHandlers {
    pub on_tap_now: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_play: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_rewind: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_nudge: Rc<dyn Fn(i64, &mut Window, &mut App)>,
    pub on_clear_time: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_bake_offset: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_line: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_seek_line: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_move: Rc<dyn Fn(isize, &mut Window, &mut App)>,
}

/// The slate the workbench renders.
pub(crate) struct TapEditorProps<'a> {
    pub lines: &'a [LrcLine],
    pub selected: usize,
    pub playing: bool,
    pub doc_offset_ms: i64,
    pub preview_offset_ms: i64,
}

pub(crate) fn render_tap_editor(
    props: TapEditorProps<'_>,
    tap_focus: &FocusHandle,
    focused: bool,
    handlers: TapHandlers,
    theme: &MonoTheme,
    host: &PluginHost,
    cx: &App,
) -> AnyElement {
    let toolbar = div()
        .id("lyrics-tap-toolbar")
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_4)
        .pb(metrics::SPACE_6)
        .child(
            MonoButton::new("lyrics-tap-now", host.t("lyrics.editor.tapNow", cx))
                .variant(MonoButtonVariant::Primary)
                .size(MonoButtonSize::Xs)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_tap_now.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(
            MonoButton::icon_only(
                "lyrics-tap-play-toggle",
                if props.playing {
                    gpui_kit::assets::IconName::Pause
                } else {
                    gpui_kit::assets::IconName::Play
                },
                host.t(
                    if props.playing {
                        "lyrics.editor.pause"
                    } else {
                        "lyrics.editor.play"
                    },
                    cx,
                ),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_toggle_play.clone();
                move |_, window, cx| handler(window, cx)
            }),
        )
        .child(
            MonoButton::new("lyrics-tap-rewind", host.t("lyrics.editor.rewind3s", cx))
                .variant(MonoButtonVariant::Secondary)
                .size(MonoButtonSize::Xs)
                .icon(gpui_kit::assets::IconName::Rewind)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_rewind.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(
            MonoButton::new(
                "lyrics-tap-nudge-minus",
                host.t("lyrics.editor.nudgeMinus", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_nudge.clone();
                move |_, window, cx| handler(-1, window, cx)
            }),
        )
        .child(
            MonoButton::new(
                "lyrics-tap-nudge-plus",
                host.t("lyrics.editor.nudgePlus", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_nudge.clone();
                move |_, window, cx| handler(1, window, cx)
            }),
        )
        .child(
            MonoButton::new(
                "lyrics-tap-clear-time",
                host.t("lyrics.editor.clearTime", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_clear_time.clone();
                move |_, window, cx| handler(window, cx)
            }),
        );

    let toolbar = if props.doc_offset_ms != 0 || props.preview_offset_ms != 0 {
        toolbar.child(
            MonoButton::new(
                "lyrics-tap-bake-offset",
                host.t("lyrics.editor.bakeOffset", cx),
            )
            .variant(MonoButtonVariant::Subtle)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_bake_offset.clone();
                move |_, window, cx| handler(window, cx)
            }),
        )
    } else {
        toolbar
    };

    let key_handlers = handlers.clone_for_keys();
    let list = SurfaceCard::recessed(*theme)
        .id("lyrics-tap-list")
        .track_focus(tap_focus)
        .key_context("lyrics-tap")
        .flex_1()
        .min_h(gpui_kit::px(0.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_1)
        .rounded(metrics::RADIUS_SM)
        .when(focused, |card| card.border_override(theme.focus))
        .p(metrics::SPACE_2)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            let unmodified = !event.keystroke.modifiers.modified();
            match key {
                "up" | "arrowup" => (key_handlers.on_move)(-1, window, cx),
                "down" | "arrowdown" => (key_handlers.on_move)(1, window, cx),
                "space" if unmodified => (key_handlers.on_tap_now)(window, cx),
                _ => {}
            }
        });

    let list = if props.lines.is_empty() {
        list.child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_16)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .text_start(cx)
                .child(host.t("lyrics.editor.tapEmpty", cx)),
        )
    } else {
        list.children(props.lines.iter().enumerate().map(|(index, line)| {
            let selected = index == props.selected;
            let select = handlers.on_select_line.clone();
            let seek = handlers.on_seek_line.clone();
            div()
                .id(SharedString::from(format!("lyrics-tap-row-{index}")))
                .test_support()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_8)
                .px(metrics::SPACE_6)
                .py(metrics::SPACE_2)
                .rounded(metrics::RADIUS_SM)
                .cursor_pointer()
                .when(selected, |row| row.bg(theme.bg_sel))
                .on_click(move |_, window, cx| select(index, window, cx))
                .child(
                    div()
                        .id(SharedString::from(format!("lyrics-tap-time-{index}")))
                        .test_support()
                        .flex_shrink_0()
                        .font_family(rv_ui_kit::theme::mono_font_family(cx))
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(if line.time_ms.is_some() {
                            theme.accent
                        } else {
                            theme.fg_3
                        })
                        .child({
                            let label = format_time_ms(line.time_ms);
                            label.clone().test_text(label)
                        })
                        .on_click(move |event, window, cx| {
                            if event.click_count() >= 2 {
                                seek(index, window, cx);
                            }
                        }),
                )
                .child(
                    div()
                        .min_w(gpui_kit::px(0.))
                        .flex_1()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(if selected { theme.fg } else { theme.fg_2 })
                        .when(selected, |text| text.font_weight(FontWeight::MEDIUM))
                        .text_start(cx)
                        .child(line.text.clone().test_text(line.text.clone())),
                )
                .into_any_element()
        }))
    };

    div()
        .id("lyrics-tap-editor")
        .size_full()
        .flex()
        .flex_col()
        .child(toolbar)
        .child(list)
        .into_any_element()
}

impl TapHandlers {
    fn clone_for_keys(&self) -> KeyHandlers {
        KeyHandlers {
            on_move: self.on_move.clone(),
            on_tap_now: self.on_tap_now.clone(),
        }
    }
}

struct KeyHandlers {
    on_move: Rc<dyn Fn(isize, &mut Window, &mut App)>,
    on_tap_now: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn format_time_ms(time_ms: Option<i64>) -> String {
    let Some(time_ms) = time_ms else {
        return "[--:--.--]".to_owned();
    };
    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = (time_ms % 60_000) / 1_000;
    let centis = (time_ms % 1_000) / 10;
    format!("[{minutes:02}:{seconds:02}.{centis:02}]")
}
