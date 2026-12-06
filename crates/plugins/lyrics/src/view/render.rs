//! Header, autonomous `⚙` popover, and the editor shell for the lyrics tab.
//!
//! A child module of the `view` module, so the render helpers read the view's state and
//! call its actions without widening field visibility.

use rv_ui_kit::components::MonoSwitch;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, LogicalStyledExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, SharedString, Window, div, px};
use rv_audio::PlayerStatus;
use rv_media::lyrics::{LyricsKind, LyricsReadSource, LyricsSaveTarget, LyricsSourceKind};
use rv_plugin_api::PluginHost;
use rv_plugin_api::realtime::config_row;
use rv_ui_kit::components::{
    AnchoredPopover, BadgeVariant, MonoButton, MonoButtonSize, MonoButtonVariant, MonoSegmentedTab,
    MonoSegmentedTabs, PopoverAlign, StatusBadge, compact_select_end,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::{LyricsView, action};
use crate::editor_raw::{
    SaveBarHandlers, SaveBarProps, TextEditorHandlers, render_save_bar, render_text_editor,
};
use crate::editor_tap::{TapEditorProps, TapHandlers, render_tap_editor};
use crate::state::{LyricsAlign, LyricsConfig, LyricsFontSize, LyricsMode, SyncedEditorSubTab};

const CONFIG_POPOVER_W: gpui_kit::Pixels = px(260.);
const CONFIG_POPOVER_MAX_H: gpui_kit::Pixels = px(420.);
const OFFSET_LABEL_MIN_W: gpui_kit::Pixels = px(64.);

impl LyricsView {
    pub(super) fn render_header(
        &self,
        narrow: bool,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = if self.state.follow {
            if self.track_title.trim().is_empty() {
                self.host.t("lyrics.tab.following", cx)
            } else {
                self.track_title.clone()
            }
        } else if self.track_title.trim().is_empty() {
            self.host.t("lyrics.untitledTrack", cx)
        } else {
            self.track_title.clone()
        };

        let mut left = div()
            .min_w(px(0.))
            .flex_row_dir(cx)
            .items_center()
            .gap(metrics::SPACE_6)
            .when(self.state.follow, |left| {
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
                    .child(title),
            );
        if let Some(loaded) = self.loaded() {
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

        let editing = self.state.mode == LyricsMode::Edit;
        let can_edit = self.effective_track_id().is_some();
        let edit_label = self.host.t(
            if editing {
                "lyrics.header.done"
            } else {
                "lyrics.header.edit"
            },
            cx,
        );
        let edit_button = if narrow {
            MonoButton::icon_only(
                "lyrics-edit-toggle",
                if editing {
                    IconName::Check
                } else {
                    IconName::Pencil
                },
                edit_label,
            )
        } else {
            MonoButton::new("lyrics-edit-toggle", edit_label).icon(if editing {
                IconName::Check
            } else {
                IconName::Pencil
            })
        };
        let edit_button = edit_button
            .variant(MonoButtonVariant::Secondary)
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .disabled(!can_edit || (editing && self.saving))
            .on_click(cx.listener(|view, _, _window, cx| {
                if view.state.mode == LyricsMode::Edit {
                    view.header_done(cx);
                } else {
                    view.enter_edit(cx);
                }
            }));

        let config_trigger = MonoButton::icon_only(
            "lyrics-config-btn",
            IconName::Settings,
            self.host.t("lyrics.header.config", cx),
        )
        .size(MonoButtonSize::Xs)
        .active_toggle(self.config_open)
        .build_base(theme)
        .aria_expanded(self.config_open)
        .on_click(cx.listener(|view, _, _, cx| {
            view.config_open = !view.config_open;
            cx.notify();
        }));

        let popover_entity = cx.entity();
        let popover = AnchoredPopover::new("lyrics-config-popover", *theme)
            .open(self.config_open)
            .trigger(config_trigger)
            .align(PopoverAlign::End)
            .w(CONFIG_POPOVER_W)
            .max_height(CONFIG_POPOVER_MAX_H)
            .on_close(move |_, cx| {
                popover_entity.update(cx, |view, cx| {
                    view.config_open = false;
                    cx.notify();
                });
            })
            .child(self.render_config_popover(theme, cx));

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

    pub(super) fn render_config_popover(
        &self,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        let mut rows: Vec<AnyElement> = vec![
            section_label("lyrics.config.sectionStorage", theme, cx, &self.host),
            config_row(
                self.host.t("lyrics.settings.readSource", cx),
                self.read_source_select(theme, cx),
                theme,
                cx,
            ),
            config_row(
                self.host.t("lyrics.settings.saveTarget", cx),
                self.save_target_select(theme, cx),
                theme,
                cx,
            ),
            section_label("lyrics.config.sectionDisplay", theme, cx, &self.host),
        ];

        let font_trigger = MonoButton::new(
            "lyrics-config-font-size",
            self.host.t(self.state.config.font_size.label_key(), cx),
        )
        .size(MonoButtonSize::Xs)
        .build(theme, cx);
        let font_options = LyricsFontSize::ALL
            .into_iter()
            .map(|value| {
                (
                    format!("lyrics-config-font-size-{}", value.label_key()),
                    self.host.t(value.label_key(), cx),
                    value,
                    value == self.state.config.font_size,
                )
            })
            .collect();
        let font_entity = entity.clone();
        rows.push(config_row(
            self.host.t("lyrics.config.fontSize", cx),
            compact_select_end(font_trigger, font_options, *theme, move |value, cx| {
                font_entity.update(cx, |view, cx| {
                    view.edit_config(cx, |config| config.font_size = value);
                });
            }),
            theme,
            cx,
        ));

        let align_trigger = MonoButton::new(
            "lyrics-config-align",
            self.host.t(align_label_key(self.state.config.align), cx),
        )
        .size(MonoButtonSize::Xs)
        .build(theme, cx);
        let align_options = [LyricsAlign::Center, LyricsAlign::Left]
            .into_iter()
            .map(|value| {
                (
                    format!("lyrics-config-align-{}", align_label_key(value)),
                    self.host.t(align_label_key(value), cx),
                    value,
                    value == self.state.config.align,
                )
            })
            .collect();
        let align_entity = entity.clone();
        rows.push(config_row(
            self.host.t("lyrics.config.align", cx),
            compact_select_end(align_trigger, align_options, *theme, move |value, cx| {
                align_entity.update(cx, |view, cx| {
                    view.edit_config(cx, |config| config.align = value);
                });
            }),
            theme,
            cx,
        ));

        rows.push(self.switch_row(
            "lyrics-config-bilingual",
            "lyrics.config.showBilingual",
            self.state.config.show_bilingual,
            theme,
            cx,
            |config, checked| config.show_bilingual = checked,
        ));
        rows.push(self.switch_row(
            "lyrics-config-timestamps",
            "lyrics.config.showTimestamps",
            self.state.config.show_timestamps,
            theme,
            cx,
            |config, checked| config.show_timestamps = checked,
        ));
        rows.push(self.switch_row(
            "lyrics-config-autoscroll",
            "lyrics.config.autoScroll",
            self.state.config.auto_scroll,
            theme,
            cx,
            |config, checked| config.auto_scroll = checked,
        ));

        let offset_entity = entity.clone();
        rows.push(config_row(
            self.host.t("lyrics.config.offset", cx),
            div()
                .flex_row_dir(cx)
                .items_center()
                .gap(metrics::SPACE_4)
                .child(
                    MonoButton::new(
                        "lyrics-config-offset-minus",
                        self.host.t("lyrics.editor.nudgeMinus", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click({
                        let entity = offset_entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |view, cx| {
                                view.edit_config(cx, |config| {
                                    config.offset_ms -= crate::state::OFFSET_STEP_MS;
                                });
                            });
                        }
                    }),
                )
                .child(
                    div()
                        .min_w(OFFSET_LABEL_MIN_W)
                        .text_center()
                        .text_size(metrics::FONT_SIZE_XS)
                        .text_color(theme.fg_2)
                        .child(format!("{} ms", self.state.config.offset_ms)),
                )
                .child(
                    MonoButton::new(
                        "lyrics-config-offset-plus",
                        self.host.t("lyrics.editor.nudgePlus", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click({
                        let entity = offset_entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |view, cx| {
                                view.edit_config(cx, |config| {
                                    config.offset_ms += crate::state::OFFSET_STEP_MS;
                                });
                            });
                        }
                    }),
                ),
            theme,
            cx,
        ));

        let reset_entity = entity;
        rows.push(
            div()
                .pt(metrics::SPACE_6)
                .child(
                    MonoButton::new(
                        "lyrics-config-reset",
                        self.host.t("lyrics.config.resetDefaults", cx),
                    )
                    .variant(MonoButtonVariant::Subtle)
                    .size(MonoButtonSize::Xs)
                    .build(theme, cx)
                    .on_click(move |_, _, cx| {
                        reset_entity.update(cx, |view, cx| view.reset_defaults(cx));
                    }),
                )
                .into_any_element(),
        );

        div()
            .id("lyrics-config-body")
            .flex()
            .flex_col()
            .gap(metrics::SPACE_6)
            .children(rows)
            .into_any_element()
    }

    pub(super) fn read_source_select(
        &self,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current_read_source = self.plugin_settings().read_source;
        let label = self.host.t(
            match current_read_source {
                LyricsReadSource::EmbeddedFirst => "lyrics.settings.readEmbeddedFirst",
                LyricsReadSource::SidecarFirst => "lyrics.settings.readSidecarFirst",
                LyricsReadSource::EmbeddedOnly => "lyrics.settings.readEmbeddedOnly",
                LyricsReadSource::SidecarOnly => "lyrics.settings.readSidecarOnly",
            },
            cx,
        );
        let trigger = MonoButton::new("lyrics-config-read-source", label)
            .size(MonoButtonSize::Xs)
            .build(theme, cx);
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
            (
                key.to_owned(),
                self.host.t(key, cx),
                value,
                value == current_read_source,
            )
        })
        .collect();
        let entity = cx.entity();
        compact_select_end(trigger, options, *theme, move |value, cx| {
            entity.update(cx, |view, cx| view.apply_read_source(value, cx));
        })
        .into_any_element()
    }

    pub(super) fn save_target_select(
        &self,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current_save_target = self.plugin_settings().save_target;
        let label = self.host.t(
            match current_save_target {
                LyricsSaveTarget::EmbeddedOnly => "lyrics.settings.saveEmbeddedOnly",
                LyricsSaveTarget::SidecarOnly => "lyrics.settings.saveSidecarOnly",
                LyricsSaveTarget::EmbeddedAndSidecar => "lyrics.settings.saveBoth",
            },
            cx,
        );
        let trigger = MonoButton::new("lyrics-config-save-target", label)
            .size(MonoButtonSize::Xs)
            .build(theme, cx);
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
            (
                key.to_owned(),
                self.host.t(key, cx),
                value,
                value == current_save_target,
            )
        })
        .collect();
        let entity = cx.entity();
        compact_select_end(trigger, options, *theme, move |value, cx| {
            entity.update(cx, |view, cx| view.apply_save_target(value, cx));
        })
        .into_any_element()
    }

    pub(super) fn switch_row(
        &self,
        id: &'static str,
        key: &'static str,
        checked: bool,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
        edit: fn(&mut LyricsConfig, bool),
    ) -> AnyElement {
        let label = self.host.t(key, cx);
        let entity = cx.entity();
        let switch = MonoSwitch::new(SharedString::from(id), *theme)
            .small()
            .checked(checked)
            .accessibility_label(SharedString::from(label.clone()))
            .on_click(move |checked: &bool, _, cx| {
                let checked = *checked;
                entity.update(cx, |view, cx| {
                    view.edit_config(cx, |config| edit(config, checked));
                });
            });
        config_row(label, switch, theme, cx)
    }

    pub(super) fn render_editor_mode(
        &self,
        window: &Window,
        theme: &MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(draft) = self.draft.as_ref() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics::SPACE_16)
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg_3)
                .child(self.host.t("lyrics.editor.tapEmpty", cx))
                .into_any_element();
        };
        let entity = cx.entity();
        let synced = draft.kind == LyricsKind::Synced;

        let kind_tabs = MonoSegmentedTabs::new("lyrics-kind-tabs", *theme)
            .size(MonoButtonSize::Xs)
            .selected_index(if synced { 0 } else { 1 })
            .tab(
                MonoSegmentedTab::new(self.host.t("lyrics.editor.kindSynced", cx))
                    .id("lyrics-kind-synced"),
            )
            .tab(
                MonoSegmentedTab::new(self.host.t("lyrics.editor.kindUnsynced", cx))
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
                        MonoSegmentedTab::new(self.host.t("lyrics.editor.subtabTap", cx))
                            .id("lyrics-subtab-tap"),
                    )
                    .tab(
                        MonoSegmentedTab::new(self.host.t("lyrics.editor.subtabRaw", cx))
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
            let playing =
                self.host.services().app(cx).transport().state().status == PlayerStatus::Playing;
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
                &self.host,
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
                &self.host,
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
            &self.host,
            cx,
        ))
        .into_any_element()
    }
}

fn section_label(key: &'static str, theme: &MonoTheme, cx: &App, host: &PluginHost) -> AnyElement {
    div()
        .pt(metrics::SPACE_4)
        .text_size(metrics::FONT_SIZE_2XS)
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(theme.fg_3)
        .text_start(cx)
        .child(host.t(key, cx))
        .into_any_element()
}

fn align_label_key(align: LyricsAlign) -> &'static str {
    match align {
        LyricsAlign::Center => "lyrics.config.alignCenter",
        LyricsAlign::Left => "lyrics.config.alignLeft",
    }
}
