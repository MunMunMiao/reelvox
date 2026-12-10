//! Folder, file, and CUE import dialog.

use crate::state::{ImportDialogMode, Modal, WorkbenchState};
use gpui_kit::base::{Disableable, LogicalStyledExt, TestSupportExt};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Entity, Focusable, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window, div, px,
};
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::badges::{AlertBanner, AlertTone};
use rv_ui_kit::components::modal_dialog::ModalDialog;
use rv_ui_kit::components::{FieldLabel, MonoTextarea};
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant};
use rv_ui_kit::theme::metrics;

/// Import dialog width and the height of its multi-line paths field (about four lines).
const DIALOG_WIDTH: gpui_kit::Pixels = px(520.);
const PATHS_INPUT_H: gpui_kit::Rems = gpui_kit::rems(88. / rv_core::REM_BASE_PX);

/// Modal path importer. The native picker stays off unless production enables it.
#[derive(Debug)]
pub struct ImportPathDialog {
    state: Entity<WorkbenchState>,
    paths: Entity<TextareaState>,
    synced_placeholder: String,
    _sub: Subscription,
}

impl ImportPathDialog {
    pub fn new(state: Entity<WorkbenchState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let paths = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .soft_wrap(true)
                .placeholder("")
        });
        let _sub = cx.subscribe(&paths, {
            let state = state.clone();
            move |_this, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    state.update(cx, |state, cx| state.set_import_paths_text(text, cx));
                }
            }
        });
        Self {
            state,
            paths,
            synced_placeholder: String::new(),
            _sub,
        }
    }
}

impl Render for ImportPathDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let worklists = self.state.read(cx).worklists().to_vec();
        let (title_key, body_key, label_key, placeholder_key) = match dialog.mode {
            ImportDialogMode::Folder => (
                "library.import.picker.title",
                "library.import.picker.description",
                "library.import.picker.label",
                "library.import.picker.placeholder",
            ),
            ImportDialogMode::Files => (
                "library.import.picker.filesTitle",
                "library.import.picker.filesDescription",
                "library.import.picker.label",
                "library.import.picker.placeholder",
            ),
            ImportDialogMode::Cue => (
                "library.import.picker.cueTitle",
                "library.import.picker.cueDescription",
                "library.import.picker.cueLabel",
                "library.import.picker.cuePlaceholder",
            ),
        };
        let title = self.state.read(cx).t(title_key);
        let body = self.state.read(cx).t(body_key);
        let field_label = self.state.read(cx).t(label_key);
        let placeholder = self.state.read(cx).t(placeholder_key);
        let loading = self.state.read(cx).t("library.table.loadingMore");
        let scanning_label = self.state.read(cx).t("library.import.scanningAria");
        let choose = self.state.read(cx).t("library.import.picker.choose");
        let add = self.state.read(cx).t("library.import.picker.add");
        let cancel = self.state.read(cx).t("library.import.picker.cancel");
        let close_label = self.state.read(cx).t("shell.close");
        let rescan_label = self.state.read(cx).t("library.import.fullRescan");
        let scanning = dialog.scanning;
        let paths_text = dialog.paths_text.clone();
        if self.paths.read(cx).value().as_ref() != paths_text {
            let paths_text = paths_text.clone();
            self.paths.update(cx, |input, cx| {
                input.set_value(paths_text, window, cx);
            });
        }
        if self.synced_placeholder != placeholder {
            self.synced_placeholder = placeholder.clone();
            let placeholder = placeholder.clone();
            self.paths.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
        let state = self.state.clone();
        let initial_focus = self.paths.read(cx).focus_handle(cx);
        let modal = ModalDialog::new("import-dialog-card", theme)
            .open(true)
            .p_5()
            .gap_4()
            .width(DIALOG_WIDTH)
            .max_width(gpui_kit::relative(0.92))
            .max_height(gpui_kit::relative(0.82))
            .accessibility_label(title.clone())
            .title(title)
            .description(body)
            .close_button("import-close", close_label, scanning)
            .initial_focus(initial_focus)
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
                    if !scanning
                        && event.keystroke.key == "enter"
                        && if cfg!(target_os = "macos") {
                            event.keystroke.modifiers.platform
                        } else {
                            event.keystroke.modifiers.control
                        }
                    {
                        submit_paths(&state, cx);
                        cx.stop_propagation();
                    }
                }
            })
            .child(
                div()
                    .id("import-dialog-body")
                    .p_1()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .child(div().flex_row_dir(cx).gap_1().flex_wrap().children(
                        worklists.iter().map(|worklist| {
                            let id = worklist.id;
                            let selected = dialog.target_worklist_id == Some(id);
                            let state = state.clone();
                            MonoButton::new(
                                SharedString::from(format!("import-worklist-{id}")),
                                worklist.name.clone(),
                            )
                            .size(MonoButtonSize::Xs)
                            .active_toggle(selected)
                            .build_base(&theme)
                            .disabled(scanning)
                            .on_click(move |_event, _window, cx| {
                                if state.read(cx).import_dialog().scanning {
                                    return;
                                }
                                state.update(cx, |state, cx| state.set_import_worklist(id, cx));
                            })
                        }),
                    ))
                    .child(
                        div()
                            .id("import-full-rescan")
                            .test_support()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap_2()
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
                    .child(FieldLabel::new(field_label.clone(), theme))
                    .child(
                        MonoTextarea::new(&self.paths, theme)
                            .height(PATHS_INPUT_H)
                            .font_family(rv_ui_kit::theme::mono_font_family(cx))
                            .text_left()
                            .error(dialog.error.is_some())
                            .disabled(scanning)
                            .id("import-paths")
                            .aria_label(SharedString::from(field_label)),
                    )
                    .when(scanning, |this| {
                        this.child(
                            div()
                                .id("import-scanning")
                                .role(gpui_kit::Role::Status)
                                .test_support()
                                .flex_row_dir(cx)
                                .items_center()
                                .gap_2()
                                .text_size(metrics::FONT_SIZE_SM)
                                .text_color(theme.fg_2)
                                .aria_label(scanning_label.clone())
                                .child(gpui_kit::component::spinner::Spinner::new().xsmall())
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
                            .gap_1()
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
                div()
                    .flex_row_dir(cx)
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        MonoButton::new("import-choose", choose)
                            .build(&theme, cx)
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
                        DialogFooter::new()
                            .flex_row_dir(cx)
                            .justify_flex_end()
                            .gap_2()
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
        let dialog = state.import_dialog();
        state.import_paths(
            split_import_paths(&dialog.paths_text),
            dialog.full_rescan,
            cx,
        );
    });
}

/// Split pasted paths on LF or CRLF, dropping blank lines.
pub(crate) fn split_import_paths(text: &str) -> Vec<String> {
    text.split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}
