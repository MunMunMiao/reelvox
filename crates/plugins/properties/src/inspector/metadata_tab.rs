//! `元数据` tab and per-field multi-track inspection `ModalDialog`.

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Focusable as _, IntoElement, ParentElement, Rems, SharedString, Styled,
    Window, div, px, rems,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, Divider, FieldLabel, InputState,
    KeyValueTable, KeyValueTableRow, ModalDialog, ModalFooter, ModalHeader, MonoButton,
    MonoButtonVariant, MonoInput, MonoSegmentedTab, MonoSegmentedTabs, StatusBadge,
};
use rv_core::js_trim;
use rv_plugin_api::pane::{observed_text, watch_input};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::{
    FieldInspectModalState, InspectModalMode, PropertiesView, STANDARD_TAG_FIELDS, SharedBaseline,
};
use crate::legacy_compat::FieldMode;
use crate::state::PropertiesMode;

const INSPECT_MODAL_WIDTH_PX: f32 = 520.;
const INSPECT_MODAL_MAX_H_PX: f32 = 380.;
const KEY_COL_WIDTH: Rems = rems(156.0 / rv_core::REM_BASE_PX);
const KEY_COL_WIDTH_NARROW: Rems = rems(116.0 / rv_core::REM_BASE_PX);
const NARROW_TABLE_BREAKPOINT_PX: f32 = 420.;

impl PropertiesView {
    pub(super) fn field_label(&self, key: &str, cx: &gpui_kit::App) -> String {
        if let Some((_, label_key)) = STANDARD_TAG_FIELDS.iter().find(|(k, _)| *k == key) {
            return self.host.t(label_key, cx);
        }
        match key {
            "TRACKTOTAL" => self.host.t("properties.single.field.trackTotal", cx),
            "DISCTOTAL" => self.host.t("properties.single.field.discTotal", cx),
            "LYRICIST" => self.host.t("properties.single.field.lyricist", cx),
            "BPM" => self.host.t("properties.single.field.bpm", cx),
            other => other.to_owned(),
        }
    }

    pub fn open_field_inspect_modal(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let norm = key.trim().to_uppercase();
        if norm.is_empty() || self.tracks.is_empty() {
            return;
        }
        let label = self.field_label(&norm, cx);
        let shared_mode = self
            .draft
            .shared_modes
            .get(&norm)
            .copied()
            .unwrap_or_default();
        let shared_val = self
            .draft
            .shared_values
            .get(&norm)
            .cloned()
            .unwrap_or_default();

        let baseline = self.shared_baseline(&norm);
        let initial_single = match shared_mode {
            FieldMode::Set => shared_val.clone(),
            FieldMode::Clear => String::new(),
            FieldMode::Keep => match &baseline {
                SharedBaseline::Uniform(val) => val.clone(),
                SharedBaseline::Mixed => String::new(),
            },
        };
        let single_placeholder =
            if matches!(baseline, SharedBaseline::Mixed) && shared_mode == FieldMode::Keep {
                self.host.t("properties.unified.multipleValues", cx)
            } else {
                String::new()
            };
        let single_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_placeholder(single_placeholder, window, cx);
            state.set_value(initial_single, window, cx);
            state
        });
        let single_sub = watch_input(&single_input, &self.host, cx, |_, _| {});

        let mut rows = Vec::with_capacity(self.tracks.len());
        for (idx, detail) in self.tracks.iter().enumerate() {
            let track_id = detail.row.id;
            let track_title = detail
                .row
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    std::path::Path::new(&detail.row.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("#{}", idx + 1))
                });
            let current_val = if let Some(ov) = self
                .draft
                .per_track_overrides
                .get(&track_id)
                .and_then(|m| m.get(&norm))
            {
                ov.clone()
            } else {
                match shared_mode {
                    FieldMode::Keep => self.track_baseline(track_id, &norm),
                    FieldMode::Clear => String::new(),
                    FieldMode::Set => shared_val.clone(),
                }
            };
            let input = cx.new(|cx| {
                let mut state = InputState::new(window, cx);
                state.set_value(current_val, window, cx);
                state
            });
            let sub = watch_input(&input, &self.host, cx, |_, _| {});
            rows.push((track_id, track_title, input, sub));
        }

        let initial_mode = if self.tracks.len() > 1 {
            InspectModalMode::PerTrack
        } else {
            InspectModalMode::SingleValue
        };

        self.inspect_modal = Some(FieldInspectModalState {
            key: norm,
            label,
            mode: initial_mode,
            single_input,
            _single_sub: single_sub,
            rows,
        });
        cx.notify();
    }

    pub fn close_field_inspect_modal(&mut self, cx: &mut Context<Self>) {
        if self.inspect_modal.take().is_some() {
            cx.notify();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_inspect_modal_track_value(
        &mut self,
        track_id: i64,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(modal) = &self.inspect_modal else {
            return false;
        };
        let Some((_, _, input, _)) = modal.rows.iter().find(|(tid, _, _, _)| *tid == track_id)
        else {
            return false;
        };
        let input = input.clone();
        rv_plugin_api::pane::sync_input(&input, &value, window, cx);
        true
    }

    pub fn commit_field_inspect_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.inspect_modal.take() else {
            return;
        };
        if !self.can_write_field(&modal.key) {
            cx.notify();
            return;
        }
        let key = modal.key;
        if modal.mode == InspectModalMode::SingleValue {
            let val = modal.single_input.read(cx).value().to_string();
            self.on_shared_input_edited(&key, val, cx);
            return;
        }

        let mut new_vals: Vec<(i64, String)> = Vec::with_capacity(modal.rows.len());
        for (track_id, _, input, _) in &modal.rows {
            let v = input.read(cx).value().to_string();
            new_vals.push((*track_id, v));
        }

        // Reset any previous shared override on this key and store per-track overrides that
        // differ from each track's baseline.
        self.draft.shared_modes.remove(&key);
        self.draft.shared_values.remove(&key);
        for overrides in self.draft.per_track_overrides.values_mut() {
            overrides.remove(&key);
        }

        for (track_id, val) in new_vals {
            let orig = self.track_baseline(track_id, &key);
            if js_trim(&val) != js_trim(&orig) {
                self.draft
                    .per_track_overrides
                    .entry(track_id)
                    .or_default()
                    .insert(key.clone(), val);
            }
        }
        self.draft.per_track_overrides.retain(|_, m| !m.is_empty());
        self.publish_edit(cx);
    }

    pub(super) fn render_metadata_tab(
        &mut self,
        tab_id: &str,
        theme: MonoTheme,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut column = div().flex().flex_col().gap(metrics::SPACE_12);

        if !self.can_write_all_tags() {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("properties-readonly-banner-{tab_id}")),
                AlertTone::Warn,
                self.host.t("properties.unified.readonly.badge", cx),
                self.host.t("properties.unified.readonly.virtualNotice", cx),
                theme,
            ));
        } else if self.any_cue_track() {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("track-cue-{tab_id}")),
                AlertTone::Cue,
                self.host.t("inspector.cue.notice", cx),
                String::new(),
                theme,
            ));
        }

        let key_col_w = if width > 0.0 && width < NARROW_TABLE_BREAKPOINT_PX {
            KEY_COL_WIDTH_NARROW
        } else {
            KEY_COL_WIDTH
        };

        let mut table = KeyValueTable::new(
            SharedString::from(format!("properties-metadata-table-{tab_id}")),
            theme,
        )
        .key_col_width(key_col_w)
        .header(
            SharedString::from(format!("properties-table-header-{tab_id}")),
            SharedString::from(format!("properties-table-col-name-{tab_id}")),
            SharedString::from(format!("properties-table-col-value-{tab_id}")),
            self.host.t("properties.unified.table.fieldName", cx),
            self.host.t("properties.unified.table.value", cx),
        );

        for &(key, _) in STANDARD_TAG_FIELDS {
            let row = self.build_metadata_kv_row(key, false, tab_id, theme, window, cx);
            table = table.row(row);
        }

        let custom_keys = self.custom_metadata_keys();
        let can_edit_custom = self.mode == PropertiesMode::Edit
            && self.can_write_all_tags()
            && !self.any_cue_track()
            && !self.draft.saving;
        if !custom_keys.is_empty() || can_edit_custom {
            table = table.section(
                SharedString::from(format!("properties-custom-section-{tab_id}")),
                self.host.t("properties.unified.section.custom", cx),
            );

            for key in &custom_keys {
                let row = self.build_metadata_kv_row(key, true, tab_id, theme, window, cx);
                table = table.row(row);
            }

            if can_edit_custom {
                let pane_add = cx.entity();
                let new_key_valid = !self.new_key_input.read(cx).value().trim().is_empty();
                let add_row = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(Divider::horizontal(theme))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "properties-custom-add-row-{tab_id}"
                            )))
                            .test_support()
                            .w_full()
                            .px(metrics::SPACE_12)
                            .py(metrics::SPACE_8)
                            .bg(theme.surface_card_subtle)
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .child(
                                MonoInput::new(&self.new_key_input, theme)
                                    .id(SharedString::from(format!("track-new-key-{tab_id}")))
                                    .size(ControlSize::Default)
                                    .aria_label(self.host.t("inspector.tags.newKey", cx))
                                    .w(key_col_w)
                                    .flex_shrink_0(),
                            )
                            .child(
                                div().flex_1().min_w(px(0.)).child(
                                    MonoInput::new(&self.new_val_input, theme)
                                        .id(SharedString::from(format!("track-new-value-{tab_id}")))
                                        .size(ControlSize::Default)
                                        .aria_label(
                                            self.host.t("inspector.tags.valuePlaceholder", cx),
                                        ),
                                ),
                            )
                            .child(
                                MonoButton::new(
                                    SharedString::from(format!("track-add-tag-{tab_id}")),
                                    self.host.t("inspector.tags.addKey", cx),
                                )
                                .variant(MonoButtonVariant::Secondary)
                                .size(ControlSize::Default)
                                .icon(IconName::Plus)
                                .build(&theme, cx)
                                .disabled(!new_key_valid)
                                .on_click(move |_, _, cx| {
                                    pane_add.update(cx, |this, cx| {
                                        let k = this.new_key_input.read(cx).value().to_string();
                                        let v = this.new_val_input.read(cx).value().to_string();
                                        this.add_custom_tag(k, v, cx);
                                    });
                                }),
                            ),
                    );
                table = table.footer(add_row);
            }
        }

        column.child(table).into_any_element()
    }

    fn build_metadata_kv_row(
        &mut self,
        key: &str,
        is_custom: bool,
        tab_id: &str,
        theme: MonoTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KeyValueTableRow {
        let label = self.field_label(key, cx);
        let baseline = self.shared_baseline(key);
        let mode = self
            .draft
            .shared_modes
            .get(key)
            .copied()
            .unwrap_or_default();
        let has_per_track = self
            .draft
            .per_track_overrides
            .values()
            .any(|m| m.contains_key(key));
        let multi = self.tracks.len() >= 2;
        let multiple_label = self.host.t("properties.unified.multipleValues", cx);

        let pane_dbl = cx.entity();
        let key_dbl = key.to_owned();
        let pane_key_dbl = cx.entity();
        let key_key_dbl = key.to_owned();

        let key_badge = has_per_track.then(|| {
            StatusBadge::new(
                SharedString::from(format!("properties-per-track-badge-{tab_id}-{key}")),
                self.host.t("properties.unified.perTrackEditedBadge", cx),
                BadgeVariant::Cue,
                theme,
            )
            .into_any_element()
        });

        if self.mode == PropertiesMode::View {
            let display = match &baseline {
                SharedBaseline::Uniform(val) => val.clone(),
                SharedBaseline::Mixed => multiple_label,
            };
            let is_empty = display.trim().is_empty();
            let shown = if is_empty {
                rv_plugin_api::pane::empty_mark().to_owned()
            } else {
                display
            };
            let value_el = div()
                .id(SharedString::from(format!("track-value-{tab_id}-{key}")))
                .test_support()
                .w_full()
                .min_w(px(0.))
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(if is_empty { theme.fg_3 } else { theme.fg })
                .text_start(cx)
                .truncate()
                .child(observed_text(shown));

            let mut row = KeyValueTableRow::new(
                SharedString::from(format!("properties-field-row-{tab_id}-{key}")),
                label,
                value_el,
            )
            .label_id(SharedString::from(format!(
                "properties-field-label-{tab_id}-{key}"
            )))
            .on_double_click(move |window, cx| {
                pane_dbl.update(cx, |this, cx| {
                    this.open_field_inspect_modal(&key_dbl, window, cx);
                });
            })
            .on_key_double_click(move |window, cx| {
                pane_key_dbl.update(cx, |this, cx| {
                    this.open_field_inspect_modal(&key_key_dbl, window, cx);
                });
            });

            if let Some(badge) = key_badge {
                row = row.key_badge(badge);
            }
            if multi {
                let pane_inspect = cx.entity();
                let key_owned = key.to_owned();
                let inspect_tip = self.host.t("properties.unified.inspectField", cx);
                row = row.trailing(
                    MonoButton::icon_only(
                        SharedString::from(format!("properties-inspect-field-{tab_id}-{key}")),
                        IconName::List,
                        inspect_tip,
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, window, cx| {
                        pane_inspect.update(cx, |this, cx| {
                            this.open_field_inspect_modal(&key_owned, window, cx);
                        });
                    }),
                );
            }
            return row;
        }

        let writable = self.can_write_field(key);
        let input = self.ensure_field_input(key, window, cx);
        let placeholder = if mode == FieldMode::Clear {
            self.host.t("properties.unified.willClearPlaceholder", cx)
        } else if matches!(baseline, SharedBaseline::Mixed) && mode == FieldMode::Keep {
            multiple_label
        } else {
            String::new()
        };
        self.set_field_placeholder(key, &input, placeholder, window, cx);

        let focused = writable && input.read(cx).focus_handle(cx).is_focused(window);
        let value_el = MonoInput::new(&input, theme)
            .id(SharedString::from(format!("track-field-{tab_id}-{key}")))
            .size(ControlSize::Compact)
            .appearance(focused)
            .bordered(focused)
            .aria_label(label.clone())
            .disabled(!writable);

        let mut row = KeyValueTableRow::new(
            SharedString::from(format!("properties-field-row-{tab_id}-{key}")),
            label,
            value_el,
        )
        .label_id(SharedString::from(format!(
            "properties-field-label-{tab_id}-{key}"
        )))
        .active(focused)
        .on_double_click(move |window, cx| {
            pane_dbl.update(cx, |this, cx| {
                this.open_field_inspect_modal(&key_dbl, window, cx);
            });
        })
        .on_key_double_click(move |window, cx| {
            pane_key_dbl.update(cx, |this, cx| {
                this.open_field_inspect_modal(&key_key_dbl, window, cx);
            });
        });

        if let Some(badge) = key_badge {
            row = row.key_badge(badge);
        }

        if multi && writable {
            if matches!(baseline, SharedBaseline::Mixed)
                && mode == FieldMode::Keep
                && !has_per_track
            {
                let pane_clear = cx.entity();
                let key_clear = key.to_owned();
                let clear_tip = self.host.t("properties.unified.clearField", cx);
                row = row.trailing(
                    MonoButton::icon_only(
                        SharedString::from(format!("properties-field-clear-{tab_id}-{key}")),
                        IconName::Eraser,
                        clear_tip,
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        pane_clear.update(cx, |this, cx| {
                            this.set_mode(&key_clear, FieldMode::Clear, cx);
                        });
                    }),
                );
            } else if mode != FieldMode::Keep || has_per_track {
                let pane_keep = cx.entity();
                let key_keep = key.to_owned();
                let keep_tip = self.host.t("properties.unified.keepMultiple", cx);
                row = row.trailing(
                    MonoButton::icon_only(
                        SharedString::from(format!("properties-field-keep-{tab_id}-{key}")),
                        IconName::RotateCcw,
                        keep_tip,
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        pane_keep.update(cx, |this, cx| {
                            this.set_mode(&key_keep, FieldMode::Keep, cx);
                        });
                    }),
                );
            }
        }

        if multi {
            let pane_inspect = cx.entity();
            let key_inspect = key.to_owned();
            let inspect_tip = self.host.t("properties.unified.inspectField", cx);
            row = row.trailing(
                MonoButton::icon_only(
                    SharedString::from(format!("properties-inspect-field-{tab_id}-{key}")),
                    IconName::List,
                    inspect_tip,
                )
                .variant(MonoButtonVariant::Ghost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .on_click(move |_, window, cx| {
                    pane_inspect.update(cx, |this, cx| {
                        this.open_field_inspect_modal(&key_inspect, window, cx);
                    });
                }),
            );
        }

        if is_custom && writable {
            let pane_del = cx.entity();
            let key_del = key.to_owned();
            let del_tip = self
                .host
                .t_args("inspector.tags.removeKey", &[("key", key)], cx);
            row = row.trailing(
                MonoButton::icon_only(
                    SharedString::from(format!("track-raw-delete-{tab_id}-{key}")),
                    IconName::Trash,
                    del_tip,
                )
                .variant(MonoButtonVariant::DangerGhost)
                .size(ControlSize::Compact)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    pane_del.update(cx, |this, cx| {
                        this.set_mode(&key_del, FieldMode::Clear, cx);
                    });
                }),
            );
        }

        row
    }

    pub(super) fn render_field_inspect_modal(
        &self,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let modal = self.inspect_modal.as_ref()?;
        let writable = self.can_write_field(&modal.key);
        let title = self.host.t_args(
            "properties.unified.modal.title",
            &[("field", &modal.label)],
            cx,
        );

        let pane_mode = cx.entity();
        let mode_index = match modal.mode {
            InspectModalMode::SingleValue => 0,
            InspectModalMode::PerTrack => 1,
        };
        let mode_tabs = MonoSegmentedTabs::new("properties-inspect-mode-tabs", theme)
            .size(ControlSize::Default)
            .fill_width(true)
            .selected_index(mode_index)
            .tab(
                MonoSegmentedTab::new(self.host.t("properties.unified.modal.tabSingle", cx))
                    .id("properties-inspect-tab-single"),
            )
            .tab(
                MonoSegmentedTab::new(self.host.t("properties.unified.modal.tabPerTrack", cx))
                    .id("properties-inspect-tab-per-track"),
            )
            .on_select(move |index, _, cx| {
                pane_mode.update(cx, |this, cx| {
                    if let Some(m) = this.inspect_modal.as_mut() {
                        m.mode = if index == 0 {
                            InspectModalMode::SingleValue
                        } else {
                            InspectModalMode::PerTrack
                        };
                        cx.notify();
                    }
                });
            });

        let body: AnyElement = match modal.mode {
            InspectModalMode::SingleValue => div()
                .id("properties-inspect-modal-single")
                .flex()
                .flex_col()
                .gap(metrics::SPACE_6)
                .child(FieldLabel::new(
                    self.host.t("properties.unified.modal.singleValueLabel", cx),
                    theme,
                ))
                .child(
                    MonoInput::new(&modal.single_input, theme)
                        .id("properties-inspect-single-value")
                        .size(ControlSize::Compact)
                        .aria_label(modal.label.clone())
                        .disabled(!writable),
                )
                .into_any_element(),
            InspectModalMode::PerTrack => {
                let mut list = div()
                    .id("properties-inspect-modal-list")
                    .max_h(px(INSPECT_MODAL_MAX_H_PX))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_10);

                for (idx, (track_id, track_title, input, _)) in modal.rows.iter().enumerate() {
                    let row_label = format!("{:02}. {track_title}", idx + 1);
                    list = list.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_4)
                            .child(FieldLabel::new(row_label.clone(), theme))
                            .child(
                                MonoInput::new(input, theme)
                                    .id(SharedString::from(format!(
                                        "properties-inspect-track-{track_id}"
                                    )))
                                    .size(ControlSize::Compact)
                                    .aria_label(row_label)
                                    .disabled(!writable),
                            ),
                    );
                }
                list.into_any_element()
            }
        };

        let pane_close_x = cx.entity();
        let pane_close_bg = cx.entity();
        let pane_cancel = cx.entity();
        let pane_apply = cx.entity();

        let header = ModalHeader::new(title, theme).close_button(
            "properties-inspect-close-x",
            self.host.t("properties.unified.modal.cancel", cx),
            move |_, cx| {
                pane_close_x.update(cx, PropertiesView::close_field_inspect_modal);
            },
        );

        let mut footer = ModalFooter::new().child(
            MonoButton::new(
                "properties-inspect-cancel",
                self.host.t("properties.unified.modal.cancel", cx),
            )
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Default)
            .build(&theme, cx)
            .on_click(move |_, _, cx| {
                pane_cancel.update(cx, PropertiesView::close_field_inspect_modal);
            }),
        );
        if writable {
            footer = footer.child(
                MonoButton::new(
                    "properties-inspect-apply",
                    self.host.t("properties.unified.modal.apply", cx),
                )
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Default)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    pane_apply.update(cx, PropertiesView::commit_field_inspect_modal);
                }),
            );
        }

        Some(
            ModalDialog::new("properties-field-inspect-modal", theme)
                .open(true)
                .width(px(INSPECT_MODAL_WIDTH_PX))
                .header(header)
                .footer(footer)
                .on_close(move |_, cx| {
                    pane_close_bg.update(cx, PropertiesView::close_field_inspect_modal);
                })
                .child(mode_tabs)
                .child(body)
                .into_any_element(),
        )
    }
}
