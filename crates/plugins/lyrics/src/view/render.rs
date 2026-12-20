//! Continuous Write-First (`1 · 写词`) + Tap-Sync (`2 · 打轴`) editor rendering for [`TrackLyricsView`].

use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement, Window, div, px};
use rv_audio::PlayerStatus;
use rv_components::{ControlSize, MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::{SEEK_STEP_SECS, TrackLyricsView, action, window_action};
use crate::chrome::LyricsViewerHost as _;
use crate::editor_raw::{
    SaveBarHandlers, SaveBarProps, WriteStepHandlers, render_save_bar, render_write_step,
};
use crate::editor_tap::{TapEditorProps, TapHandlers, render_tap_editor};
use crate::state::EditorStep;

impl TrackLyricsView {
    pub(super) fn render_editor_mode(
        &self,
        window: &Window,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &self.viewer.host;
        let Some(draft) = self.draft.as_ref() else {
            let empty_key = if self.viewer.loading {
                "lyrics.loading"
            } else {
                "lyrics.editor.tapEmpty"
            };
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_16)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(host.t(empty_key, cx))
                .into_any_element();
        };
        let entity = cx.entity();

        let step_tabs = MonoSegmentedTabs::new("lyrics-step-tabs", *theme)
            .size(ControlSize::Compact)
            .selected_index(match self.editor_step {
                EditorStep::Write => 0,
                EditorStep::Sync => 1,
            })
            .tab(
                MonoSegmentedTab::new(host.t("lyrics.editor.stepWrite", cx))
                    .id("lyrics-step-write"),
            )
            .tab(MonoSegmentedTab::new(host.t("lyrics.editor.stepSync", cx)).id("lyrics-step-sync"))
            .on_select({
                let entity = entity.clone();
                move |index, window, cx| {
                    let step = if index == 0 {
                        EditorStep::Write
                    } else {
                        EditorStep::Sync
                    };
                    entity.update(cx, |view, cx| view.set_editor_step(step, window, cx));
                }
            });

        let mut body = div()
            .id("lyrics-editor-body")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6)
            .child(step_tabs);

        match self.editor_step {
            EditorStep::Write => {
                let handlers = WriteStepHandlers {
                    on_import: action(entity.clone(), |view, cx| view.import_file(cx)),
                    on_clean_blank_lines: action(entity.clone(), |view, cx| {
                        view.clean_blank_lines(cx);
                    }),
                    on_export: action(entity.clone(), |view, cx| view.export_file(cx)),
                    on_enter_sync: window_action(entity.clone(), |view, window, cx| {
                        view.set_editor_step(EditorStep::Sync, window, cx);
                    }),
                };
                body = body.child(render_write_step(
                    &self.textarea,
                    draft.has_any_timestamps(),
                    handlers,
                    theme,
                    host,
                    cx,
                ));
            }
            EditorStep::Sync => {
                let handlers = TapHandlers {
                    on_tap_now: action(entity.clone(), |view, cx| view.tap_now(cx)),
                    on_backspace_stamp: action(entity.clone(), |view, cx| {
                        view.backspace_stamp(cx);
                    }),
                    on_toggle_play: action(entity.clone(), |view, cx| view.toggle_play(cx)),
                    on_rewind: action(entity.clone(), |view, cx| {
                        view.seek_relative(-SEEK_STEP_SECS, cx);
                    }),
                    on_forward: action(entity.clone(), |view, cx| {
                        view.seek_relative(SEEK_STEP_SECS, cx);
                    }),
                    on_set_speed_slow: Rc::new({
                        let entity = entity.clone();
                        move |slow, _, cx| {
                            entity.update(cx, |view, cx| view.set_tap_speed_slow(slow, cx));
                        }
                    }),
                    on_nudge: Rc::new({
                        let entity = entity.clone();
                        move |steps, _, cx| {
                            entity.update(cx, |view, cx| view.nudge(steps, cx));
                        }
                    }),
                    on_sort: action(entity.clone(), |view, cx| view.sort_lines(cx)),
                    on_bake_offset: action(entity.clone(), |view, cx| view.bake_offset(cx)),
                    on_select_line: Rc::new({
                        let entity = entity.clone();
                        move |index, _, cx| {
                            entity.update(cx, |view, cx| view.select_line(index, cx));
                        }
                    }),
                    on_seek_line: Rc::new({
                        let entity = entity.clone();
                        move |index, _, cx| {
                            entity.update(cx, |view, cx| view.seek_line(index, cx));
                        }
                    }),
                    on_move: Rc::new({
                        let entity = entity.clone();
                        move |delta, _, cx| {
                            entity.update(cx, |view, cx| view.move_selection(delta, cx));
                        }
                    }),
                    on_begin_inline_edit: Rc::new({
                        let entity = entity.clone();
                        move |index, window, cx| {
                            entity.update(cx, |view, cx| view.begin_inline_edit(index, window, cx));
                        }
                    }),
                    on_commit_inline_edit: window_action(entity.clone(), |view, window, cx| {
                        view.commit_inline_edit(window, cx);
                    }),
                    on_cancel_inline_edit: window_action(entity.clone(), |view, window, cx| {
                        view.cancel_inline_edit(window, cx);
                    }),
                };
                let player = host.services().player(cx);
                let matching_track = player.track_id() == self.viewer_track_id();
                let playing = player.status == PlayerStatus::Playing && matching_track;
                let (current_time_s, duration_s) = self.displayed_audition_time(cx);
                let progress_disabled = self.viewer_track_id().is_none() || duration_s <= 0.0;
                let tap_speed_locked = self.is_direct_pass_locked(cx);

                body = body.child(render_tap_editor(
                    TapEditorProps {
                        lines: &draft.doc.lines,
                        selected: draft.selected_line,
                        editing_line: self.editing_line,
                        inline_input: &self.inline_line_input,
                        progress_slider: &self.tap_progress_slider,
                        progress_disabled,
                        current_time_s,
                        duration_s,
                        playing,
                        tap_speed_slow: self.tap_speed_slow,
                        tap_speed_locked,
                        precision: draft.precision,
                        doc_offset_ms: draft.doc.offset_ms,
                        preview_offset_ms: i64::from(self.state.config.offset_ms),
                    },
                    &self.tap_focus,
                    self.tap_focus.is_focused(window),
                    handlers,
                    theme,
                    host,
                    cx,
                ));
            }
        }

        let plan = self.write_plan();
        let dirty = draft.is_dirty();
        body.child(render_save_bar(
            SaveBarProps {
                plan: plan.as_ref(),
                dirty,
                saving: self.saving,
            },
            SaveBarHandlers {
                on_revert: action(entity.clone(), |view, cx| view.revert(cx)),
                on_exit: action(entity.clone(), |view, cx| view.exit_edit(cx)),
                on_save: window_action(entity, |view, window, cx| {
                    if view.editing_line.is_some() {
                        view.commit_inline_edit(window, cx);
                    }
                    view.save(cx);
                }),
            },
            theme,
            host,
            cx,
        ))
        .into_any_element()
    }
}
