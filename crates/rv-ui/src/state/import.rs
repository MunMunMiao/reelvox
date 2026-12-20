//! Import dialog model and the scan/import pipeline.

use super::*;

impl WorkbenchState {
    pub fn import_paths(&mut self, paths: Vec<String>, full: bool, cx: &mut Context<Self>) {
        if !self.import_dialog.scanning {
            self.import_paths_to_worklist(paths, None, full, true, cx);
        }
    }

    pub fn import_paths_to_worklist(
        &mut self,
        paths: Vec<String>,
        worklist_id: Option<i64>,
        full: bool,
        offer_retry: bool,
        cx: &mut Context<Self>,
    ) {
        if self.import_dialog.scanning {
            return;
        }
        self.import_revision = self.import_revision.wrapping_add(1);
        let request_id = self.import_revision;
        self.import_dialog.scanning = false;
        self.import_dialog.report = None;
        let paths = paths
            .into_iter()
            .map(|path| path.trim().to_owned())
            .filter(|path| !path.is_empty())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            self.import_dialog.error = Some(self.t("library.import.picker.invalid").to_owned());
            self.import_dialog.report = None;
            cx.notify();
            return;
        }
        let Some(worklist_id) = worklist_id
            .or(self.import_dialog.target_worklist_id)
            .or_else(|| self.active_worklist_id())
        else {
            self.import_dialog.error = Some(self.t("shell.worklists.error.notFound").to_owned());
            cx.notify();
            return;
        };
        self.import_dialog.full_rescan = full;
        self.import_dialog.scanning = true;
        self.import_dialog.error = None;
        cx.notify();
        let app = Arc::clone(&self.app);
        let retry = (self.import_dialog.open && offer_retry).then(|| ImportRetry {
            paths: paths.clone(),
            worklist_id,
            mode: self.import_dialog.mode,
            full,
        });
        #[cfg(test)]
        let gate = self.import_gate.take();
        self.spawn_app_task(
            cx,
            async move {
                #[cfg(test)]
                if let Some((started, resume)) = gate {
                    let _ = started.send(());
                    let _ = resume.await;
                }
                app.add_paths(&AddPathsParams {
                    worklist_id,
                    paths,
                    full: Some(full),
                })
                .await
            },
            move |state, result, cx| {
                let current = state.import_revision == request_id;
                if current {
                    state.import_dialog.scanning = false;
                }
                match result {
                    Ok(report) => {
                        let added_count = report.added + report.updated;
                        if current {
                            state.import_dialog.report = Some(report.clone());
                            state.import_dialog.error = None;
                        }
                        let (message, tone) = if added_count > 0 && report.failed == 0 {
                            let message = if added_count == 1 {
                                state.t("library.import.completedToastOne")
                            } else {
                                let added = added_count.to_string();
                                state.t_args(
                                    "library.import.completedToast",
                                    &[("added", added.as_str())],
                                )
                            };
                            (message, ToastTone::Ok)
                        } else if added_count > 0 {
                            let added = added_count.to_string();
                            let failed = report.failed.to_string();
                            (
                                state.t_args(
                                    "library.import.partialFailureToast",
                                    &[("added", added.as_str()), ("failed", failed.as_str())],
                                ),
                                ToastTone::Warn,
                            )
                        } else if report.failed > 0 {
                            let failed = report.failed.to_string();
                            (
                                state.t_args(
                                    "library.import.failedToast",
                                    &[("failed", failed.as_str())],
                                ),
                                ToastTone::Err,
                            )
                        } else {
                            (state.t("library.import.noChangesToast"), ToastTone::Info)
                        };
                        let action = retry
                            .filter(|_| report.failed > 0)
                            .map(|action| (state.t("library.error.retry"), action));
                        state.push_toast_with_action(message, tone, action, cx);
                        state.reload_after_write(cx);
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if current {
                            state.import_dialog.error = Some(message.clone());
                        }
                        let action = retry.map(|action| (state.t("library.error.retry"), action));
                        state.push_toast_with_action(message, ToastTone::Err, action, cx);
                    }
                }
            },
        );
    }

    pub fn pick_import_paths(&mut self, cx: &mut Context<Self>) {
        if !self.native_dialogs || !self.import_dialog.open || self.import_dialog.scanning {
            return;
        }
        self.import_revision = self.import_revision.wrapping_add(1);
        let request_id = self.import_revision;
        let mode = self.import_dialog.mode;
        let audio_filter = self.t("library.import.audioFilterName");
        self.spawn_app_task(
            cx,
            async move {
                tokio::task::spawn_blocking(move || pick_paths_with_rfd(mode, audio_filter))
                    .await
                    .ok()
                    .flatten()
            },
            move |state, paths, cx| {
                if state.import_revision == request_id
                    && let Some(paths) = paths
                {
                    if state.import_dialog.mode == ImportDialogMode::WatchedFolder {
                        state.import_dialog.paths_text =
                            paths.into_iter().next().unwrap_or_default();
                    } else {
                        append_import_paths(&mut state.import_dialog.paths_text, &paths);
                    }
                    state.import_dialog.error = None;
                    cx.notify();
                }
            },
        );
    }

    pub fn open_import_dialog(&mut self, mode: ImportDialogMode, cx: &mut Context<Self>) {
        self.open_import_dialog_for_worklist(mode, None, cx);
    }

    pub fn open_import_dialog_for_worklist(
        &mut self,
        mode: ImportDialogMode,
        worklist_id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        if self.import_dialog.scanning || !self.allows_modal(Modal::Import) {
            return;
        }
        let target_worklist_id = if mode == ImportDialogMode::WatchedFolder {
            None
        } else {
            worklist_id
                .filter(|id| {
                    self.worklists
                        .iter()
                        .any(|w| w.id == *id && !w.is_watched_folder())
                })
                .or_else(|| {
                    self.active_worklist()
                        .filter(|w| !w.is_watched_folder())
                        .map(|w| w.id)
                })
                .or_else(|| {
                    self.worklists
                        .iter()
                        .find(|w| !w.is_watched_folder())
                        .map(|w| w.id)
                })
        };
        self.import_revision = self.import_revision.wrapping_add(1);
        self.import_dialog = ImportDialogModel {
            open: true,
            mode,
            target_worklist_id,
            ..ImportDialogModel::default()
        };
        cx.notify();
    }

    pub fn close_import_dialog(&mut self, cx: &mut Context<Self>) {
        if self.import_dialog.scanning {
            return;
        }
        self.import_revision = self.import_revision.wrapping_add(1);
        self.import_dialog.open = false;
        self.import_dialog.scanning = false;
        self.import_dialog.paths_text.clear();
        self.import_dialog.error = None;
        cx.notify();
    }

    pub(crate) fn retry_import(&mut self, retry: &ImportRetry, cx: &mut Context<Self>) -> bool {
        if self.import_dialog.scanning || !self.allows_modal(Modal::Import) {
            return false;
        }
        self.open_import_dialog(retry.mode, cx);
        self.import_dialog.paths_text = retry.paths.join("\n");
        self.import_dialog.target_worklist_id = Some(retry.worklist_id);
        self.import_dialog.full_rescan = retry.full;
        true
    }

    pub fn import_dialog_open(&self) -> bool {
        self.import_dialog.open
    }

    pub fn import_dialog_mode(&self) -> ImportDialogMode {
        self.import_dialog.mode
    }

    pub fn import_dialog(&self) -> &ImportDialogModel {
        &self.import_dialog
    }

    pub fn set_import_paths_text(&mut self, text: String, cx: &mut Context<Self>) {
        if self.import_dialog.paths_text == text {
            return;
        }
        self.import_dialog.paths_text = text;
        self.import_dialog.error = None;
        cx.notify();
    }

    pub fn remove_import_path_at(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut paths = crate::dialogs::split_import_paths(&self.import_dialog.paths_text);
        if index < paths.len() {
            paths.remove(index);
            self.import_dialog.paths_text = paths.join("\n");
            cx.notify();
        }
    }

    pub fn submit_watched_import_dialog(&mut self, cx: &mut Context<Self>) {
        let paths = crate::dialogs::split_import_paths(&self.import_dialog.paths_text);
        let Some(root_path) = paths.into_iter().next() else {
            self.import_dialog.error = Some(self.t("library.import.picker.invalid"));
            cx.notify();
            return;
        };
        self.close_import_dialog(cx);
        self.create_watched_worklist_from_path(root_path, cx);
    }

    pub fn set_import_full_rescan(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.import_dialog.full_rescan == full {
            return;
        }
        self.import_dialog.full_rescan = full;
        cx.notify();
    }

    pub fn set_import_worklist(&mut self, worklist_id: i64, cx: &mut Context<Self>) {
        if self.import_dialog.target_worklist_id == Some(worklist_id) {
            return;
        }
        self.import_dialog.target_worklist_id = Some(worklist_id);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn gate_import_for_test(
        &mut self,
    ) -> (
        std::sync::mpsc::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (started, active) = std::sync::mpsc::channel();
        let (resume, gate) = tokio::sync::oneshot::channel();
        self.import_gate = Some((started, gate));
        (active, resume)
    }
}

fn append_import_paths(existing: &mut String, paths: &[String]) {
    let addition = paths.join("\n");
    if addition.is_empty() {
        return;
    }
    if existing.is_empty() {
        *existing = addition;
        return;
    }
    if !existing.ends_with('\n') {
        existing.push('\n');
    }
    existing.push_str(&addition);
}

fn pick_paths_with_rfd(mode: ImportDialogMode, audio_filter: String) -> Option<Vec<String>> {
    let audio_exts = rv_media::SUPPORTED_AUDIO_EXTENSIONS;
    let paths = match mode {
        ImportDialogMode::Folder | ImportDialogMode::WatchedFolder => {
            rfd::FileDialog::new().pick_folder().map(|path| vec![path])
        }
        ImportDialogMode::Cue => rfd::FileDialog::new()
            .add_filter("CUE", &["cue"])
            .pick_file()
            .map(|path| vec![path]),
        ImportDialogMode::Files => rfd::FileDialog::new()
            .add_filter(&audio_filter, &audio_exts[..])
            .pick_files(),
    };
    let paths = paths?;
    let text = paths
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if text.is_empty() { None } else { Some(text) }
}
