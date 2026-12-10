//! Field and cover sections of the batch editor form.
use rv_ui_kit::components::{CoverArt, CoverSize, MonoButton, SurfaceCard, compact_select};
use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::components::{MonoSegmentedTab, MonoSegmentedTabs};
use rv_ui_kit::theme::metrics;

use super::*;
use crate::view_mode;
use rv_plugin_api::pane::form_grid_cols;

/// Label column of the batch-edit form, and the cover thumbnail beside its cover field.
const FIELD_LABEL_W: gpui_kit::Rems = gpui_kit::rems(88. / rv_core::REM_BASE_PX);
const COVER_PREVIEW_SIZE: gpui_kit::Rems = gpui_kit::rems(44. / rv_core::REM_BASE_PX);

impl BatchView {
    pub(super) fn render_body(
        &self,
        tab_id: &str,
        sub: BatchSubTab,
        theme: rv_ui_kit::theme::MonoTheme,
        validation: Option<String>,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let viewing = self.mode == PropertiesMode::View;
        let sub = if viewing && sub == BatchSubTab::Rules {
            BatchSubTab::Common
        } else {
            sub
        };
        let tabs = [
            (
                SharedString::from(format!("multi-sub-common-{tab_id}")),
                self.host.t("properties.batch.segment.common", cx),
                BatchSubTab::Common,
            ),
            (
                SharedString::from(format!("multi-sub-cover-{tab_id}")),
                self.host.t("properties.batch.segment.cover", cx),
                BatchSubTab::Cover,
            ),
        ];
        let pane = cx.entity();
        let on_select =
            move |target, cx: &mut App| pane.update(cx, |this, cx| this.set_sub_tab(target, cx));
        let tabs = if viewing {
            dock_segmented_tabs("multi-properties-tabs", None, tabs, sub, theme, on_select)
                .into_any_element()
        } else {
            let [common, cover] = tabs;
            let rules = (
                SharedString::from(format!("multi-sub-rules-{tab_id}")),
                self.host.t("properties.batch.segment.rules", cx),
                BatchSubTab::Rules,
            );
            dock_segmented_tabs(
                "multi-properties-tabs",
                None,
                [common, cover, rules],
                sub,
                theme,
                on_select,
            )
            .into_any_element()
        };
        let mut column = div().flex().flex_col().gap_2().child(tabs);
        if viewing {
            let body =
                if sub == BatchSubTab::Cover {
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(observed_text(
                            self.host.t("properties.batch.coverHeading", cx),
                        ))
                        .child(self.cover_kind_label(cx))
                        .child(self.current_cover(false, cx))
                } else {
                    let cols = form_grid_cols(width);
                    div().grid().grid_cols(cols).gap_2().children(
                        BATCH_FIELDS.iter().enumerate().map(
                            |(index, (key, summary_key, label_key))| {
                                grid_cell(index, cols, cx).child(view_mode::field(
                                    format!("batch-value-{tab_id}-{key}"),
                                    self.host.t(label_key, cx),
                                    shared_text(self.summary.as_ref(), summary_key, &self.host, cx),
                                    theme,
                                    cx,
                                ))
                            },
                        ),
                    )
                };
            return column.child(body).into_any_element();
        }
        if let Some(message) = validation {
            column = column.child(AlertBanner::new(
                SharedString::from(format!("multi-validation-{tab_id}")),
                AlertTone::Err,
                message,
                "",
                theme,
            ));
        }
        let editor = match sub {
            BatchSubTab::Common => self.render_fields(tab_id, theme, cx),
            BatchSubTab::Cover => self.render_cover(tab_id, theme, cx),
            BatchSubTab::Rules => self.render_rules(tab_id, theme, cx),
        };
        column
            .child(
                div()
                    .when(width >= 640., |grid| grid.flex_row_dir(cx).items_start())
                    .when(width < 640., |grid| grid.flex().flex_col())
                    .gap_3()
                    .children(
                        [
                            ("editor", 1.05, editor),
                            ("preview", 1., self.render_preview(tab_id, theme, cx)),
                        ]
                        .into_iter()
                        .map(|(area, grow, content)| {
                            div()
                                .id(SharedString::from(format!("multi-layout-{area}-{tab_id}")))
                                .test_support()
                                .min_w(px(0.))
                                .when(width >= 640., |column| {
                                    column.flex_basis(px(0.)).flex_grow(grow)
                                })
                                .child(content)
                        }),
                    ),
            )
            .into_any_element()
    }

    fn mode_select(
        &self,
        tab_id: &str,
        key: &'static str,
        current: FieldMode,
        label: &str,
        theme: &rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = cx.entity().downgrade();
        let id = format!("batch-mode-{tab_id}-{key}");
        let options = [FieldMode::Keep, FieldMode::Set, FieldMode::Clear]
            .into_iter()
            .map(|mode| {
                (
                    format!("{id}-{}", mode_id(mode)),
                    self.host.t(mode_label_key(mode), cx),
                    mode,
                    mode == current,
                )
            })
            .collect();
        compact_select(
            MonoButton::new(
                SharedString::from(id),
                self.host.t(mode_label_key(current), cx),
            )
            .size(MonoButtonSize::Xs)
            .build(theme, cx)
            .accessibility_label(self.host.t_args(
                "properties.batch.fieldModeLabel",
                &[("field", label)],
                cx,
            )),
            options,
            *theme,
            move |mode, cx| {
                let _ = pane.update(cx, |this, cx| this.set_mode(key, mode, cx));
            },
        )
    }

    fn render_fields(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let mut list = div().flex().flex_col().gap_1();
        for (key, summary_key, label_key) in BATCH_FIELDS {
            let label = self.host.t(label_key, cx);
            let mode = self
                .draft
                .modes
                .get(*key)
                .copied()
                .unwrap_or(FieldMode::Keep);
            let shared = shared_text(self.summary.as_ref(), summary_key, &self.host, cx);
            let input = self.inputs.get(*key).cloned();
            list = list.child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .w(FIELD_LABEL_W)
                            .min_w(px(0.))
                            .text_color(theme.fg_3)
                            .child(label.clone()),
                    )
                    .child(self.mode_select(tab_id, key, mode, &label, &theme, cx))
                    .children(input.map(|input| {
                        div().flex_1().min_w(px(0.)).child(
                            MonoInput::new(&input, theme)
                                .size(MonoInputSize::Sm)
                                .id(SharedString::from(format!("batch-field-{tab_id}-{key}")))
                                .disabled(mode == FieldMode::Clear)
                                .aria_label(SharedString::from(label)),
                        )
                    }))
                    .child(
                        div()
                            .id(SharedString::from(format!("batch-shared-{tab_id}-{key}")))
                            .test_support()
                            .aria_label(SharedString::from(shared))
                            .size(px(0.)),
                    ),
            );
        }
        list.into_any_element()
    }

    fn render_cover(
        &self,
        tab_id: &str,
        theme: rv_ui_kit::theme::MonoTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let sample = self
            .summary
            .as_ref()
            .and_then(|summary| summary.cover.sample_track_id);
        let status = match self.draft.cover_edit.as_ref() {
            CoverEdit::Keep => None,
            CoverEdit::Clear => Some(self.host.t("properties.batch.cover.willRemove", cx)),
            CoverEdit::CopyFromTrack { .. } => {
                Some(self.host.t("properties.batch.cover.willCopyFirst", cx))
            }
            CoverEdit::SetFile { path } => Some(self.host.t_args(
                "properties.batch.cover.willReplace",
                &[("path", path)],
                cx,
            )),
            CoverEdit::SetBase64 { .. } => self.draft.cover_preview.as_ref().map(|(path, _)| {
                self.host.t_args(
                    "properties.batch.cover.willReplace",
                    &[("path", &path.to_string_lossy())],
                    cx,
                )
            }),
        };
        let clear = matches!(self.draft.cover_edit.as_ref(), CoverEdit::Clear);
        let copy = matches!(
            self.draft.cover_edit.as_ref(),
            CoverEdit::CopyFromTrack { .. }
        );
        let native = self.host.services().native_dialogs_enabled(cx);
        let pane = cx.entity();
        let drop_pane = pane.clone();
        div()
            .id(SharedString::from(format!("multi-cover-drop-{tab_id}")))
            .test_support()
            .flex()
            .flex_col()
            .gap_2()
            .on_drop(move |paths: &ExternalPaths, _window, cx| {
                if let Some(path) = paths.paths().first().cloned() {
                    drop_pane.update(cx, |this, cx| this.stage_cover(path, cx));
                }
            })
            .child(observed_text(
                self.host.t("properties.batch.coverHeading", cx),
            ))
            .child(self.cover_kind_label(cx))
            .children(self.draft.cover_preview.as_ref().map(|(_, image)| {
                div()
                    .id(SharedString::from(format!("multi-cover-preview-{tab_id}")))
                    .test_support()
                    .relative()
                    .size(COVER_PREVIEW_SIZE)
                    .rounded(metrics::RADIUS_MD)
                    .bg(theme.bg_subtle)
                    .overflow_hidden()
                    .child(
                        img(image.clone())
                            .id("multi-cover-preview-image")
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .test_support(),
                    )
                    .child(
                        SurfaceCard::recessed(theme)
                            .absolute()
                            .inset_0()
                            .bg(gpui_kit::transparent_black())
                            .rounded(metrics::RADIUS_MD),
                    )
            }))
            .when(self.draft.cover_preview.is_none(), |this| {
                this.child(self.current_cover(clear, cx))
            })
            .child({
                let mut tabs = vec![
                    MonoSegmentedTab::new(self.host.t("properties.batch.cover.keep", cx))
                        .id(format!("multi-cover-keep-{tab_id}")),
                    MonoSegmentedTab::new(self.host.t("properties.batch.cover.clear", cx))
                        .id(format!("multi-cover-clear-{tab_id}")),
                ];
                if sample.is_some() {
                    tabs.push(
                        MonoSegmentedTab::new(
                            self.host.t("properties.batch.cover.copyFromFirst", cx),
                        )
                        .id(format!("multi-cover-copy-{tab_id}")),
                    );
                }
                let choose_index = tabs.len();
                tabs.push(
                    MonoSegmentedTab::new(self.host.t("properties.batch.cover.choose", cx))
                        .id(format!("multi-cover-choose-{tab_id}")),
                );
                let selected = if clear {
                    1
                } else if copy && sample.is_some() {
                    2
                } else if matches!(self.draft.cover_edit.as_ref(), CoverEdit::Keep) {
                    0
                } else {
                    choose_index
                };
                let pane = pane.clone();
                MonoSegmentedTabs::new(format!("multi-cover-actions-{tab_id}"), theme)
                    .size(MonoButtonSize::Xs)
                    .selected_index(selected)
                    .tabs(tabs)
                    .on_select(move |index, window, cx| {
                        pane.update(cx, |this, cx| {
                            if index != choose_index {
                                let edit = match index {
                                    0 => CoverEdit::Keep,
                                    1 => CoverEdit::Clear,
                                    _ => CoverEdit::CopyFromTrack {
                                        source_track_id: sample
                                            .expect("copy segment requires a sample track"),
                                    },
                                };
                                this.draft.set_cover(edit);
                                this.note_edit(cx);
                                return;
                            }
                            if !this.host.services().native_dialogs_enabled(cx) {
                                this.cover_path
                                    .update(cx, |input, cx| input.focus(window, cx));
                                cx.notify();
                                return;
                            }
                            let filter_name = this.host.t("inspector.cover.fileFilterName", cx);
                            spawn_blocking(
                                &this.host,
                                cx,
                                move || {
                                    rfd::FileDialog::new()
                                        .add_filter(&filter_name, &["jpg", "jpeg", "png", "webp"])
                                        .pick_file()
                                },
                                |this, path, cx| {
                                    if let Some(path) = path {
                                        this.stage_cover(path, cx);
                                    }
                                },
                            );
                        });
                    })
            })
            .children(status.map(|status| {
                div()
                    .id(SharedString::from(format!("multi-cover-status-{tab_id}")))
                    .test_support()
                    .aria_label(SharedString::from(status.clone()))
                    .text_color(theme.fg_2)
                    .child(status)
            }))
            .when(!native, |this| {
                let pane = pane.clone();
                this.child(
                    div().min_w(px(0.)).child(
                        MonoInput::new(&self.cover_path, theme)
                            .size(MonoInputSize::Sm)
                            .id(SharedString::from(format!("multi-cover-path-{tab_id}")))
                            .aria_label(self.host.t("inspector.cover.replace", cx)),
                    ),
                )
                .child(
                    MonoButton::new(
                        SharedString::from(format!("multi-cover-use-{tab_id}")),
                        self.host.t("inspector.cover.useImage", cx),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .on_click(move |_e, _w, cx| {
                        pane.update(cx, |this, cx| {
                            let path = js_trim(&this.draft.cover_path_text).to_owned();
                            if !path.is_empty() {
                                this.stage_cover(PathBuf::from(path), cx);
                            }
                        })
                    }),
                )
            })
            .into_any_element()
    }

    fn cover_kind_label(&self, cx: &App) -> String {
        let kind = self
            .summary
            .as_ref()
            .map_or(SelectionCoverKind::None, |summary| summary.cover.kind);
        self.host.t(
            match kind {
                SelectionCoverKind::Same => "properties.batch.cover.same",
                SelectionCoverKind::Mixed => "properties.batch.cover.mixed",
                SelectionCoverKind::None => "properties.batch.cover.none",
            },
            cx,
        )
    }

    fn current_cover(&self, cleared: bool, cx: &mut App) -> CoverArt {
        let row = self
            .summary
            .as_ref()
            .and_then(|summary| summary.cover.sample_track_id)
            .and_then(|id| self.tracks.get(&id))
            .map(|track| &track.row);
        cover_art(&self.host, row, CoverSize::Md, cleared, cx)
    }
}

pub(super) fn toggle_line(
    pane: &Entity<BatchView>,
    id: String,
    label: String,
    on: bool,
    _theme: rv_ui_kit::theme::MonoTheme,
    _cx: &App,
    toggle: impl Fn(&mut BatchView, &mut Context<BatchView>) + 'static,
) -> MonoCheckbox {
    let pane = pane.clone();
    MonoCheckbox::new(SharedString::from(id))
        .xsmall()
        .checked(on)
        .accessibility_label(label.clone())
        .child(observed_text(label))
        .on_change(move |_, _w, cx| pane.update(cx, |this, cx| toggle(this, cx)))
}

fn mode_id(mode: FieldMode) -> &'static str {
    match mode {
        FieldMode::Keep => "keep",
        FieldMode::Set => "set",
        FieldMode::Clear => "clear",
    }
}

fn mode_label_key(mode: FieldMode) -> &'static str {
    match mode {
        FieldMode::Keep => "properties.batch.modeKeep",
        FieldMode::Set => "properties.batch.modeOverwrite",
        FieldMode::Clear => "properties.batch.modeClear",
    }
}

pub(super) fn summary_key(tag: &str) -> &'static str {
    BATCH_FIELDS
        .iter()
        .find(|(key, _, _)| *key == tag)
        .map(|(_, summary, _)| *summary)
        .unwrap_or("title")
}

pub(super) fn shared_text(
    summary: Option<&SelectionSummary>,
    key: &str,
    host: &PluginHost,
    cx: &App,
) -> String {
    let Some(summary) = summary else {
        return host.t("properties.batch.emptyValue", cx);
    };
    match summary.shared_fields.get(key) {
        Some(SelectionSharedField::Same { value }) => value.clone(),
        Some(SelectionSharedField::Mixed) => host.t("properties.batch.mixed", cx),
        _ => host.t("properties.batch.emptyValue", cx),
    }
}
