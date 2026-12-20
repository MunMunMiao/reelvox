//! Folder, file, CUE, and watched-folder chooser dialog (strictly non-typed native path selection).

use crate::state::{ImportDialogMode, Modal, WorkbenchState};
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt, TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    Styled, Subscription, Window, div, px,
};
use rv_components::badges::{AlertBanner, AlertTone};
use rv_components::{
    ControlSize, FieldLabel, ModalDialog, ModalFooter, MonoButton, MonoButtonVariant, MonoSpinner,
    MonoSwitch, ScrollArea, SurfaceCard,
};
use rv_ui_kit::theme::metrics;

const DIALOG_WIDTH: gpui_kit::Pixels = px(520.);
const DIALOG_BODY_MAX_H: gpui_kit::Pixels = px(440.);
const PATHS_LIST_MIN_H: gpui_kit::Pixels = px(72.);
const PATHS_LIST_MAX_H: gpui_kit::Pixels = px(160.);

/// Modal path importer backed exclusively by native OS pickers (or programmatic selection in tests).
#[derive(Debug)]
pub struct ImportPathDialog {
    state: Entity<WorkbenchState>,
    choose_focus: FocusHandle,
    body_scroll: ScrollHandle,
    paths_scroll: ScrollHandle,
    _sub: Subscription,
}

impl ImportPathDialog {
    pub fn new(
        state: Entity<WorkbenchState>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _sub = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            choose_focus: cx.focus_handle(),
            body_scroll: ScrollHandle::new(),
            paths_scroll: ScrollHandle::new(),
            _sub,
        }
    }
}

impl Render for ImportPathDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.state.read(cx).mono_theme();
        if !self.state.read(cx).allows_modal(Modal::Import) {
            return div()
                .id("import-dialog-covered")
                .test_support()
                .child(
                    ModalDialog::new("import-dialog-card", theme)
                        .open(false)
                        .restore_focus_on_close(false),
                )
                .into_any_element();
        }
        let open = self.state.read(cx).import_dialog_open();
        if !open {
            return div()
                .id("import-dialog-closed")
                .test_support()
                .child(ModalDialog::new("import-dialog-card", theme).open(false))
                .into_any_element();
        }
        let dialog = self.state.read(cx).import_dialog().clone();
        let is_watched_mode = dialog.mode == ImportDialogMode::WatchedFolder;
        let worklists: Vec<_> = self
            .state
            .read(cx)
            .worklists()
            .iter()
            .filter(|w| !w.is_watched_folder())
            .cloned()
            .collect();
        let (title_key, label_key, empty_key) = match dialog.mode {
            ImportDialogMode::Folder | ImportDialogMode::WatchedFolder => (
                "library.import.picker.title",
                "library.import.picker.label",
                "library.import.picker.placeholder",
            ),
            ImportDialogMode::Files => (
                "library.import.picker.filesTitle",
                "library.import.picker.label",
                "library.import.picker.placeholder",
            ),
            ImportDialogMode::Cue => (
                "library.import.picker.cueTitle",
                "library.import.picker.cueLabel",
                "library.import.picker.cuePlaceholder",
            ),
        };
        let workbench = self.state.read(cx);
        let title = workbench.t(title_key);
        let field_label = workbench.t(label_key);
        let empty_hint = workbench.t(empty_key);
        let loading = workbench.t("library.table.loadingMore");
        let scanning_label = workbench.t("library.import.scanningAria");
        let choose = workbench.t("library.import.picker.choose");
        let add = workbench.t("library.import.picker.add");
        let cancel = workbench.t("library.import.picker.cancel");
        let close_label = workbench.t("shell.close");
        let rescan_label = workbench.t("library.import.fullRescan");
        let mac = workbench.app().app_capabilities().platform == rv_core::SupportedPlatform::Darwin;
        let scanning = dialog.scanning;
        let selected_paths = split_import_paths(&dialog.paths_text);

        let state = self.state.clone();
        let choose_focus = self.choose_focus.clone();

        let paths_list = if selected_paths.is_empty() {
            SurfaceCard::recessed(theme)
                .id("import-paths")
                .min_h(PATHS_LIST_MIN_H)
                .p(metrics::SPACE_12)
                .flex()
                .items_center()
                .justify_center()
                .when(dialog.error.is_some(), |card| {
                    card.border_override(theme.err)
                })
                .child(
                    div()
                        .id("import-paths-empty")
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_3)
                        .test_text(SharedString::from(empty_hint.clone()))
                        .child(empty_hint)
                        .test_support(),
                )
                .into_any_element()
        } else {
            let font_mono = rv_ui_kit::theme::mono_font_family(cx);
            SurfaceCard::recessed(theme)
                .when(dialog.error.is_some(), |card| {
                    card.border_override(theme.err)
                })
                .child(
                    ScrollArea::new("import-paths", self.paths_scroll.clone())
                        .max_height(PATHS_LIST_MAX_H)
                        .theme(theme)
                        .min_h(PATHS_LIST_MIN_H)
                        .p(metrics::SPACE_6)
                        .flex()
                        .flex_col()
                        .gap(metrics::SPACE_4)
                        .children(selected_paths.iter().enumerate().map(|(idx, path)| {
                            let state_rm = state.clone();
                            let rm_label = format!("{close_label} {path}");
                            SurfaceCard::stage(theme)
                                .id(SharedString::from(format!("import-path-row-{idx}")))
                                .w_full()
                                .px(metrics::SPACE_8)
                                .py(metrics::SPACE_4)
                                .rounded(metrics::RADIUS_SM)
                                .flex_row_dir(cx)
                                .items_center()
                                .justify_between()
                                .gap(metrics::SPACE_8)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .font_family(font_mono.clone())
                                        .text_left()
                                        .text_size(metrics::FONT_SIZE_XS)
                                        .text_color(theme.fg)
                                        .test_text(SharedString::from(path.clone()))
                                        .child(path.clone()),
                                )
                                .child(
                                    MonoButton::icon_only(
                                        SharedString::from(format!("import-path-remove-{idx}")),
                                        IconName::X,
                                        rm_label,
                                    )
                                    .variant(MonoButtonVariant::Ghost)
                                    .size(ControlSize::Compact)
                                    .build(&theme, cx)
                                    .disabled(scanning)
                                    .on_click(
                                        move |_, _, cx| {
                                            state_rm.update(cx, |s, cx| {
                                                s.remove_import_path_at(idx, cx);
                                            });
                                        },
                                    ),
                                )
                        })),
                )
                .into_any_element()
        };

        let modal = ModalDialog::new("import-dialog-card", theme)
            .open(true)
            .p(metrics::SPACE_20)
            .gap(metrics::SPACE_16)
            .width(DIALOG_WIDTH)
            .max_width(gpui_kit::relative(0.92))
            .max_height(gpui_kit::relative(0.82))
            .accessibility_label(title.clone())
            .title(title)
            .close_button("import-close", close_label, scanning)
            .initial_focus(choose_focus)
            .close_on_escape(!scanning)
            .close_on_backdrop_press(!scanning)
            .can_close(move || !scanning)
            .on_close({
                let state = state.clone();
                move |_, cx| {
                    state.update(cx, |state, cx| state.close_import_dialog(cx));
                }
            })
            .on_key_down({
                let state = state.clone();
                move |event, _window, cx| {
                    let primary = if mac {
                        event.keystroke.modifiers.platform
                    } else {
                        event.keystroke.modifiers.control
                    };
                    if !scanning && event.keystroke.key == "enter" && primary {
                        submit_paths(&state, cx);
                        cx.stop_propagation();
                    }
                }
            })
            .child(
                ScrollArea::new("import-dialog-body", self.body_scroll.clone())
                    .max_height(DIALOG_BODY_MAX_H)
                    .theme(theme)
                    .p(metrics::SPACE_4)
                    .flex()
                    .flex_col()
                    .gap(metrics::SPACE_12)
                    .when(!is_watched_mode && !worklists.is_empty(), |body| {
                        body.child(
                            div()
                                .flex_row_dir(cx)
                                .gap(metrics::SPACE_4)
                                .flex_wrap()
                                .children(worklists.iter().map(|worklist| {
                                    let id = worklist.id;
                                    let selected = dialog.target_worklist_id == Some(id);
                                    let state = state.clone();
                                    MonoButton::new(
                                        SharedString::from(format!("import-worklist-{id}")),
                                        worklist.name.clone(),
                                    )
                                    .size(ControlSize::Compact)
                                    .active_toggle(selected)
                                    .theme(theme)
                                    .disabled(scanning)
                                    .on_click(
                                        move |_event, _window, cx| {
                                            if state.read(cx).import_dialog().scanning {
                                                return;
                                            }
                                            state.update(cx, |state, cx| {
                                                state.set_import_worklist(id, cx)
                                            });
                                        },
                                    )
                                })),
                        )
                    })
                    .when(!is_watched_mode, |body| {
                        body.child(
                            div()
                                .id("import-full-rescan")
                                .test_support()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_8)
                                .child(
                                    MonoSwitch::new("import-full-rescan-switch", theme)
                                        .disabled(scanning)
                                        .checked(dialog.full_rescan)
                                        .label(SharedString::from(rescan_label))
                                        .on_click({
                                            let state = state.clone();
                                            move |checked, _window, cx| {
                                                if state.read(cx).import_dialog().scanning {
                                                    return;
                                                }
                                                let checked = *checked;
                                                state.update(cx, |state, cx| {
                                                    state.set_import_full_rescan(checked, cx);
                                                });
                                            }
                                        }),
                                ),
                        )
                    })
                    .child(FieldLabel::new(field_label, theme))
                    .child(paths_list)
                    .when(scanning, |this| {
                        this.child(
                            div()
                                .id("import-scanning")
                                .role(gpui_kit::Role::Status)
                                .test_support()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap(metrics::SPACE_8)
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .aria_label(scanning_label.clone())
                                .child(MonoSpinner::new("import-spinner").color(theme.fg_2))
                                .child(loading),
                        )
                    })
                    .children(dialog.error.clone().map(|error| {
                        AlertBanner::new("import-error", AlertTone::Err, "", error, theme).compact()
                    }))
                    .children(dialog.report.clone().map(|report| {
                        let summary = self.state.read(cx).t_args(
                            "library.import.summary",
                            &[
                                ("added", &report.added.to_string()),
                                ("updated", &report.updated.to_string()),
                                ("skipped", &report.skipped.to_string()),
                                ("failed", &report.failed.to_string()),
                            ],
                        );
                        div()
                            .id("import-report")
                            .test_support()
                            .flex()
                            .flex_col()
                            .gap(metrics::SPACE_4)
                            .text_size(metrics::FONT_SIZE_SM)
                            .text_color(theme.fg)
                            .aria_label(SharedString::from(summary.clone()))
                            .child(summary)
                            .children(report.failures.iter().take(8).map(|failure| {
                                div()
                                    .text_color(theme.err)
                                    .child(format!("{} {}", failure.path, failure.message))
                            }))
                    })),
            )
            .footer(
                ModalFooter::new()
                    .justify_between()
                    .child(
                        MonoButton::new("import-choose", choose)
                            .variant(MonoButtonVariant::Secondary)
                            .icon(IconName::FolderOpen)
                            .build(&theme, cx)
                            .track_focus(&self.choose_focus)
                            .disabled(scanning)
                            .on_click({
                                let state = state.clone();
                                move |_event, _window, cx| {
                                    if state.read(cx).import_dialog().scanning {
                                        return;
                                    }
                                    state.update(cx, |state, cx| state.pick_import_paths(cx));
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .justify_end()
                            .items_center()
                            .gap(metrics::SPACE_8)
                            .child(
                                MonoButton::new("import-cancel", cancel)
                                    .variant(MonoButtonVariant::Ghost)
                                    .build(&theme, cx)
                                    .disabled(scanning)
                                    .on_click({
                                        let state = state.clone();
                                        move |_event, _window, cx| {
                                            state.update(cx, |state, cx| {
                                                state.close_import_dialog(cx)
                                            });
                                        }
                                    }),
                            )
                            .child(
                                MonoButton::new("import-add", add)
                                    .variant(MonoButtonVariant::Primary)
                                    .build(&theme, cx)
                                    .disabled(scanning)
                                    .on_click({
                                        let state = state.clone();
                                        move |_, _, cx| submit_paths(&state, cx)
                                    }),
                            ),
                    ),
            );

        div()
            .id("import-dialog")
            .test_support()
            .absolute()
            .inset_0()
            .child(modal)
            .into_any_element()
    }
}

fn submit_paths(state: &Entity<WorkbenchState>, cx: &mut gpui_kit::App) {
    state.update(cx, |state, cx| {
        if state.import_dialog_mode() == ImportDialogMode::WatchedFolder {
            state.submit_watched_import_dialog(cx);
            return;
        }
        let dialog = state.import_dialog();
        state.import_paths(
            split_import_paths(&dialog.paths_text),
            dialog.full_rescan,
            cx,
        );
    });
}

/// Split newline-separated chosen paths on LF or CRLF, dropping blank lines.
pub(crate) fn split_import_paths(text: &str) -> Vec<String> {
    text.split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}
