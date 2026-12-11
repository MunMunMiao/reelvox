//! Saving tags and covers, undo, and cover staging, picking, and extraction.

use super::*;
use gpui_kit::{Global, WeakEntity};

struct SaveShortcut {
    editors: Vec<WeakEntity<SingleView>>,
    _keys: Subscription,
}

impl Global for SaveShortcut {}

pub(super) fn register_shortcut(cx: &mut Context<SingleView>) {
    if !cx.has_global::<SaveShortcut>() {
        let keys = cx.intercept_keystrokes(|event, window, cx| {
            let key = &event.keystroke;
            let modifiers = key.modifiers;
            if (modifiers.platform || modifiers.control)
                && !modifiers.shift
                && !modifiers.alt
                && key.key.eq_ignore_ascii_case("s")
                && !window.default_prevented()
                && let Some(editor) = shortcut_target(window, cx)
            {
                window.prevent_default();
                cx.stop_propagation();
                editor.update(cx, SingleView::save);
            }
        });
        cx.set_global(SaveShortcut {
            editors: Vec::new(),
            _keys: keys,
        });
    }
    let editor = cx.weak_entity();
    let editors = &mut cx.global_mut::<SaveShortcut>().editors;
    editors.retain(|weak| weak.upgrade().is_some());
    editors.push(editor);
}

fn shortcut_target(window: &Window, cx: &App) -> Option<Entity<SingleView>> {
    let visible = cx
        .global::<SaveShortcut>()
        .editors
        .iter()
        .filter_map(WeakEntity::upgrade)
        .filter(|editor| {
            let pane = editor.read(cx);
            pane.mode == PropertiesMode::Edit && pane.focus.is_rendered(window)
        });
    let eligible = |editor: &Entity<SingleView>| {
        let pane = editor.read(cx);
        !pane.host.services().modal_open(cx) && pane.can_edit() && pane.is_dirty()
    };
    if let Some(focused) = visible
        .clone()
        .find(|editor| editor.read(cx).focus.contains_focused(window, cx))
    {
        return Some(focused).filter(eligible);
    }
    let mut eligible = visible.filter(eligible);
    eligible.next().filter(|_| eligible.next().is_none())
}

impl SingleView {
    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if !self.can_edit() || !self.is_dirty() {
            return;
        }
        let Some(track) = self.bound_detail() else {
            return;
        };
        let delta = self.fields_delta();
        if self.invalid_field(&delta).is_some() {
            return;
        }
        let cover = match &self.draft.cover_edit {
            TrackCoverDraft::Keep => None,
            TrackCoverDraft::Clear => Some(CoverEdit::Clear),
            TrackCoverDraft::Replace { bytes, .. } => Some(CoverEdit::SetBase64 {
                base64: encode_cover(bytes),
            }),
        };
        if delta.is_empty() && cover.is_none() {
            return;
        }
        let Some(submitted) = self
            .tab_state(cx)
            .and_then(|tab| tab.selected_version(self.writer).cloned())
        else {
            return;
        };
        let app = self.host.services().app(cx);
        let is_cue = track.row.cue_path.is_some();
        let track_id = track.row.id;
        // UI edits store no prose summary: history names them in the reader's locale.
        let title = self
            .draft
            .fields
            .get("TITLE")
            .map(|value| js_trim(value).to_owned())
            .filter(|value| !value.is_empty());
        let tab_id = self.tab_id.clone();
        self.draft.saving = true;
        self.draft.save_warning = None;
        self.persist_draft(cx);
        cx.notify();
        let drafts = self.drafts.clone();
        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move {
                if !is_cue
                    && delta.is_empty()
                    && let Some(cover) = cover
                {
                    app.set_cover(SetCoverInput {
                        source: Some(EditSource::UiSingle),
                        summary: String::new(),
                        track_ids: vec![track_id],
                        cover,
                    })
                    .await
                } else {
                    app.update_tags(UpdateTagsInput {
                        source: Some(EditSource::UiSingle),
                        summary: String::new(),
                        edits: vec![rv_core::TrackEditPlan {
                            track_id,
                            fields: delta,
                            cover: if is_cue { None } else { cover },
                        }],
                    })
                    .await
                }
            },
            move |host, result, tab_is_live, cx| {
                let services = host.services();
                let applied = match result {
                    Ok(applied) => {
                        let warning = (!applied.unsaved_warnings.is_empty()).then(|| {
                            applied
                                .unsaved_warnings
                                .iter()
                                .flat_map(|warning| warning.fields.iter().map(String::as_str))
                                .collect::<Vec<_>>()
                                .join(", ")
                        });
                        if !applied.updated_track_ids.is_empty() {
                            services.set_last_edit_batch_id(Some(applied.batch_id), cx);
                        }
                        let (message, tone) = if warning.is_some() {
                            ("inspector.batch.unsaved", ToastTone::Warn)
                        } else if applied.updated_track_ids.is_empty() {
                            ("inspector.status.noChanges", ToastTone::Info)
                        } else {
                            ("inspector.toast.saved", ToastTone::Ok)
                        };
                        if tab_is_live {
                            clear_dock_draft(host, &tab_id, &submitted, title, cx);
                        }
                        services.push_toast(host.t(message, cx), tone, cx);
                        services.reload_after_write(cx);
                        Ok(warning)
                    }
                    Err(error) => {
                        services.push_toast(
                            host.t("inspector.status.saveFailed", cx),
                            ToastTone::Err,
                            cx,
                        );
                        Err(error)
                    }
                };
                if tab_is_live {
                    finish_track_write(
                        &drafts,
                        &tab_id,
                        applied.is_ok(),
                        applied.ok().flatten(),
                        cx,
                    );
                }
            },
        );
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(batch_id) = self.host.services().last_edit_batch_id(cx) else {
            return;
        };
        if self.mode != PropertiesMode::Edit || self.bound_detail().is_none() || self.draft.saving {
            return;
        }
        self.draft.saving = true;
        self.persist_draft(cx);
        cx.notify();
        let app = self.host.services().app(cx);
        let tab_id = self.tab_id.clone();
        let drafts = self.drafts.clone();
        let submitted = self
            .tab_state(cx)
            .and_then(|tab| tab.selected_version(self.writer).cloned());
        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move { app.undo_batch(&UndoBatchParams { batch_id }).await },
            move |host, result, tab_is_live, cx| {
                let success = result.is_ok();
                if success
                    && tab_is_live
                    && let Some(submitted) = submitted.as_ref()
                {
                    clear_dock_draft(host, &tab_id, submitted, None, cx);
                }
                finish_undo_result(host, batch_id, success, cx);
                if tab_is_live {
                    finish_track_write(&drafts, &tab_id, success, None, cx);
                }
            },
        );
    }

    pub(super) fn stage_cover(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.can_edit() || self.is_cue() {
            return;
        }
        match read_cover_file(&path) {
            Some((bytes, mime)) => {
                self.draft.cover_edit = TrackCoverDraft::Replace {
                    path,
                    mime,
                    bytes: bytes.into(),
                };
                self.publish_edit(cx);
            }
            None => {
                self.host.services().push_toast(
                    self.host.t("inspector.cover.invalidImage", cx),
                    ToastTone::Err,
                    cx,
                );
            }
        }
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn set_cover_text(&mut self, value: String, cx: &mut Context<Self>) {
        if !self.can_edit() || self.draft.cover_path_text == value {
            return;
        }
        self.draft.cover_path_text = value;
        self.persist_draft(cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn use_cover_path(&mut self, cx: &mut Context<Self>) {
        let path = js_trim(&self.draft.cover_path_text).to_owned();
        if path.is_empty() {
            return;
        }
        self.stage_cover(PathBuf::from(path), cx);
    }

    pub(super) fn pick_cover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit() || self.is_cue() {
            return;
        }
        if !self.host.services().native_dialogs_enabled(cx) {
            self.draft.show_cover_path = true;
            self.persist_draft(cx);
            self.cover_path.update(cx, |input, cx| {
                input.focus(window, cx);
            });
            cx.notify();
            return;
        }
        let filter_name = self.host.t("inspector.cover.fileFilterName", cx);
        spawn_blocking(
            &self.host,
            cx,
            move || pick_cover_file(&filter_name),
            |this, path, cx| {
                if let Some(path) = path {
                    this.stage_cover(path, cx);
                } else if !this.host.services().native_dialogs_enabled(cx) {
                    this.draft.show_cover_path = true;
                    this.persist_draft(cx);
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn extract_cover(&self, track_id: i64, cx: &mut Context<Self>) {
        if self
            .bound_detail()
            .is_none_or(|detail| detail.row.id != track_id)
        {
            return;
        }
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

fn clear_dock_draft(
    host: &PluginHost,
    tab_id: &str,
    submitted: &TrackDraftVersion,
    title: Option<String>,
    cx: &mut App,
) {
    let services = host.services();
    if let Some(record) = services.tab(tab_id, cx)
        && let Some(mut tab) = PropertiesTabState::from_record(&record)
        && tab.replace_draft_version(Some(submitted), None)
    {
        if let Some(title) = title {
            services.set_tab_state_and_title(
                tab_id,
                rv_plugin_api::encode_state(&tab),
                Some(title),
                cx,
            );
        } else {
            host.set_state(&tab, cx);
        }
    }
}

fn finish_track_write(
    drafts: &Entity<TabStore<TrackDraft>>,
    key: &str,
    saved: bool,
    warning: Option<String>,
    cx: &mut App,
) {
    drafts.update(cx, |store, cx| {
        if let Some(draft) = store.entries.get_mut(key) {
            draft.saving = false;
            if saved {
                draft.cover_path_text.clear();
                draft.unload();
                draft.save_warning = warning;
            }
            cx.notify();
        }
    });
}
