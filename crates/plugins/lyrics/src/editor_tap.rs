//! Step `2 · 打轴` tap-to-sync workbench: inline audition transport strip (`Play/Pause`,
//! progress [`TrackSlider`], `-3s / +3s`, `0.75x / 1.0x` tap-speed toggle) and focusable
//! line list (`Space` stamp & advance, `Backspace` clear & step back, `← / →` `±0.10s` nudge,
//! and inline line text typo editing preserving all timestamps).

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, ParentElement,
    Pixels, SharedString, Styled, Window, div, px,
};
use rv_components::{
    ControlSize, InputState, MonoButton, MonoButtonVariant, MonoInput, MonoSegmentedTab,
    MonoSegmentedTabs, SliderState, SurfaceCard, TrackSlider, TrackSliderTone,
};
use rv_core::LrcTimestampPrecision;
use rv_media::lyrics::LrcLine;
use rv_plugin_api::PluginHost;
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

const PROGRESS_MIN_W: Pixels = px(96.);

/// Callbacks the tap-sync workbench invokes on the owning view.
pub(crate) struct TapHandlers {
    pub on_tap_now: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_backspace_stamp: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_play: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_rewind: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_forward: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_set_speed_slow: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_nudge: Rc<dyn Fn(i64, &mut Window, &mut App)>,
    pub on_sort: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_bake_offset: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_line: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_seek_line: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_move: Rc<dyn Fn(isize, &mut Window, &mut App)>,
    pub on_begin_inline_edit: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_commit_inline_edit: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_cancel_inline_edit: Rc<dyn Fn(&mut Window, &mut App)>,
}

/// Snapshot of state rendered by Step `2 · 打轴`.
pub(crate) struct TapEditorProps<'a> {
    pub lines: &'a [LrcLine],
    pub selected: usize,
    pub editing_line: Option<usize>,
    pub inline_input: &'a Entity<InputState>,
    pub progress_slider: &'a Entity<SliderState>,
    pub progress_disabled: bool,
    pub current_time_s: f64,
    pub duration_s: f64,
    pub playing: bool,
    pub tap_speed_slow: bool,
    pub tap_speed_locked: bool,
    pub precision: LrcTimestampPrecision,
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
    let time_readout = format!(
        "{} / {}",
        format_audition_clock(props.current_time_s),
        format_audition_clock(props.duration_s)
    );
    let speed_slow = props.tap_speed_slow && !props.tap_speed_locked;
    let speed_tabs = MonoSegmentedTabs::new("lyrics-tap-speed-tabs", *theme)
        .accessibility_label(host.t("lyrics.editor.tapSpeedLabel", cx))
        .size(ControlSize::Compact)
        .selected_index(usize::from(speed_slow))
        .tab(
            MonoSegmentedTab::new(host.t("lyrics.editor.tapSpeedNormal", cx))
                .id("lyrics-tap-speed-normal"),
        )
        .tab(
            MonoSegmentedTab::new(host.t("lyrics.editor.tapSpeedSlow", cx))
                .id("lyrics-tap-speed-toggle")
                .disabled(props.tap_speed_locked),
        )
        .on_select({
            let handler = handlers.on_set_speed_slow.clone();
            move |ix, window, cx| handler(ix == 1, window, cx)
        });
    let transport_strip = SurfaceCard::subtle(*theme)
        .id("lyrics-tap-transport")
        .px(metrics::SPACE_8)
        .py(metrics::SPACE_6)
        .rounded(metrics::RADIUS_SM)
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_6)
        .child(
            MonoButton::icon_only(
                "lyrics-tap-play-toggle",
                if props.playing {
                    IconName::Pause
                } else {
                    IconName::Play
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
            .variant(MonoButtonVariant::Primary)
            .size(ControlSize::Default)
            .build(theme, cx)
            .rounded(metrics::RADIUS_FULL)
            .on_click({
                let handler = handlers.on_toggle_play.clone();
                move |_, window, cx| handler(window, cx)
            }),
        )
        .child(
            div()
                .id("lyrics-tap-time-readout")
                .test_support()
                .flex_shrink_0()
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_2XS)
                .text_color(theme.fg_2)
                .child(time_readout.clone().test_text(time_readout)),
        )
        .child(
            TrackSlider::new(
                "lyrics-tap-progress",
                props.progress_slider,
                host.t("lyrics.editor.progressLabel", cx),
                *theme,
            )
            .tone(TrackSliderTone::Playback)
            .disabled(props.progress_disabled)
            .min_width(PROGRESS_MIN_W)
            .flex_1(),
        )
        .child(
            MonoButton::new("lyrics-tap-rewind", host.t("lyrics.editor.rewind3s", cx))
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_rewind.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(
            MonoButton::new("lyrics-tap-forward", host.t("lyrics.editor.forward3s", cx))
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_forward.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(speed_tabs);

    let mut toolbar = div()
        .id("lyrics-tap-toolbar")
        .flex_row_dir(cx)
        .flex_wrap()
        .items_center()
        .gap(metrics::SPACE_4)
        .py(metrics::SPACE_4)
        .child(
            MonoButton::new("lyrics-tap-now", host.t("lyrics.editor.tapNow", cx))
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_tap_now.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        )
        .child(
            MonoButton::new(
                "lyrics-tap-clear-time",
                host.t("lyrics.editor.clearTime", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_backspace_stamp.clone();
                move |_, window, cx| handler(window, cx)
            }),
        )
        .child(
            MonoButton::new(
                "lyrics-tap-nudge-minus",
                host.t("lyrics.editor.nudgeMinus", cx),
            )
            .variant(MonoButtonVariant::Ghost)
            .size(ControlSize::Compact)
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
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_nudge.clone();
                move |_, window, cx| handler(1, window, cx)
            }),
        )
        .child(
            MonoButton::new("lyrics-raw-sort", host.t("lyrics.editor.sortByTime", cx))
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click({
                    let handler = handlers.on_sort.clone();
                    move |_, window, cx| handler(window, cx)
                }),
        );

    if props.doc_offset_ms != 0 || props.preview_offset_ms != 0 {
        toolbar = toolbar.child(
            MonoButton::new(
                "lyrics-tap-bake-offset",
                host.t("lyrics.editor.bakeOffset", cx),
            )
            .variant(MonoButtonVariant::Subtle)
            .size(ControlSize::Compact)
            .build(theme, cx)
            .on_click({
                let handler = handlers.on_bake_offset.clone();
                move |_, window, cx| handler(window, cx)
            }),
        );
    }

    let key_handlers = handlers.clone_for_keys();
    let inline_active = props.editing_line.is_some();
    let selected_idx = props.selected;
    let mut inner_list = div()
        .id("lyrics-tap-list")
        .test_support()
        .track_focus(tap_focus)
        .key_context("lyrics-tap")
        .size_full()
        .min_h(px(0.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_1)
        .p(metrics::SPACE_2)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if inline_active {
                return;
            }
            let key = event.keystroke.key.to_ascii_lowercase();
            let unmodified = !event.keystroke.modifiers.modified();
            match key.as_str() {
                "up" | "arrowup" => (key_handlers.on_move)(-1, window, cx),
                "down" | "arrowdown" => (key_handlers.on_move)(1, window, cx),
                "space" | " " if unmodified => (key_handlers.on_tap_now)(window, cx),
                "backspace" if unmodified => (key_handlers.on_backspace_stamp)(window, cx),
                "left" | "arrowleft" if unmodified => (key_handlers.on_nudge)(-1, window, cx),
                "right" | "arrowright" if unmodified => (key_handlers.on_nudge)(1, window, cx),
                "enter" if unmodified => {
                    (key_handlers.on_begin_inline_edit)(selected_idx, window, cx);
                }
                _ => {}
            }
        });

    if props.lines.is_empty() {
        inner_list = inner_list.child(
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
        );
    } else {
        inner_list =
            inner_list.children(props.lines.iter().enumerate().map(|(index, line)| {
                render_tap_row(index, line, &props, &handlers, theme, host, cx)
            }));
    }

    let card = SurfaceCard::recessed(*theme)
        .flex_1()
        .min_h(px(0.))
        .rounded(metrics::RADIUS_SM)
        .when(focused, |card| card.border_override(theme.focus))
        .child(inner_list);

    div()
        .id("lyrics-tap-editor")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics::SPACE_2)
        .child(transport_strip)
        .child(toolbar)
        .child(card)
        .into_any_element()
}

fn render_tap_row(
    index: usize,
    line: &LrcLine,
    props: &TapEditorProps<'_>,
    handlers: &TapHandlers,
    theme: &MonoTheme,
    host: &PluginHost,
    cx: &App,
) -> AnyElement {
    let selected = index == props.selected;
    let is_editing = props.editing_line == Some(index);
    let select = handlers.on_select_line.clone();
    let seek = handlers.on_seek_line.clone();

    let time_badge = div()
        .id(SharedString::from(format!("lyrics-tap-time-{index}")))
        .test_support()
        .flex_shrink_0()
        .font_family(mono_font_family(cx))
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(if line.time_ms.is_some() {
            theme.accent
        } else {
            theme.fg_3
        })
        .child({
            let label = format_time_ms(line.time_ms, props.precision);
            label.clone().test_text(label)
        })
        .on_click(move |event, window, cx| {
            if event.click_count() >= 2 {
                seek(index, window, cx);
            }
        });

    let mut row = div()
        .id(SharedString::from(format!("lyrics-tap-row-{index}")))
        .test_support()
        .flex_row_dir(cx)
        .items_center()
        .gap(metrics::SPACE_8)
        .px(metrics::SPACE_6)
        .py(metrics::SPACE_2)
        .rounded(metrics::RADIUS_SM)
        .when(!is_editing, |row| {
            row.cursor_pointer()
                .on_click(move |_, window, cx| select(index, window, cx))
        })
        .when(selected, |row| row.bg(theme.bg_sel))
        .child(time_badge);

    if is_editing {
        let on_commit = handlers.on_commit_inline_edit.clone();
        let on_cancel = handlers.on_cancel_inline_edit.clone();
        let on_cancel_key = handlers.on_cancel_inline_edit.clone();
        row = row
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .on_key_down(move |event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key.eq_ignore_ascii_case("escape") {
                            on_cancel_key(window, cx);
                        }
                    })
                    .child(
                        MonoInput::new(props.inline_input, *theme)
                            .id("lyrics-tap-inline-input")
                            .size(ControlSize::Compact)
                            .aria_label(host.t("lyrics.editor.editLine", cx))
                            .w_full(),
                    ),
            )
            .child(
                MonoButton::new(
                    "lyrics-tap-inline-save",
                    host.t("lyrics.editor.editLineSave", cx),
                )
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click(move |_, window, cx| on_commit(window, cx)),
            )
            .child(
                MonoButton::new(
                    "lyrics-tap-inline-cancel",
                    host.t("lyrics.editor.editLineCancel", cx),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click(move |_, window, cx| on_cancel(window, cx)),
            );
    } else {
        let begin_edit_dbl = handlers.on_begin_inline_edit.clone();
        let begin_edit_btn = handlers.on_begin_inline_edit.clone();
        row = row.child(
            div()
                .id(SharedString::from(format!("lyrics-tap-text-{index}")))
                .test_support()
                .min_w(px(0.))
                .flex_1()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(if selected { theme.fg } else { theme.fg_2 })
                .when(selected, |text| text.font_weight(FontWeight::MEDIUM))
                .text_start(cx)
                .on_click(move |event, window, cx| {
                    if event.click_count() >= 2 {
                        begin_edit_dbl(index, window, cx);
                    }
                })
                .child(line.text.clone().test_text(line.text.clone())),
        );
        if selected {
            row = row.child(
                MonoButton::icon_only(
                    SharedString::from(format!("lyrics-tap-edit-line-{index}")),
                    IconName::Pencil,
                    host.t("lyrics.editor.editLine", cx),
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(theme, cx)
                .on_click(move |_, window, cx| begin_edit_btn(index, window, cx)),
            );
        }
    }

    row.into_any_element()
}

impl TapHandlers {
    fn clone_for_keys(&self) -> KeyHandlers {
        KeyHandlers {
            on_move: self.on_move.clone(),
            on_tap_now: self.on_tap_now.clone(),
            on_backspace_stamp: self.on_backspace_stamp.clone(),
            on_nudge: self.on_nudge.clone(),
            on_begin_inline_edit: self.on_begin_inline_edit.clone(),
        }
    }
}

struct KeyHandlers {
    on_move: Rc<dyn Fn(isize, &mut Window, &mut App)>,
    on_tap_now: Rc<dyn Fn(&mut Window, &mut App)>,
    on_backspace_stamp: Rc<dyn Fn(&mut Window, &mut App)>,
    on_nudge: Rc<dyn Fn(i64, &mut Window, &mut App)>,
    on_begin_inline_edit: Rc<dyn Fn(usize, &mut Window, &mut App)>,
}

fn format_audition_clock(seconds: f64) -> String {
    let clamped = if seconds.is_finite() && seconds > 0.0 {
        seconds
    } else {
        0.0
    };
    let total = clamped.floor() as u64;
    let mins = total / 60;
    let secs = total % 60;
    format!("{mins:02}:{secs:02}")
}

fn format_time_ms(time_ms: Option<i64>, precision: LrcTimestampPrecision) -> String {
    let Some(time_ms) = time_ms else {
        return match precision {
            LrcTimestampPrecision::TwoDigits => "[--:--.--]".to_owned(),
            LrcTimestampPrecision::ThreeDigits => "[--:--.---]".to_owned(),
        };
    };
    let time_ms = time_ms.max(0);
    let minutes = time_ms / 60_000;
    let seconds = (time_ms % 60_000) / 1_000;
    match precision {
        LrcTimestampPrecision::TwoDigits => {
            let centis = (time_ms % 1_000) / 10;
            format!("[{minutes:02}:{seconds:02}.{centis:02}]")
        }
        LrcTimestampPrecision::ThreeDigits => {
            let millis = time_ms % 1_000;
            format!("[{minutes:02}:{seconds:02}.{millis:03}]")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_timestamps_with_two_and_three_digit_precision() {
        assert_eq!(
            format_time_ms(None, LrcTimestampPrecision::TwoDigits),
            "[--:--.--]"
        );
        assert_eq!(
            format_time_ms(None, LrcTimestampPrecision::ThreeDigits),
            "[--:--.---]"
        );
        assert_eq!(
            format_time_ms(Some(65_438), LrcTimestampPrecision::TwoDigits),
            "[01:05.43]"
        );
        assert_eq!(
            format_time_ms(Some(65_438), LrcTimestampPrecision::ThreeDigits),
            "[01:05.438]"
        );
    }
}
