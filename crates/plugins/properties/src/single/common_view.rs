//! Loaded-track layout and the common-fields grid.
use rv_ui_kit::components::{CoverSize, MonoButton, cover_placeholder};
use rv_ui_kit::components::{MonoInput, MonoInputSize};

use super::*;
use crate::view_mode;
use rv_ui_kit::theme::metrics;

impl SingleView {
    pub(super) fn render_loaded(
        &mut self,
        sub: SingleSubTab,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let track = self.bound_detail().cloned().expect("bound detail");
        let is_cue = track.row.cue_path.is_some();
        let read_only = self.read_only();
        let mut column = div().flex().flex_col().gap_2();
        if is_cue {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("track-cue-{tab_id}")),
                AlertTone::Cue,
                self.host.t("inspector.cue.notice", cx),
                "",
                theme,
            ));
        }
        if track.row.missing {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("track-missing-banner-{tab_id}")),
                AlertTone::Err,
                self.host.t("inspector.missingNotice", cx),
                "",
                theme,
            ));
        } else if !track.row.writable {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("track-readonly-{tab_id}")),
                AlertTone::Warn,
                self.host.t("inspector.readOnlyNotice", cx),
                "",
                theme,
            ));
        }
        if track.row.scan_error {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("track-unreadable-{tab_id}")),
                AlertTone::Err,
                self.host.t("inspector.unreadableNotice", cx),
                track.scan_error_message.clone().unwrap_or_default(),
                theme,
            ));
        }
        let body = match sub {
            SingleSubTab::Common => self.render_common(&track, tab_id, theme, width, cx),
            SingleSubTab::AllTags => {
                self.render_tags(tab_id, theme, is_cue || read_only || self.draft.saving, cx)
            }
            SingleSubTab::File => self.render_file(&track, tab_id, theme, width, cx),
        };
        column.child(body).into_any_element()
    }

    fn render_common(
        &self,
        track: &TrackDetail,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let is_cue = self.is_cue();
        let read_only = self.read_only();
        let editing = self.mode == PropertiesMode::Edit;
        let native = self.host.services().native_dialogs_enabled(cx);
        let show_path = self.draft.show_cover_path;
        let (pending, pending_mime) = match &self.draft.cover_edit {
            TrackCoverDraft::Clear => {
                (Some(self.host.t("inspector.cover.pendingRemove", cx)), None)
            }
            TrackCoverDraft::Replace { path, mime, .. } => (
                Some(self.host.t_args(
                    "inspector.cover.pendingFile",
                    &[("path", &path.to_string_lossy())],
                    cx,
                )),
                Some(*mime),
            ),
            TrackCoverDraft::Keep => (None, None),
        };
        let cover_cleared = matches!(self.draft.cover_edit, TrackCoverDraft::Clear);
        let has_cover_action =
            track.row.has_cover || !matches!(self.draft.cover_edit, TrackCoverDraft::Keep);
        let cover = if track.row.has_cover {
            cover_art(
                &self.host,
                Some(&track.row),
                CoverSize::Lg,
                cover_cleared,
                cx,
            )
            .into_any_element()
        } else {
            cover_placeholder(
                96.,
                IconName::Disc3,
                Some(self.host.t("inspector.cover.none", cx)),
                theme,
            )
        };
        let pane = cx.entity();
        let drop_pane = pane.clone();
        let track_id = track.row.id;
        div()
            .flex_row_dir(cx)
            .when(width < 360., |layout| layout.flex_col())
            .gap_3()
            .child(
                div()
                    .id(SharedString::from(format!("track-cover-drop-{tab_id}")))
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .when(width >= 360., |column| column.w(super::FIELD_LABEL_W))
                    .gap_1()
                    .when(editing, |column| {
                        column.on_drop(move |paths: &ExternalPaths, _window, cx| {
                            if let Some(path) = paths.paths().first().cloned() {
                                drop_pane.update(cx, |this, cx| this.stage_cover(path, cx));
                            }
                        })
                    })
                    .child(div().w_full().flex().justify_center().child(cover))
                    .when(
                        editing && native && track.row.has_cover && !cover_cleared,
                        |column| {
                            let pane = pane.clone();
                            column.child(
                                MonoButton::new(
                                    SharedString::from(format!("track-cover-extract-{tab_id}")),
                                    self.host.t("properties.single.extractCover", cx),
                                )
                                .size(MonoButtonSize::Xs)
                                .build(&theme, cx)
                                .w_full()
                                .on_click(move |_, _, cx| {
                                    pane.update(cx, |this, cx| this.extract_cover(track_id, cx))
                                }),
                            )
                        },
                    )
                    .children(pending.map(|text| {
                        div()
                            .id(SharedString::from(format!("track-cover-pending-{tab_id}")))
                            .test_support()
                            .aria_label(text.clone())
                            .when_some(pending_mime, |label, mime| label.aria_description(mime))
                            .text_size(metrics::FONT_SIZE_2XS)
                            .text_color(theme.fg_2)
                            .child(observed_text(text))
                    }))
                    .when(
                        editing && !is_cue && !read_only && !self.draft.saving,
                        |this| {
                            this.child({
                                let pane = pane.clone();
                                MonoButton::new(
                                    SharedString::from(format!("track-cover-replace-{tab_id}")),
                                    self.host.t("inspector.cover.replace", cx),
                                )
                                .size(MonoButtonSize::Xs)
                                .build(&theme, cx)
                                .w_full()
                                .on_click(
                                    move |_event, window, cx| {
                                        pane.update(cx, |this, cx| this.pick_cover(window, cx));
                                    },
                                )
                            })
                            .when(show_path, |this| {
                                this.child(
                                    MonoInput::new(&self.cover_path, theme)
                                        .size(MonoInputSize::Sm)
                                        .id(SharedString::from(format!(
                                            "track-cover-path-{tab_id}"
                                        )))
                                        .aria_label(self.host.t("inspector.cover.replace", cx)),
                                )
                                .child({
                                    let pane = pane.clone();
                                    MonoButton::new(
                                        SharedString::from(format!("track-cover-use-{tab_id}")),
                                        self.host.t("inspector.cover.useImage", cx),
                                    )
                                    .variant(MonoButtonVariant::Primary)
                                    .size(MonoButtonSize::Xs)
                                    .build(&theme, cx)
                                    .w_full()
                                    .on_click(
                                        move |_event, _window, cx| {
                                            pane.update(cx, |this, cx| this.use_cover_path(cx));
                                        },
                                    )
                                })
                            })
                            .when(has_cover_action, |this| {
                                let pane = pane.clone();
                                this.child(
                                    MonoButton::new(
                                        SharedString::from(format!("track-cover-remove-{tab_id}")),
                                        self.host.t("inspector.cover.remove", cx),
                                    )
                                    .variant(MonoButtonVariant::DangerGhost)
                                    .size(MonoButtonSize::Xs)
                                    .build(&theme, cx)
                                    .w_full()
                                    .on_click(
                                        move |_event, _window, cx| {
                                            pane.update(cx, |this, cx| {
                                                if this.can_edit()
                                                    && this.track_id == Some(track_id)
                                                {
                                                    this.draft.cover_edit = TrackCoverDraft::Clear;
                                                    this.publish_edit(cx);
                                                }
                                            });
                                        },
                                    ),
                                )
                            })
                            .when(
                                !matches!(self.draft.cover_edit, TrackCoverDraft::Keep),
                                |this| {
                                    let pane = pane.clone();
                                    this.child(
                                        MonoButton::new(
                                            SharedString::from(format!(
                                                "track-cover-cancel-{tab_id}"
                                            )),
                                            self.host.t("inspector.cover.cancel", cx),
                                        )
                                        .variant(MonoButtonVariant::Ghost)
                                        .size(MonoButtonSize::Xs)
                                        .build(&theme, cx)
                                        .w_full()
                                        .on_click(
                                            move |_event, _window, cx| {
                                                pane.update(cx, |this, cx| {
                                                    if this.can_edit()
                                                        && this.track_id == Some(track_id)
                                                    {
                                                        this.draft.cover_edit =
                                                            TrackCoverDraft::Keep;
                                                        this.publish_edit(cx);
                                                    }
                                                });
                                            },
                                        ),
                                    )
                                },
                            )
                        },
                    ),
            )
            .child(self.render_field_grid(tab_id, theme, width, cx))
            .into_any_element()
    }

    fn render_field_grid(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let specs = field_specs();
        let text_columns = form_grid_cols(width);
        let numeric_columns = if width >= 520. {
            5
        } else if width >= 360. {
            3
        } else {
            2
        };
        let mut form = div().flex().flex_col().gap_3().min_w_0().flex_1();
        for (specs, columns) in [
            (&specs[..6], text_columns),
            (&specs[6..11], numeric_columns),
            (&specs[11..13], text_columns),
            (&specs[13..], 1),
        ] {
            let mut grid = div().grid().grid_cols(columns).gap_2().min_w_0().w_full();
            for (index, spec) in specs.iter().enumerate() {
                let disabled = self.draft.saving
                    || self.read_only()
                    || (self.is_cue() && !CUE_KEYS.contains(&spec.key));
                let label = if spec.label_key.is_empty() {
                    spec.key.to_owned()
                } else {
                    self.host.t(spec.label_key, cx)
                };
                let cell = grid_cell(index, columns, cx);
                if self.mode == PropertiesMode::View {
                    let value = self
                        .draft
                        .baseline_fields
                        .get(spec.key)
                        .cloned()
                        .unwrap_or_default();
                    grid = grid.child(cell.child(view_mode::field(
                        format!("track-value-{tab_id}-{}", spec.key),
                        label,
                        value,
                        theme,
                        cx,
                    )));
                    continue;
                }
                let input = self.inputs.get(spec.key).cloned();
                grid = grid.child(
                    cell.flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(metrics::FONT_SIZE_2XS)
                                .text_color(theme.fg_3)
                                .child(observed_text(label.clone())),
                        )
                        .children(input.map(|input| {
                            let mut field = MonoInput::new(&input, theme)
                                .size(MonoInputSize::Md)
                                .id(SharedString::from(format!(
                                    "track-field-{tab_id}-{}",
                                    spec.key
                                )))
                                .disabled(disabled)
                                .aria_label(SharedString::from(label));
                            if spec.mono {
                                field = field.font_family(rv_ui_kit::theme::mono_font_family(cx));
                            }
                            field
                        })),
                );
            }
            form = form.child(grid);
        }
        form
    }
}

struct FieldSpec {
    key: &'static str,
    label_key: &'static str,
    mono: bool,
}

fn field_specs() -> [FieldSpec; 14] {
    [
        FieldSpec {
            key: "TITLE",
            label_key: "inspector.field.title",
            mono: false,
        },
        FieldSpec {
            key: "ARTIST",
            label_key: "inspector.field.artist",
            mono: false,
        },
        FieldSpec {
            key: "ALBUM",
            label_key: "inspector.field.album",
            mono: false,
        },
        FieldSpec {
            key: "ALBUMARTIST",
            label_key: "inspector.field.albumArtist",
            mono: false,
        },
        FieldSpec {
            key: "GENRE",
            label_key: "inspector.field.genre",
            mono: false,
        },
        FieldSpec {
            key: "COMPOSER",
            label_key: "properties.single.field.composer",
            mono: false,
        },
        FieldSpec {
            key: "DATE",
            label_key: "inspector.field.year",
            mono: true,
        },
        FieldSpec {
            key: "TRACKNUMBER",
            label_key: "inspector.field.trackNo",
            mono: true,
        },
        FieldSpec {
            key: "TRACKTOTAL",
            label_key: "properties.single.field.trackTotal",
            mono: true,
        },
        FieldSpec {
            key: "DISCNUMBER",
            label_key: "inspector.field.discNo",
            mono: true,
        },
        FieldSpec {
            key: "DISCTOTAL",
            label_key: "properties.single.field.discTotal",
            mono: true,
        },
        FieldSpec {
            key: "LYRICIST",
            label_key: "properties.single.field.lyricist",
            mono: false,
        },
        FieldSpec {
            key: "BPM",
            label_key: "properties.single.field.bpm",
            mono: true,
        },
        FieldSpec {
            key: "COMMENT",
            label_key: "inspector.field.comment",
            mono: false,
        },
    ]
}
