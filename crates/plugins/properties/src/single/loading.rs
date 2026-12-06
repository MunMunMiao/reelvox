//! Track-detail loading and draft-state queries.

use super::*;

impl SingleView {
    pub(super) fn ensure_load(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.track_id else {
            return;
        };
        let revision = self.library_revision;
        if self.load_key == Some(revision) || self.draft.saving {
            return;
        }
        self.load_key = Some(revision);
        self.loading = true;
        self.error = None;
        self.load_gen = self.load_gen.wrapping_add(1);
        let generation = self.load_gen;
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || {
                app.get_tracks(&TrackIdsParams {
                    ids: vec![track_id],
                })
            },
            move |this, result, cx| {
                if this.load_gen != generation {
                    return;
                }
                this.loading = false;
                if this.draft.saving {
                    this.load_key = None;
                    return;
                }
                match result {
                    Ok(tracks) => match tracks.into_iter().find(|track| track.row.id == track_id) {
                        Some(detail) => this.accept_detail(detail, cx),
                        None => {
                            this.draft.detail = None;
                            this.persist_draft(cx);
                            cx.notify();
                        }
                    },
                    Err(error) => {
                        this.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            },
        );
    }

    /// Populate the bound track detail in the isolated playground scene.
    #[cfg(feature = "test-support")]
    pub fn load_detail_sync(&mut self, cx: &mut Context<Self>) {
        let Some(track_id) = self.track_id else {
            return;
        };
        self.load_key = Some(self.library_revision);
        let app = self.host.services().app(cx);
        match app.get_tracks(&TrackIdsParams {
            ids: vec![track_id],
        }) {
            Ok(tracks) => {
                if let Some(detail) = tracks.into_iter().next() {
                    self.accept_detail(detail, cx);
                }
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn accept_detail(&mut self, detail: TrackDetail, cx: &mut Context<Self>) {
        let edited = self.fields_delta();
        let restored = if self.draft.baseline_fields.is_empty() {
            self.tab_state(cx)
                .filter(|tab| tab.single_track_id() == Some(detail.row.id))
                .and_then(|tab| tab.selected_version(self.writer).cloned())
        } else {
            None
        };
        self.draft.baseline_fields = fields_from_detail(&detail);
        self.draft.baseline_tags.clone_from(&detail.tags);
        if self.track_id == Some(detail.row.id)
            && self
                .host
                .services()
                .tab(&self.tab_id, cx)
                .is_some_and(|tab| tab.title.is_none())
            && let Some(title) = detail
                .row
                .title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
                .map(str::to_owned)
        {
            let host = self.host.clone();
            let tab_id = self.tab_id.clone();
            cx.defer(move |cx| {
                if host
                    .services()
                    .tab(&tab_id, cx)
                    .is_some_and(|tab| tab.title.is_none())
                {
                    host.services().set_tab_title(&tab_id, Some(title), cx);
                }
            });
        }
        self.draft.detail = Some(Rc::new(detail));
        self.error = None;

        // A different editor may have committed changes to untouched fields meanwhile.
        let mut fields =
            std::mem::replace(&mut self.draft.fields, self.draft.baseline_fields.clone());
        let mut tags =
            std::mem::replace(&mut self.draft.raw_tags, self.draft.baseline_tags.clone());
        let mut texts = std::mem::replace(
            &mut self.draft.raw_texts,
            raw_texts_from_tags(&self.draft.baseline_tags),
        );
        for (key, action) in edited {
            if let Some(value) = fields.remove(&key) {
                self.draft.fields.insert(key.clone(), value);
            } else if STANDARD_KEYS.contains(&key.as_str()) && action == FieldAction::Clear {
                self.draft.fields.insert(key.clone(), String::new());
            }
            if let Some(values) = tags.remove(&key) {
                self.draft.raw_tags.insert(key.clone(), values);
            } else {
                self.draft.raw_tags.remove(&key);
            }
            if let Some(text) = texts.remove(&key) {
                self.draft.raw_texts.insert(key, text);
            } else {
                self.draft.raw_texts.remove(&key);
            }
        }
        if let Some(draft) = restored {
            for (key, value) in draft.fields {
                let canonical = rv_core::normalize_tag_key(&key);
                if STANDARD_KEYS.contains(&canonical.as_str())
                    && self.draft.fields.get(&canonical) != Some(&value)
                {
                    self.draft.set_canonical(&canonical, value);
                }
            }
        }
        self.write_draft(false, cx);
    }

    pub(super) fn is_cue(&self) -> bool {
        self.draft
            .detail
            .as_ref()
            .is_some_and(|track| track.row.cue_path.is_some())
    }

    pub(super) fn read_only(&self) -> bool {
        self.draft
            .detail
            .as_ref()
            .is_some_and(|track| !track.row.writable || track.row.missing || track.row.scan_error)
    }

    pub(super) fn is_dirty(&self) -> bool {
        !self.fields_delta().is_empty() || !matches!(self.draft.cover_edit, TrackCoverDraft::Keep)
    }

    pub(super) fn fields_delta(&self) -> BTreeMap<String, FieldAction> {
        compute_fields_delta(
            &self.draft.baseline_fields,
            &self.draft.fields,
            &self.draft.baseline_tags,
            &self.draft.raw_tags,
            self.is_cue(),
        )
    }

    /// The first edited field whose value the save path rejects
    /// ([`rv_core::TagValuePolicy::Raw`]: NUL only, so `A1` or a timestamped `DATE` save).
    pub(super) fn invalid_field<'a>(
        &self,
        delta: &'a BTreeMap<String, FieldAction>,
    ) -> Option<&'a str> {
        delta.iter().find_map(|(key, action)| {
            let FieldAction::Set { values } = action else {
                return None;
            };
            let canonical = rv_core::normalize_tag_key(key);
            values
                .iter()
                .any(|value| {
                    rv_core::validate_tag_value(&canonical, value, rv_core::TagValuePolicy::Raw)
                        .is_err()
                })
                .then_some(key.as_str())
        })
    }
}
