//! Draft loading, validation, preview requests, apply and undo, cover staging, and input sync.

use super::*;
use gpui_kit::WeakEntity;
use std::time::Duration;

/// Quiet period after the last input change before a preview is requested.
#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
pub const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(200);

/// A running `batch_preview` on the app runtime; dropping it aborts the request.
pub(super) struct PreviewRequest(tokio::task::AbortHandle);

impl Drop for PreviewRequest {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl BatchView {
    pub(super) fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        let revision = self.library_revision;
        if self.load_key == Some(revision) {
            return;
        }
        self.load_key = Some(revision);
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        let ids = Arc::clone(&self.track_ids);
        let worklist = self.worklist_id;
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                if ids.is_empty() {
                    return (Ok(Vec::new()), Ok(None));
                }
                // One aggregate over the whole selection, then details for the cover sample
                // and at most `DETAIL_LOAD_LIMIT` rows.
                let summary = match worklist {
                    Some(worklist_id) => app.worklist_selection_summary(worklist_id, &ids),
                    None => app.selection_summary(&ids),
                };
                let sample = summary
                    .as_ref()
                    .ok()
                    .and_then(|summary| summary.cover.sample_track_id);
                let tracks = app.get_tracks(&TrackIdsParams {
                    ids: detail_ids(&ids, sample),
                });
                (tracks, summary.map(Some))
            },
            move |this, (tracks, summary), cx| {
                if this.load_gen != generation {
                    return;
                }
                // Refresh library facts only. Pending modes, values, inputs, rules,
                // cover edits, and the dirty flag stay with the user.
                this.tracks = tracks
                    .unwrap_or_default()
                    .into_iter()
                    .map(|track| (track.row.id, track))
                    .collect();
                this.summary = summary.ok().flatten();
                if this.draft.has_pending() {
                    this.set_preview(None);
                    this.preview_key = None;
                }
                cx.notify();
            },
        );
    }

    pub(super) fn validation_error(&self, cx: &App) -> Option<String> {
        for rule in self.draft.rules.iter().filter(|rule| rule.enabled) {
            if let Some(message) = rule_error(&rule.draft, self.host.services().locale(cx)) {
                return Some(message);
            }
        }
        None
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn request(&self, cx: &App) -> Option<BatchEditRequest> {
        let worklist_id = self.worklist_id?;
        if self.mode != PropertiesMode::Edit
            || self.track_ids.is_empty()
            || self.validation_error(cx).is_some()
            || !self.draft.has_pending()
        {
            return None;
        }
        let track_ids = self.track_ids.to_vec();
        let mut fields = BTreeMap::new();
        for (key, _, _) in BATCH_FIELDS {
            match self
                .draft
                .modes
                .get(*key)
                .copied()
                .unwrap_or(FieldMode::Keep)
            {
                FieldMode::Keep => {}
                FieldMode::Clear => {
                    fields.insert((*key).to_owned(), FieldAction::Clear);
                }
                FieldMode::Set => {
                    let value = self.draft.values.get(*key).cloned().unwrap_or_default();
                    fields.insert(
                        (*key).to_owned(),
                        FieldAction::Set {
                            values: vec![value],
                        },
                    );
                }
            }
        }
        let mut rules = Vec::new();
        for rule in self.draft.rules.iter().filter(|rule| rule.enabled) {
            if let Some(rule) = rule.draft.to_rule() {
                rules.push(rule);
            }
        }
        let cover = if matches!(self.draft.cover_edit.as_ref(), CoverEdit::Keep) {
            None
        } else {
            Some(self.draft.cover_edit.as_ref().clone())
        };
        Some(BatchEditRequest {
            worklist_id,
            track_ids,
            fields,
            rules,
            cover,
            summary: None,
        })
    }

    /// Schedules a preview of the current inputs once they stop changing for
    /// [`PREVIEW_DEBOUNCE`]. The newest request replaces (and so aborts) the one in flight.
    pub(super) fn ensure_preview(&mut self, cx: &mut Context<Self>) {
        if self
            .preview_key
            .as_ref()
            .is_some_and(|inputs| self.preview_inputs_current(inputs))
        {
            return;
        }
        let Some(request) = self.request(cx) else {
            self.cancel_preview();
            return;
        };
        self.preview_key = Some(self.preview_inputs());
        self.preview_loading = true;
        self.preview_error = None;
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let generation = self.preview_gen;
        let delay = self.preview_delay();
        self.preview_debounce = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| this.start_preview(generation, request, cx));
        }));
    }

    pub(super) fn cancel_preview(&mut self) {
        self.set_preview(None);
        self.preview_error = None;
        if self.preview_loading {
            self.preview_gen = self.preview_gen.wrapping_add(1);
        }
        self.preview_loading = false;
        self.preview_key = None;
        self.preview_debounce = None;
        self.preview_request = None;
    }

    fn preview_delay(&self) -> Duration {
        #[cfg(feature = "test-support")]
        return self.preview_delay;
        #[cfg(not(feature = "test-support"))]
        PREVIEW_DEBOUNCE
    }

    fn start_preview(
        &mut self,
        generation: u64,
        request: BatchEditRequest,
        cx: &mut Context<Self>,
    ) {
        if self.preview_gen != generation {
            return;
        }
        #[cfg(feature = "test-support")]
        {
            self.previews_started += 1;
        }
        let app = self.host.services().app(cx);
        let (reply, result) = futures::channel::oneshot::channel();
        let task = self.host.services().tokio(cx).spawn(async move {
            let _ = reply.send(app.batch_preview(&request).await);
        });
        // Replacing the previous request aborts it: its future is dropped, and with it the
        // guard that cancels its blocking rule evaluation.
        self.preview_request = Some(PreviewRequest(task.abort_handle()));
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(result) = result.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.preview_gen != generation {
                    return;
                }
                this.preview_loading = false;
                this.preview_request = None;
                match result {
                    Ok(preview) => {
                        this.set_preview(Some(preview));
                        this.preview_error = None;
                    }
                    Err(error) => {
                        this.set_preview(None);
                        this.preview_error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(feature = "test-support")]
    pub fn debounce_previews_for_test(&mut self) {
        self.preview_delay = PREVIEW_DEBOUNCE;
    }

    /// Preview requests started, and a handle on the one in flight.
    #[cfg(feature = "test-support")]
    pub fn preview_requests_for_test(&self) -> (usize, Option<tokio::task::AbortHandle>) {
        (
            self.previews_started,
            self.preview_request
                .as_ref()
                .map(|request| request.0.clone()),
        )
    }

    /// Seed a synthetic batch preview directly for virtualization UI tests.
    #[cfg(feature = "test-support")]
    pub fn seed_preview_for_test(&mut self, preview: BatchEditPreview, cx: &mut Context<Self>) {
        self.preview_key = Some(self.preview_inputs());
        self.preview_loading = false;
        self.preview_error = None;
        self.preview_debounce = None;
        self.preview_request = None;
        self.set_preview(Some(preview));
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn apply_edits(&mut self, cx: &mut Context<Self>) {
        if self
            .batch_history(cx)
            .is_some_and(|job| job.applying || job.undoing)
            || self.preview_error.is_some()
            || self.preview_loading
            || self.preview.is_none()
        {
            return;
        }
        if self
            .preview_key
            .as_ref()
            .is_none_or(|inputs| !self.preview_inputs_current(inputs))
        {
            return;
        }
        // No summary: the history localizes a UI batch from its source and track count.
        let Some(request) = self.request(cx) else {
            return;
        };
        let submitted = self.draft.clone();
        let tab_id = self.tab_id.clone();
        let history = self.history.clone();
        history.update(cx, |store, cx| {
            let entry = store.entries.entry(tab_id.clone()).or_default();
            entry.draft = submitted.clone();
            entry.applying = true;
            cx.notify();
        });
        let app = self.host.services().app(cx);
        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move { app.batch_apply(&request).await },
            move |host, result, tab_is_live, cx| {
                let services = host.services();
                let batch_id = result.as_ref().ok().and_then(|report| {
                    (!report.updated_track_ids.is_empty()).then_some(report.batch_id)
                });
                if tab_is_live {
                    history.update(cx, |store, cx| {
                        if let Some(entry) = store.entries.get_mut(&tab_id) {
                            entry.applying = false;
                            if batch_id.is_some() {
                                entry.batch_id = batch_id;
                            }
                            if result.is_ok() {
                                entry.draft.clear_submitted(submitted);
                            }
                            cx.notify();
                        }
                    });
                    services.drafts_changed(cx);
                }
                match result {
                    Ok(applied) => {
                        let count = applied.updated_track_ids.len();
                        if let Some(batch_id) = batch_id {
                            services.set_last_edit_batch_id(Some(batch_id), cx);
                        }
                        let message = match count {
                            0 => host.t("properties.batch.noChangesApplied", cx),
                            1 => host.t("properties.batch.appliedToastOne", cx),
                            _ => host.t_args(
                                "properties.batch.appliedToast",
                                &[("count", &count.to_string())],
                                cx,
                            ),
                        };
                        let tone = if count == 0 {
                            ToastTone::Info
                        } else {
                            ToastTone::Ok
                        };
                        services.push_toast(message, tone, cx);
                        services.reload_after_write(cx);
                        if !applied.unsaved_warnings.is_empty() {
                            services.push_toast(
                                host.t_args(
                                    "properties.batch.previewWarnings",
                                    &[("count", &applied.unsaved_warnings.len().to_string())],
                                    cx,
                                ),
                                ToastTone::Warn,
                                cx,
                            );
                        }
                    }
                    Err(error) => services.push_toast(error.to_string(), ToastTone::Err, cx),
                }
            },
        );
    }

    pub(super) fn undo(&self, cx: &mut Context<Self>) {
        if self.mode != PropertiesMode::Edit {
            return;
        }
        let Some(batch_id) = self
            .batch_history(cx)
            .filter(|history| !history.applying && !history.undoing)
            .and_then(|history| history.batch_id)
        else {
            return;
        };
        let tab_id = self.tab_id.clone();
        let history = self.history.clone();
        history.update(cx, |store, cx| {
            if let Some(entry) = store.entries.get_mut(&tab_id) {
                entry.undoing = true;
                cx.notify();
            }
        });
        let app = self.host.services().app(cx);
        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move { app.undo_batch(&UndoBatchParams { batch_id }).await },
            move |host, result, tab_is_live, cx| {
                let services = host.services();
                let success = result.is_ok();
                if tab_is_live {
                    history.update(cx, |store, cx| {
                        if let Some(entry) = store.entries.get_mut(&tab_id) {
                            entry.undoing = false;
                            if success && entry.batch_id == Some(batch_id) {
                                entry.batch_id = None;
                            }
                            cx.notify();
                        }
                    });
                }
                if success {
                    if services.last_edit_batch_id(cx) == Some(batch_id) {
                        services.set_last_edit_batch_id(None, cx);
                    }
                    services.push_toast(host.t("library.bulk.undoDone", cx), ToastTone::Ok, cx);
                    services.reload_after_write(cx);
                } else {
                    services.push_toast(
                        host.t("inspector.status.undoFailed", cx),
                        ToastTone::Err,
                        cx,
                    );
                }
            },
        );
    }

    pub(super) fn stage_cover(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.mode != PropertiesMode::Edit {
            return;
        }
        match read_cover_file(&path) {
            Some((bytes, mime)) => {
                let format = ImageFormat::from_mime_type(mime).expect("supported cover format");
                self.draft.set_cover(CoverEdit::SetBase64 {
                    base64: encode_cover(&bytes),
                });
                self.draft.cover_preview = Some((path, Arc::new(Image::from_bytes(format, bytes))));
                self.note_edit(cx);
            }
            None => {
                self.host.services().push_toast(
                    self.host.t("properties.batch.cover.invalidImage", cx),
                    ToastTone::Err,
                    cx,
                );
            }
        }
    }

    #[cfg(feature = "test-support")]
    pub fn add_rule(&mut self, draft: RuleDraft, cx: &mut Context<Self>) {
        let uid = draft.uid();
        self.draft.rules[uid as usize - 1] = RuleEntry {
            uid,
            enabled: true,
            draft,
        };
        self.note_edit(cx);
    }

    #[cfg(feature = "test-support")]
    pub fn disable_rules_for_test(&mut self, cx: &mut Context<Self>) {
        for rule in &mut self.draft.rules {
            rule.enabled = false;
        }
        self.note_edit(cx);
    }

    #[cfg(feature = "test-support")]
    pub fn decoded_cover_preview(&self, cx: &App) -> Option<Arc<gpui_kit::RenderImage>> {
        let (_, image) = self.draft.cover_preview.as_ref()?;
        image.to_image_data(cx.svg_renderer()).ok()
    }

    pub(super) fn sync_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (key, _, _) in BATCH_FIELDS {
            let Some(input) = self.inputs.get(*key).cloned() else {
                continue;
            };
            let mode = self
                .draft
                .modes
                .get(*key)
                .copied()
                .unwrap_or(FieldMode::Keep);
            let shown = if mode == FieldMode::Clear {
                String::new()
            } else {
                self.draft.values.get(*key).cloned().unwrap_or_default()
            };
            sync_input(&input, &shown, window, cx);
            let placeholder = if mode == FieldMode::Clear {
                self.host.t("properties.batch.willClear", cx)
            } else {
                shared_text(self.summary.as_ref(), summary_key(key), &self.host, cx)
            };
            if self.placeholders.get(*key) != Some(&placeholder) {
                input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder.clone(), window, cx);
                });
                self.placeholders.insert((*key).to_owned(), placeholder);
            }
        }
        sync_input(&self.cover_path, &self.draft.cover_path_text, window, cx);
        self.sync_rule_inputs(window, cx);
    }

    fn sync_rule_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self
            .draft
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .flat_map(|rule| rule.draft.text_slots(rule.uid))
            .collect::<Vec<_>>();
        self.rule_inputs
            .retain(|slot, _| wanted.iter().any(|(key, _)| key == slot));
        for (slot, value) in wanted {
            if !self.rule_inputs.contains_key(&slot) {
                let input = cx.new(|cx| fresh_input("", window, cx));
                let owned = slot.clone();
                let sub = watch_input(&input, &self.host, cx, move |this, cx| {
                    if let Some((input, _)) = this.rule_inputs.get(&owned) {
                        let value = input.read(cx).value().to_string();
                        this.set_rule_text(&owned, value, cx);
                    }
                });
                self.rule_inputs.insert(slot.clone(), (input, sub));
            }
            if let Some((input, _)) = self.rule_inputs.get(&slot) {
                sync_input(input, &value, window, cx);
            }
        }
    }

    #[cfg(feature = "test-support")]
    pub fn input_subscription_counts(&self) -> (usize, usize) {
        (
            self.rule_inputs.len(),
            self.subs.len() + self.rule_inputs.len(),
        )
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn set_rule_text(&mut self, slot: &str, value: String, cx: &mut Context<Self>) {
        let Some((uid, field)) = slot.split_once(':') else {
            return;
        };
        let Ok(uid) = uid.parse::<u64>() else {
            return;
        };
        let Some(rule) = self
            .draft
            .rules
            .iter_mut()
            .find(|rule| rule.enabled && rule.uid == uid)
        else {
            return;
        };
        let changed = rule.draft.set_text(field, value);
        if changed {
            self.note_edit(cx);
        }
    }
}
