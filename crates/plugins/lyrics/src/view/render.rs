//! Editor body rendering for [`TrackLyricsView`].
//!
//! A child module of `view` so the render helper reads the view's draft state and calls its
//! actions without widening field visibility.

use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement, Window, div, px};
use rv_audio::PlayerStatus;
use rv_media::lyrics::LyricsKind;
use rv_ui_kit::components::{MonoButtonSize, MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::{TrackLyricsView, action};
use crate::chrome::LyricsViewerHost as _;
use crate::editor_raw::{
    SaveBarHandlers, SaveBarProps, TextEditorHandlers, render_save_bar, render_text_editor,
};
use crate::editor_tap::{TapEditorProps, TapHandlers, render_tap_editor};
use crate::state::SyncedEditorSubTab;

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
        let synced = draft.kind == LyricsKind::Synced;

        let kind_tabs = MonoSegmentedTabs::new("lyrics-kind-tabs", *theme)
            .size(MonoButtonSize::Xs)
            .selected_index(if synced { 0 } else { 1 })
            .tab(
                MonoSegmentedTab::new(host.t("lyrics.editor.kindSynced", cx))
                    .id("lyrics-kind-synced"),
            )
            .tab(
                MonoSegmentedTab::new(host.t("lyrics.editor.kindUnsynced", cx))
                    .id("lyrics-kind-unsynced"),
            )
            .on_select({
                let entity = entity.clone();
                move |index, _, cx| {
                    let kind = if index == 0 {
                        LyricsKind::Synced
                    } else {
                        LyricsKind::Unsynced
                    };
                    entity.update(cx, |view, cx| view.switch_kind(kind, cx));
                }
            });

        let mut body = div()
            .id("lyrics-editor-body")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6)
            .child(kind_tabs);

        if synced {
            body = body.child(
                MonoSegmentedTabs::new("lyrics-subtab-tabs", *theme)
                    .size(MonoButtonSize::Xs)
                    .selected_index(if self.synced_subtab == SyncedEditorSubTab::Raw {
                        1
                    } else {
                        0
                    })
                    .tab(
                        MonoSegmentedTab::new(host.t("lyrics.editor.subtabTap", cx))
                            .id("lyrics-subtab-tap"),
                    )
                    .tab(
                        MonoSegmentedTab::new(host.t("lyrics.editor.subtabRaw", cx))
                            .id("lyrics-subtab-raw"),
                    )
                    .on_select({
                        let entity = entity.clone();
                        move |index, _, cx| {
                            let subtab = if index == 0 {
                                SyncedEditorSubTab::Tap
                            } else {
                                SyncedEditorSubTab::Raw
                            };
                            entity.update(cx, |view, cx| view.set_subtab(subtab, cx));
                        }
                    }),
            );
        }

        if synced && self.synced_subtab == SyncedEditorSubTab::Tap {
            let handlers = TapHandlers {
                on_tap_now: action(entity.clone(), |view, cx| view.tap_now(cx)),
                on_toggle_play: action(entity.clone(), |view, cx| view.toggle_play(cx)),
                on_rewind: action(entity.clone(), |view, cx| view.rewind(cx)),
                on_nudge: Rc::new({
                    let entity = entity.clone();
                    move |steps, _, cx| {
                        entity.update(cx, |view, cx| view.nudge(steps, cx));
                    }
                }),
                on_clear_time: action(entity.clone(), |view, cx| view.clear_selected_time(cx)),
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
            };
            let player = host.services().player(cx);
            let playing = player.status == PlayerStatus::Playing
                && player.track_id() == self.viewer_track_id();
            body = body.child(render_tap_editor(
                TapEditorProps {
                    lines: &draft.doc.lines,
                    selected: draft.selected_line,
                    playing,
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
        } else {
            let handlers = TextEditorHandlers {
                on_import: action(entity.clone(), |view, cx| view.import_file(cx)),
                on_export: action(entity.clone(), |view, cx| view.export_file(cx)),
                on_sort: action(entity.clone(), |view, cx| view.sort_lines(cx)),
                on_clear: action(entity.clone(), |view, cx| view.clear_all(cx)),
            };
            body = body.child(render_text_editor(
                &self.textarea,
                synced,
                handlers,
                theme,
                host,
                cx,
            ));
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
                on_save: action(entity, |view, cx| view.save(cx)),
            },
            theme,
            host,
            cx,
        ))
        .into_any_element()
    }
}
