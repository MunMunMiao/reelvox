//! `文件详情` and `封面` tabs for the unified Properties inspector.

use std::collections::BTreeSet;
use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, ExternalPaths, FontWeight, IntoElement, ObjectFit, ParentElement, Rems,
    SharedString, Styled, div, img, px, rems,
};
use rv_components::{
    AlertBanner, AlertTone, ControlSize, CoverSize, FieldLabel, KeyValueTable, KeyValueTableRow,
    MonoButton, MonoButtonVariant, MonoSegmentedTab, MonoSegmentedTabs, SurfaceCard, ToastTone,
    cover_placeholder,
};
use rv_core::js_trim;
use rv_i18n::reveal_in_file_manager_label;
use rv_plugin_api::pane::observed_text;
use rv_plugin_api::tasks::spawn_blocking;
use rv_ui_kit::elevation::focus_ring_on_surface;
use rv_ui_kit::format::{format_bytes, format_duration};
use rv_ui_kit::theme::{MonoTheme, metrics, mono_font_family, tabular_font_features};

use super::{CoverSlot, PropertiesView, UnifiedCoverDraft};
use crate::legacy_compat::write_exported_cover;
use crate::shared::cover_art;
use crate::state::PropertiesMode;

const COVER_PREVIEW_SIDE_PX: f32 = 240.;
const DETAILS_KEY_COL_W: Rems = rems(160.0 / rv_core::REM_BASE_PX);
const DETAILS_KEY_COL_W_NARROW: Rems = rems(120.0 / rv_core::REM_BASE_PX);
const COVER_META_KEY_COL_W: Rems = rems(112.0 / rv_core::REM_BASE_PX);
const NARROW_DETAILS_BREAKPOINT_PX: f32 = 420.;

impl PropertiesView {
    pub(super) fn render_file_details_tab(
        &self,
        tab_id: &str,
        theme: MonoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unknown = || self.host.t("inspector.technical.unknown", cx);
        let multiple = || self.host.t("properties.unified.multipleValues", cx);
        let is_single = self.track_ids.len() == 1 && self.tracks.len() == 1;

        let summarize_strings = |iter: Vec<String>| -> String {
            let uniq: BTreeSet<String> = iter.into_iter().filter(|s| !s.is_empty()).collect();
            if uniq.is_empty() {
                unknown()
            } else if uniq.len() == 1 {
                uniq.into_iter().next().unwrap_or_default()
            } else {
                uniq.into_iter().collect::<Vec<_>>().join(" · ")
            }
        };

        let container_str = summarize_strings(
            self.tracks
                .iter()
                .map(|t| t.row.container.to_uppercase())
                .collect(),
        );
        let codec_str = summarize_strings(
            self.tracks
                .iter()
                .map(|t| js_trim(&t.row.codec).to_owned())
                .collect(),
        );
        let sample_rate_str = summarize_strings(
            self.tracks
                .iter()
                .filter_map(|t| t.row.sample_rate)
                .map(|hz| {
                    format!(
                        "{:.1} {}",
                        hz as f64 / 1000.0,
                        self.host.t("inspector.unit.kilohertz", cx)
                    )
                })
                .collect(),
        );
        let bit_depth_str = summarize_strings(
            self.tracks
                .iter()
                .filter_map(|t| t.row.bit_depth)
                .map(|bits| {
                    self.host.t_args(
                        "inspector.technical.bitDepthBits",
                        &[("bits", &bits.to_string())],
                        cx,
                    )
                })
                .collect(),
        );
        let channels_str = summarize_strings(
            self.tracks
                .iter()
                .filter_map(|t| t.row.channels)
                .map(|ch| ch.to_string())
                .collect(),
        );
        let bitrate_str = {
            let rates: Vec<i64> = self.tracks.iter().filter_map(|t| t.row.bitrate).collect();
            if rates.is_empty() {
                unknown()
            } else if rates.iter().all(|r| *r == rates[0]) {
                format!("{} {}", rates[0], self.host.t("inspector.unit.kbps", cx))
            } else {
                let sum: i64 = rates.iter().sum();
                let avg = sum / (rates.len() as i64).max(1);
                format!("~{avg} {}", self.host.t("inspector.unit.kbps", cx))
            }
        };

        let total_duration_ms: i64 = self.tracks.iter().map(|t| t.row.duration_ms).sum();
        let total_size_bytes: i64 = self.tracks.iter().map(|t| t.row.size_bytes).sum();

        let hash_summary = if let [single] = self.tracks.as_slice() {
            single.track_key.clone()
        } else {
            multiple()
        };

        let replay_gain_summary = {
            let mut entries = Vec::new();
            for track in &self.tracks {
                let line = track
                    .tags
                    .iter()
                    .filter(|(k, _)| k.to_uppercase().starts_with("REPLAYGAIN_"))
                    .map(|(k, v)| format!("{k}={}", v.join("; ")))
                    .collect::<Vec<_>>()
                    .join(", ");
                if !line.is_empty() {
                    entries.push(line);
                }
            }
            if entries.is_empty() {
                self.host.t("properties.unified.file.replayGainNone", cx)
            } else if entries.iter().all(|e| e == &entries[0]) && entries.len() == self.tracks.len()
            {
                entries[0].clone()
            } else {
                format!("{}/{} tracks", entries.len(), self.tracks.len())
            }
        };

        let writable_str = if self.can_write_all_tags() {
            self.host.t("inspector.technical.writableValue", cx)
        } else {
            self.host.t("inspector.technical.readOnlyValue", cx)
        };

        let mut rows = vec![
            (
                "container",
                self.host.t("inspector.technical.container", cx),
                container_str,
            ),
            (
                "codec",
                self.host.t("inspector.technical.codec", cx),
                codec_str,
            ),
            (
                "sample-rate",
                self.host.t("inspector.technical.sampleRate", cx),
                sample_rate_str,
            ),
            (
                "bit-depth",
                self.host.t("inspector.technical.bitDepth", cx),
                bit_depth_str,
            ),
            (
                "channels",
                self.host.t("inspector.technical.channels", cx),
                channels_str,
            ),
            (
                "bitrate",
                self.host.t("inspector.technical.bitrate", cx),
                bitrate_str,
            ),
            (
                "duration",
                self.host.t(
                    if is_single {
                        "inspector.technical.duration"
                    } else {
                        "properties.unified.file.totalDuration"
                    },
                    cx,
                ),
                format_duration(total_duration_ms),
            ),
            (
                "size",
                self.host.t(
                    if is_single {
                        "inspector.technical.size"
                    } else {
                        "properties.unified.file.totalSize"
                    },
                    cx,
                ),
                format_bytes(total_size_bytes),
            ),
            (
                "writable",
                self.host.t("inspector.technical.writable", cx),
                writable_str,
            ),
            (
                "hash",
                self.host.t("properties.unified.file.hash", cx),
                hash_summary,
            ),
            (
                "replaygain",
                self.host.t("properties.unified.file.replayGain", cx),
                replay_gain_summary,
            ),
        ];

        if let [single] = self.tracks.as_slice()
            && let Some(cue) = &single.row.cue_path
        {
            rows.push((
                "cue-path",
                self.host.t("inspector.file.cuePath", cx),
                cue.clone(),
            ));
            if let Some(index) = single.row.cue_track_no {
                rows.push((
                    "cue-index",
                    self.host.t("inspector.file.cueIndex", cx),
                    index.to_string(),
                ));
            }
        }

        let key_col_w = if width > 0.0 && width < NARROW_DETAILS_BREAKPOINT_PX {
            DETAILS_KEY_COL_W_NARROW
        } else {
            DETAILS_KEY_COL_W
        };
        let mut specs_table = KeyValueTable::new(
            SharedString::from(format!("properties-file-specs-card-{tab_id}")),
            theme,
        )
        .key_col_width(key_col_w)
        .header(
            SharedString::from(format!("properties-file-specs-header-{tab_id}")),
            SharedString::from(format!("properties-file-specs-col-k-{tab_id}")),
            SharedString::from(format!("properties-file-specs-col-v-{tab_id}")),
            self.host.t("properties.unified.table.fieldName", cx),
            self.host.t("properties.unified.table.value", cx),
        );

        for (id, label, value) in rows {
            let value_el = div()
                .id(SharedString::from(format!("track-spec-{id}-{tab_id}")))
                .test_support()
                .aria_label(SharedString::from(value.clone()))
                .w_full()
                .min_w_0()
                .truncate()
                .font_family(mono_font_family(cx))
                .font_features(tabular_font_features())
                .text_size(metrics::FONT_SIZE_XS)
                .text_color(theme.fg)
                .text_start(cx)
                .child(observed_text(value));
            specs_table = specs_table.row(KeyValueTableRow::new(
                SharedString::from(format!("track-spec-row-{id}-{tab_id}")),
                label,
                value_el,
            ));
        }

        let mut column = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(specs_table);

        // Single-track file path & 3-way platform reveal button — rendered ONLY when track_ids.len() == 1!
        if is_single && let Some(single) = self.tracks.first() {
            let path = single.row.path.clone();
            let locale = self.host.services().locale(cx);
            let platform = self.host.services().app(cx).app_capabilities().platform;
            let reveal_label = reveal_in_file_manager_label(locale, platform).to_owned();
            let pane_copy = cx.entity();
            let pane_reveal = cx.entity();

            column = column.child(
                SurfaceCard::subtle(theme)
                    .id(SharedString::from(format!(
                        "properties-file-path-card-{tab_id}"
                    )))
                    .p(metrics::SPACE_12)
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_8)
                    .child(FieldLabel::new(
                        self.host.t("properties.unified.file.path", cx),
                        theme,
                    ))
                    .child(
                        div()
                            .id(SharedString::from(format!("track-path-{tab_id}")))
                            .test_support()
                            .aria_label(SharedString::from(path.clone()))
                            .font_family(mono_font_family(cx))
                            .text_size(metrics::FONT_SIZE_XS)
                            .text_color(theme.fg)
                            .child(observed_text(path)),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .flex_wrap()
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .child(
                                MonoButton::new(
                                    SharedString::from(format!("track-copy-path-{tab_id}")),
                                    self.host.t("inspector.action.copyPath", cx),
                                )
                                .size(ControlSize::Compact)
                                .icon(IconName::Copy)
                                .build(&theme, cx)
                                .on_click(move |_, _, cx| {
                                    pane_copy.update(cx, |this, cx| this.copy_single_path(cx));
                                }),
                            )
                            .child(
                                MonoButton::new(
                                    SharedString::from(format!("track-reveal-{tab_id}")),
                                    reveal_label,
                                )
                                .size(ControlSize::Compact)
                                .icon(IconName::FolderOpen)
                                .build(&theme, cx)
                                .on_click(move |_, _, cx| {
                                    pane_reveal.update(cx, |this, cx| this.reveal_single_track(cx));
                                }),
                            ),
                    ),
            );
        }

        column.into_any_element()
    }

    pub(super) fn render_cover_tab(
        &self,
        tab_id: &str,
        theme: MonoTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_write_cover = self.can_write_all_covers();
        let editing = self.mode == PropertiesMode::Edit;
        let is_front_slot = self.cover_slot == CoverSlot::Front;
        let editable = editing && can_write_cover && !self.draft.saving && is_front_slot;
        let unknown = self.host.t("inspector.technical.unknown", cx);

        let all_have_cover = !self.tracks.is_empty() && self.tracks.iter().all(|t| t.row.has_cover);
        let any_has_cover = self.tracks.iter().any(|t| t.row.has_cover);
        let uniform_cover_hash = if all_have_cover {
            let first_hash = self.tracks[0].row.cover_hash.as_deref();
            self.tracks
                .iter()
                .all(|t| t.row.cover_hash.as_deref() == first_hash)
        } else {
            false
        };

        let (status_text, resolution_text, mime_text, size_text) = if !is_front_slot {
            (
                self.host.t("properties.unified.cover.slotEmpty", cx),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
            )
        } else {
            match &self.draft.cover_edit {
                UnifiedCoverDraft::Clear => (
                    self.host.t("inspector.cover.pendingRemove", cx),
                    "—".to_owned(),
                    "—".to_owned(),
                    "—".to_owned(),
                ),
                UnifiedCoverDraft::Replace {
                    path,
                    mime,
                    bytes,
                    dimensions,
                    ..
                } => (
                    self.host.t_args(
                        "inspector.cover.pendingFile",
                        &[("path", &path.to_string_lossy())],
                        cx,
                    ),
                    dimensions
                        .map(|(w, h)| format!("{w} × {h} px"))
                        .unwrap_or_else(|| unknown.clone()),
                    (*mime).to_owned(),
                    format_bytes(i64::try_from(bytes.len()).unwrap_or(0)),
                ),
                UnifiedCoverDraft::Keep => {
                    let status = if !any_has_cover {
                        self.host.t("inspector.cover.none", cx)
                    } else if self.tracks.len() == 1 || uniform_cover_hash {
                        self.host.t("properties.batch.cover.same", cx)
                    } else {
                        self.host.t("properties.batch.cover.mixed", cx)
                    };
                    if any_has_cover && (self.tracks.len() == 1 || uniform_cover_hash) {
                        if let Some(info) = &self.cover_info {
                            (
                                status,
                                info.dimensions
                                    .map(|(w, h)| format!("{w} × {h} px"))
                                    .unwrap_or_else(|| unknown.clone()),
                                info.mime.clone(),
                                format_bytes(info.size_bytes),
                            )
                        } else {
                            (status, unknown.clone(), unknown.clone(), unknown.clone())
                        }
                    } else if any_has_cover {
                        let mixed = self.host.t("properties.unified.multipleValues", cx);
                        (status, mixed.clone(), mixed.clone(), mixed)
                    } else {
                        (status, "—".to_owned(), "—".to_owned(), "—".to_owned())
                    }
                }
            }
        };

        let preview_size = CoverSize::custom_px(COVER_PREVIEW_SIDE_PX);
        let preview_el: AnyElement = if !is_front_slot {
            cover_placeholder(
                COVER_PREVIEW_SIDE_PX,
                IconName::Disc3,
                Some(self.host.t("properties.unified.cover.slotEmpty", cx)),
                theme,
            )
        } else {
            match &self.draft.cover_edit {
                UnifiedCoverDraft::Replace {
                    preview: Some(image),
                    ..
                } => img(image.clone())
                    .w(px(COVER_PREVIEW_SIDE_PX))
                    .h(px(COVER_PREVIEW_SIDE_PX))
                    .rounded(metrics::RADIUS_LG)
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                UnifiedCoverDraft::Clear => cover_placeholder(
                    COVER_PREVIEW_SIDE_PX,
                    IconName::Disc3,
                    Some(self.host.t("inspector.cover.none", cx)),
                    theme,
                ),
                _ if any_has_cover && (self.tracks.len() == 1 || uniform_cover_hash) => {
                    let rep = self.tracks.iter().find(|t| t.row.has_cover).map(|t| &t.row);
                    cover_art(&self.host, rep, preview_size, false, cx).into_any_element()
                }
                _ => cover_placeholder(
                    COVER_PREVIEW_SIDE_PX,
                    IconName::Disc3,
                    Some(if any_has_cover {
                        self.host.t("properties.batch.cover.mixed", cx)
                    } else {
                        self.host.t("inspector.cover.none", cx)
                    }),
                    theme,
                ),
            }
        };

        let pane_slot = cx.entity();
        let slot_tabs = MonoSegmentedTabs::new(
            SharedString::from(format!("properties-cover-slots-{tab_id}")),
            theme,
        )
        .size(ControlSize::Compact)
        .selected_index(self.cover_slot.index())
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.cover.slotFront", cx)).id(
                SharedString::from(format!("properties-cover-slot-front-{tab_id}")),
            ),
        )
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.cover.slotBack", cx)).id(
                SharedString::from(format!("properties-cover-slot-back-{tab_id}")),
            ),
        )
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.cover.slotDisc", cx)).id(
                SharedString::from(format!("properties-cover-slot-disc-{tab_id}")),
            ),
        )
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.cover.slotArtist", cx)).id(
                SharedString::from(format!("properties-cover-slot-artist-{tab_id}")),
            ),
        )
        .on_select(move |index, _, cx| {
            pane_slot.update(cx, |this, cx| {
                this.cover_slot = CoverSlot::from_index(index);
                cx.notify();
            });
        });

        let mut column = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_12)
            .child(div().flex_row_dir(cx).items_center().child(slot_tabs));

        if !can_write_cover {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("properties-cover-readonly-{tab_id}")),
                AlertTone::Warn,
                self.host.t("properties.unified.readonly.badge", cx),
                self.host.t("properties.unified.readonly.coverDisabled", cx),
                theme,
            ));
        }

        let pane_replace = cx.entity();
        let pane_clear = cx.entity();
        let pane_keep = cx.entity();
        let pane_drop = cx.entity();
        let accent_soft = theme.accent_soft;
        let drop_ring = focus_ring_on_surface(&theme);

        let mut actions = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_8)
            .when(editing, |row| {
                row.child(
                    MonoButton::new(
                        SharedString::from(format!("properties-cover-replace-{tab_id}")),
                        self.host.t("properties.unified.cover.replaceEllipsis", cx),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(ControlSize::Default)
                    .icon(IconName::Image)
                    .build(&theme, cx)
                    .disabled(!editable)
                    .on_click(move |_, _, cx| {
                        pane_replace.update(cx, |this, cx| this.pick_cover(cx));
                    }),
                )
                .child(
                    MonoButton::new(
                        SharedString::from(format!("properties-cover-clear-{tab_id}")),
                        self.host.t("properties.unified.cover.clear", cx),
                    )
                    .variant(MonoButtonVariant::DangerSoft)
                    .size(ControlSize::Default)
                    .icon(IconName::Trash)
                    .build(&theme, cx)
                    .disabled(
                        !editable
                            || (!any_has_cover
                                && matches!(self.draft.cover_edit, UnifiedCoverDraft::Keep))
                            || matches!(self.draft.cover_edit, UnifiedCoverDraft::Clear),
                    )
                    .on_click(move |_, _, cx| {
                        pane_clear.update(cx, |this, cx| {
                            this.draft.cover_edit = UnifiedCoverDraft::Clear;
                            this.publish_edit(cx);
                        });
                    }),
                )
            });

        if is_front_slot && !matches!(self.draft.cover_edit, UnifiedCoverDraft::Keep) && editable {
            actions = actions.child(
                MonoButton::new(
                    SharedString::from(format!("properties-cover-keep-{tab_id}")),
                    self.host.t("properties.unified.cover.keepOriginal", cx),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    pane_keep.update(cx, |this, cx| {
                        this.draft.cover_edit = UnifiedCoverDraft::Keep;
                        this.publish_edit(cx);
                    });
                }),
            );
        }

        if is_front_slot
            && self.track_ids.len() == 1
            && let Some(single) = self.tracks.first()
            && single.row.has_cover
        {
            let tid = single.row.id;
            let pane_export = cx.entity();
            actions = actions.child(
                MonoButton::new(
                    SharedString::from(format!("properties-cover-export-{tab_id}")),
                    self.host.t("properties.single.extractCover", cx),
                )
                .variant(MonoButtonVariant::Secondary)
                .size(ControlSize::Default)
                .icon(IconName::Download)
                .build(&theme, cx)
                .on_click(move |_, _, cx| {
                    pane_export.update(cx, |this, cx| this.export_single_cover(tid, cx));
                }),
            );
        }

        let cover_meta_table = KeyValueTable::new(
            SharedString::from(format!("properties-cover-meta-{tab_id}")),
            theme,
        )
        .key_col_width(COVER_META_KEY_COL_W)
        .row(cover_meta_row(
            format!("properties-cover-res-row-{tab_id}"),
            format!("properties-cover-resolution-{tab_id}"),
            self.host.t("properties.unified.cover.resolution", cx),
            resolution_text,
            theme,
            cx,
        ))
        .row(cover_meta_row(
            format!("properties-cover-mime-row-{tab_id}"),
            format!("properties-cover-mime-{tab_id}"),
            self.host.t("properties.unified.cover.mime", cx),
            mime_text,
            theme,
            cx,
        ))
        .row(cover_meta_row(
            format!("properties-cover-size-row-{tab_id}"),
            format!("properties-cover-size-{tab_id}"),
            self.host.t("properties.unified.cover.byteSize", cx),
            size_text,
            theme,
            cx,
        ));

        let card = SurfaceCard::subtle(theme)
            .id(SharedString::from(format!("track-cover-drop-{tab_id}")))
            .p(metrics::SPACE_16)
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .when(editable, |d| {
                d.drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.bg(accent_soft).shadow(drop_ring.clone())
                })
                .on_drop::<ExternalPaths>(move |paths, _, cx| {
                    if let Some(first) = paths.paths().first().cloned() {
                        pane_drop.update(cx, |this, cx| this.stage_cover(first, cx));
                    }
                })
            })
            .child(
                div()
                    .flex_row_dir(cx)
                    .flex_wrap()
                    .items_start()
                    .gap(metrics::SPACE_16)
                    .child(preview_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_8)
                            .child(
                                div()
                                    .id(SharedString::from(format!("track-cover-pending-{tab_id}")))
                                    .test_support()
                                    .text_size(metrics::FONT_SIZE_SM)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.fg)
                                    .child(observed_text(status_text)),
                            )
                            .child(cover_meta_table),
                    ),
            )
            .child(actions);

        column.child(card).into_any_element()
    }

    fn export_single_cover(&self, track_id: i64, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        let unavailable = self.host.t("inspector.cover.previewUnavailable", cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                let cover = app
                    .resolve_cover(track_id)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| unavailable.clone())?;
                let extension = match cover.mime.as_str() {
                    "image/jpeg" => "jpg",
                    "image/png" => "png",
                    "image/webp" => "webp",
                    _ => return Err(format!("{unavailable} ({})", cover.mime)),
                };
                if let Some(destination) = rfd::FileDialog::new()
                    .set_file_name(format!("cover.{extension}"))
                    .save_file()
                {
                    write_exported_cover(Path::new(&cover.file_path), &destination)
                        .map_err(|error| error.to_string())?;
                }
                Ok(())
            },
            |this, result, cx| {
                if let Err(error) = result {
                    this.host.services().push_toast(error, ToastTone::Err, cx);
                }
            },
        );
    }
}

fn cover_meta_row(
    row_id: String,
    value_id: String,
    label: String,
    value: String,
    theme: MonoTheme,
    cx: &gpui_kit::App,
) -> KeyValueTableRow {
    let val_el = div()
        .id(SharedString::from(value_id))
        .test_support()
        .aria_label(SharedString::from(value.clone()))
        .w_full()
        .min_w_0()
        .truncate()
        .font_family(mono_font_family(cx))
        .font_features(tabular_font_features())
        .text_size(metrics::FONT_SIZE_XS)
        .text_color(theme.fg)
        .text_start(cx)
        .child(observed_text(value));
    KeyValueTableRow::new(SharedString::from(row_id), label, val_el)
}
