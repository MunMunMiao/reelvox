//! Asynchronous file import (`.lrc` / `.txt`) and `.lrc` export for [`TrackLyricsView`].

use std::path::PathBuf;

use gpui_kit::Context;
use rv_components::ToastTone;
use rv_media::lyrics::{decode_lyrics_bytes, format_lrc_with_precision, has_valid_timestamps};
use rv_plugin_api::tasks::spawn_blocking;

use super::TrackLyricsView;
use crate::chrome::ensure_playhead_timer;
use crate::state::{EditorStep, LyricsMode};

impl TrackLyricsView {
    pub(super) fn import_file(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_import_file_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.viewer.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.viewer.host,
            cx,
            move || -> Result<Option<String>, String> {
                let path = match seeded {
                    Some(path) => path,
                    None => {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("Lyrics", &["lrc", "txt"])
                            .pick_file()
                        else {
                            return Ok(None);
                        };
                        path
                    }
                };
                let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
                decode_lyrics_bytes(&bytes)
                    .map(Some)
                    .map_err(|error| error.message)
            },
            |view, result, cx| view.import_finished(result, cx),
        );
    }

    fn import_finished(&mut self, result: Result<Option<String>, String>, cx: &mut Context<Self>) {
        match result {
            Ok(Some(text)) => {
                let synced = has_valid_timestamps(&text);
                if self.state.mode != LyricsMode::Edit {
                    self.state.mode = LyricsMode::Edit;
                    self.persist_state(cx);
                }
                if self.draft.is_none() {
                    self.draft = Some(self.fresh_draft());
                }
                self.editing_line = None;
                if let Some(draft) = &mut self.draft {
                    draft.set_raw_text(text);
                }
                self.editor_step = if synced {
                    EditorStep::Sync
                } else {
                    EditorStep::Write
                };
                self.mark_dirty(cx);
                ensure_playhead_timer(self, cx);
                cx.notify();
            }
            Ok(None) => {}
            Err(reason) => {
                let message = self.viewer.host.t_args(
                    "lyrics.error.importFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Err, cx);
            }
        }
    }

    pub(super) fn export_file(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        if !draft.has_any_timestamps() {
            return;
        }
        let precision = self.viewer.plugin_settings().timestamp_precision;
        let contents = format_lrc_with_precision(&draft.doc, precision);
        let default_name = format!("{}.lrc", sanitize_filename(&self.viewer.track_title));
        #[cfg(any(test, feature = "test-support"))]
        let seeded: Option<PathBuf> = crate::take_export_path_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let seeded: Option<PathBuf> = None;
        let native = self.viewer.host.services().native_dialogs_enabled(cx);
        if seeded.is_none() && !native {
            return;
        }
        spawn_blocking(
            &self.viewer.host,
            cx,
            move || -> Result<bool, String> {
                let path = match seeded {
                    Some(path) => path,
                    None => {
                        let Some(path) = rfd::FileDialog::new()
                            .add_filter("LRC", &["lrc"])
                            .set_file_name(&default_name)
                            .save_file()
                        else {
                            return Ok(false);
                        };
                        path
                    }
                };
                std::fs::write(&path, contents.as_bytes())
                    .map(|()| true)
                    .map_err(|error| error.to_string())
            },
            |view, result, cx| view.export_finished(result, cx),
        );
    }

    fn export_finished(&mut self, result: Result<bool, String>, cx: &mut Context<Self>) {
        match result {
            Ok(true) => {
                let message = self.viewer.host.t("lyrics.toast.exported", cx);
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Ok, cx);
            }
            Ok(false) => {}
            Err(reason) => {
                let message = self.viewer.host.t_args(
                    "lyrics.error.exportFailed",
                    &[("reason", reason.as_str())],
                    cx,
                );
                self.viewer
                    .host
                    .services()
                    .push_toast(message, ToastTone::Err, cx);
            }
        }
    }
}

fn sanitize_filename(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "lyrics".to_owned()
    } else {
        trimmed.to_owned()
    }
}
