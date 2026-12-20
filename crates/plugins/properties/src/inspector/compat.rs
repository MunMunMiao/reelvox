//! Test and `test-support` helper adapters for [`PropertiesView`].

#[cfg(feature = "test-support")]
use std::path::PathBuf;
#[cfg(feature = "test-support")]
use std::sync::Arc;

#[cfg(feature = "test-support")]
use gpui_kit::App;
use gpui_kit::Context;
#[cfg(test)]
use rv_core::TrackDetail;
#[cfg(feature = "test-support")]
use rv_core::{BatchEditPreview, BatchEditRequest, js_trim};
#[cfg(test)]
use rv_media::inspect_track_edit_capabilities;

use super::PropertiesView;
#[cfg(feature = "test-support")]
use super::actions::load_selection_blocking;
#[cfg(feature = "test-support")]
use crate::legacy_compat::RuleDraft;

#[cfg(test)]
impl PropertiesView {
    pub(crate) fn seed_loaded_tracks_for_test(
        &mut self,
        tracks: Vec<TrackDetail>,
        cx: &mut Context<Self>,
    ) {
        self.capabilities = tracks.iter().map(inspect_track_edit_capabilities).collect();
        self.tracks = tracks;
        self.loading = false;
        self.loaded_once = true;
        self.load_key = Some((self.library_revision, self.track_ids.clone()));
        self.error = None;
        cx.notify();
    }
}

#[cfg(feature = "test-support")]
impl PropertiesView {
    pub fn load_detail_sync(&mut self, cx: &mut Context<Self>) {
        let app = self.host.services().app(cx);
        let ids = self.track_ids.clone();
        match load_selection_blocking(&app, ids.clone()) {
            Ok(payload) => {
                self.tracks = payload.tracks;
                self.capabilities = payload.capabilities;
                self.cover_info = payload.cover_info;
                self.loading = false;
                self.loaded_once = true;
                self.load_key = Some((self.library_revision, ids));
                self.error = None;
            }
            Err(err) => {
                self.loading = false;
                self.loaded_once = true;
                self.error = Some(err);
            }
        }
        cx.notify();
    }

    pub fn save_pending(&self, cx: &App) -> bool {
        self.drafts
            .read(cx)
            .entries
            .get(&self.tab_id)
            .is_some_and(|draft| draft.saving)
    }

    pub fn set_cover_text(&mut self, value: String, cx: &mut Context<Self>) {
        self.draft.cover_path_text = value;
        self.persist_draft(cx);
        cx.notify();
    }

    pub fn use_cover_path(&mut self, cx: &mut Context<Self>) {
        let path = js_trim(&self.draft.cover_path_text).to_owned();
        if !path.is_empty() {
            self.stage_cover(PathBuf::from(path), cx);
        }
    }

    pub fn apply_edits(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    pub fn request(&self, _cx: &App) -> Option<BatchEditRequest> {
        let worklist_id = self.worklist_id?;
        let unified = self.build_unified_request();
        let rules = self
            .compat_rules
            .iter()
            .filter_map(RuleDraft::to_rule)
            .collect();
        Some(BatchEditRequest {
            worklist_id,
            track_ids: unified.track_ids,
            fields: unified.shared_fields,
            cover: unified.cover,
            rules,
            summary: None,
        })
    }

    pub fn debounce_previews_for_test(&mut self) {}

    pub fn preview_requests_for_test(&self) -> (usize, Option<tokio::task::AbortHandle>) {
        (self.compat_previews_started, None)
    }

    pub fn seed_preview_for_test(&mut self, preview: BatchEditPreview, cx: &mut Context<Self>) {
        self.compat_preview = Some(preview);
        cx.notify();
    }

    pub fn add_rule(&mut self, draft: RuleDraft, cx: &mut Context<Self>) {
        self.compat_rules.push(draft);
        cx.notify();
    }

    pub fn disable_rules_for_test(&mut self, cx: &mut Context<Self>) {
        self.compat_rules.clear();
        cx.notify();
    }

    pub fn decoded_cover_preview(&self, _cx: &App) -> Option<Arc<gpui_kit::RenderImage>> {
        None
    }

    pub fn input_subscription_counts(&self) -> (usize, usize) {
        (self.field_inputs.len(), self.compat_rule_slots.len())
    }

    pub fn set_rule_text(&mut self, slot: &str, value: String, cx: &mut Context<Self>) {
        self.compat_rule_slots.insert(slot.to_owned(), value);
        cx.notify();
    }
}
