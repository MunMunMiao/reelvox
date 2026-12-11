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
        let banners = [
            (
                is_cue,
                "track-cue",
                AlertTone::Cue,
                "inspector.cue.notice",
                String::new(),
            ),
            (
                track.row.missing,
                "track-missing-banner",
                AlertTone::Err,
                "inspector.missingNotice",
                String::new(),
            ),
            (
                !track.row.missing && !track.row.writable,
                "track-readonly",
                AlertTone::Warn,
                "inspector.readOnlyNotice",
                String::new(),
            ),
            (
                track.row.scan_error,
                "track-unreadable",
                AlertTone::Err,
                "inspector.unreadableNotice",
                track.scan_error_message.clone().unwrap_or_default(),
            ),
        ];
        for (show, prefix, tone, title_key, detail) in banners {
            if show {
                column = column.child(AlertBanner::new(
                    SharedString::from(format!("{prefix}-{tab_id}")),
                    tone,
                    self.host.t(title_key, cx),
                    detail,
                    theme,
                ));
            }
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
        let cover_btn =
            |id: &str,
             label_key: &str,
             variant: MonoButtonVariant,
             cx: &mut Context<Self>,
             on_click: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
                let pane = pane.clone();
                MonoButton::new(
                    SharedString::from(format!("{id}-{tab_id}")),
                    self.host.t(label_key, cx),
                )
                .variant(variant)
                .size(MonoButtonSize::Xs)
                .build(&theme, cx)
                .w_full()
                .on_click(move |_, window, cx| {
                    pane.update(cx, |this, cx| on_click(this, window, cx))
                })
            };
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
                            column.child(cover_btn(
                                "track-cover-extract",
                                "properties.single.extractCover",
                                MonoButtonVariant::Secondary,
                                cx,
                                Box::new(move |this, _, cx| this.extract_cover(track_id, cx)),
                            ))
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
                            this.child(cover_btn(
                                "track-cover-replace",
                                "inspector.cover.replace",
                                MonoButtonVariant::Secondary,
                                cx,
                                Box::new(|this, window, cx| this.pick_cover(window, cx)),
                            ))
                            .when(show_path, |this| {
                                this.child(
                                    MonoInput::new(&self.cover_path, theme)
                                        .size(MonoInputSize::Sm)
                                        .id(SharedString::from(format!(
                                            "track-cover-path-{tab_id}"
                                        )))
                                        .aria_label(self.host.t("inspector.cover.replace", cx)),
                                )
                                .child(cover_btn(
                                    "track-cover-use",
                                    "inspector.cover.useImage",
                                    MonoButtonVariant::Primary,
                                    cx,
                                    Box::new(|this, _, cx| this.use_cover_path(cx)),
                                ))
                            })
                            .when(has_cover_action, |this| {
                                this.child(cover_btn(
                                    "track-cover-remove",
                                    "inspector.cover.remove",
                                    MonoButtonVariant::DangerGhost,
                                    cx,
                                    Box::new(move |this, _, cx| {
                                        if this.can_edit() && this.track_id == Some(track_id) {
                                            this.draft.cover_edit = TrackCoverDraft::Clear;
                                            this.publish_edit(cx);
                                        }
                                    }),
                                ))
                            })
                            .when(
                                !matches!(self.draft.cover_edit, TrackCoverDraft::Keep),
                                |this| {
                                    this.child(cover_btn(
                                        "track-cover-cancel",
                                        "inspector.cover.cancel",
                                        MonoButtonVariant::Ghost,
                                        cx,
                                        Box::new(move |this, _, cx| {
                                            if this.can_edit() && this.track_id == Some(track_id) {
                                                this.draft.cover_edit = TrackCoverDraft::Keep;
                                                this.publish_edit(cx);
                                            }
                                        }),
                                    ))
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
            (&FIELD_SPECS[..6], text_columns),
            (&FIELD_SPECS[6..11], numeric_columns),
            (&FIELD_SPECS[11..13], text_columns),
            (&FIELD_SPECS[13..], 1),
        ] {
            let mut grid = div().grid().grid_cols(columns).gap_2().min_w_0().w_full();
            for (index, &(key, label_key, mono)) in specs.iter().enumerate() {
                let disabled = self.draft.saving
                    || self.read_only()
                    || (self.is_cue() && !CUE_KEYS.contains(&key));
                let label = if label_key.is_empty() {
                    key.to_owned()
                } else {
                    self.host.t(label_key, cx)
                };
                let cell = grid_cell(index, columns, cx);
                if self.mode == PropertiesMode::View {
                    let value = self
                        .draft
                        .baseline_fields
                        .get(key)
                        .cloned()
                        .unwrap_or_default();
                    grid = grid.child(cell.child(view_mode::field(
                        format!("track-value-{tab_id}-{key}"),
                        label,
                        value,
                        theme,
                        cx,
                    )));
                    continue;
                }
                let input = self.inputs.get(key).cloned();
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
                                .id(SharedString::from(format!("track-field-{tab_id}-{key}")))
                                .disabled(disabled)
                                .aria_label(SharedString::from(label));
                            if mono {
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

const FIELD_SPECS: &[(&str, &str, bool)] = &[
    ("TITLE", "inspector.field.title", false),
    ("ARTIST", "inspector.field.artist", false),
    ("ALBUM", "inspector.field.album", false),
    ("ALBUMARTIST", "inspector.field.albumArtist", false),
    ("GENRE", "inspector.field.genre", false),
    ("COMPOSER", "properties.single.field.composer", false),
    ("DATE", "inspector.field.year", true),
    ("TRACKNUMBER", "inspector.field.trackNo", true),
    ("TRACKTOTAL", "properties.single.field.trackTotal", true),
    ("DISCNUMBER", "inspector.field.discNo", true),
    ("DISCTOTAL", "properties.single.field.discTotal", true),
    ("LYRICIST", "properties.single.field.lyricist", false),
    ("BPM", "properties.single.field.bpm", true),
    ("COMMENT", "inspector.field.comment", false),
];
