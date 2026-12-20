//! Loading, validation, unified metadata apply/undo, and `test-support` adapters.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, Global, Image, ImageFormat, Modifiers,
    Subscription, WeakEntity, Window,
};
use rv_components::{InputState, ToastTone};
use rv_core::{
    CoverEdit, FieldAction, SupportedPlatform, TagValuePolicy, TrackDetail, TrackIdParams,
    TrackIdsParams, UndoBatchParams, js_trim, validate_tag_value,
};
use rv_media::{
    TrackEditCapabilities, UnifiedMetadataEditRequest, inspect_track_edit_capabilities,
};
use rv_plugin_api::PluginHost;
use rv_plugin_api::encode_state;
use rv_plugin_api::pane::{fresh_input, sync_input, watch_input};
use rv_plugin_api::tasks::spawn_blocking;

use super::{
    PropertiesView, ResolvedCoverInfo, STANDARD_TAG_FIELDS, SharedBaseline, UnifiedCoverDraft,
};
use crate::legacy_compat::{
    CUE_KEYS, FieldMode, canonical_field_from_detail, parse_image_dimensions,
};
use crate::shared::{
    encode_cover, finish_undo_result, pick_cover_file, read_cover_file, spawn_write,
};
use crate::state::{PropertiesMode, PropertiesTabState, TrackDraftVersion};

pub(super) struct LoadedSelectionPayload {
    pub(super) tracks: Vec<TrackDetail>,
    pub(super) capabilities: Vec<TrackEditCapabilities>,
    pub(super) cover_info: Option<ResolvedCoverInfo>,
}

struct SaveShortcut {
    editors: Vec<WeakEntity<PropertiesView>>,
    _keys: Subscription,
}

impl Global for SaveShortcut {}

pub(crate) fn is_platform_save_shortcut(modifiers: Modifiers, platform: SupportedPlatform) -> bool {
    if modifiers.shift || modifiers.alt {
        return false;
    }
    match platform {
        SupportedPlatform::Darwin => modifiers.platform && !modifiers.control,
        SupportedPlatform::Win32 | SupportedPlatform::Linux => {
            modifiers.control && !modifiers.platform
        }
    }
}

pub(super) fn register_save_shortcut(cx: &mut Context<PropertiesView>) {
    if !cx.has_global::<SaveShortcut>() {
        let keys = cx.intercept_keystrokes(|event, window, cx| {
            let key = &event.keystroke;
            if key.key.eq_ignore_ascii_case("s")
                && !window.default_prevented()
                && let Some(editor) = shortcut_target(window, cx)
            {
                let platform = editor
                    .read(cx)
                    .host
                    .services()
                    .app(cx)
                    .app_capabilities()
                    .platform;
                if is_platform_save_shortcut(key.modifiers, platform) {
                    window.prevent_default();
                    cx.stop_propagation();
                    editor.update(cx, PropertiesView::save);
                }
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

fn shortcut_target(window: &Window, cx: &App) -> Option<Entity<PropertiesView>> {
    let visible = cx
        .global::<SaveShortcut>()
        .editors
        .iter()
        .filter_map(WeakEntity::upgrade)
        .filter(|editor| {
            let pane = editor.read(cx);
            pane.mode == PropertiesMode::Edit && pane.focus.is_rendered(window)
        });
    let eligible = |editor: &Entity<PropertiesView>| {
        let pane = editor.read(cx);
        !pane.host.services().modal_open(cx)
            && !pane.draft.saving
            && !pane.tracks.is_empty()
            && (pane.can_write_all_tags() || pane.can_write_all_covers())
            && pane.is_dirty()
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

fn parse_tag_values(key: &str, raw: &str) -> Vec<String> {
    let allow_multi = !matches!(key, "TITLE" | "ALBUM" | "COMMENT" | "DATE");
    if allow_multi && raw.contains(';') {
        raw.split(';')
            .map(js_trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        let trimmed = js_trim(raw);
        if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![trimmed.to_owned()]
        }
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
            services.set_tab_state_and_title(tab_id, encode_state(&tab), Some(title), cx);
        } else {
            host.set_state(&tab, cx);
        }
    }
}

impl PropertiesView {
    pub(super) fn tab_state(&self, cx: &App) -> Option<PropertiesTabState> {
        PropertiesTabState::from_record(&self.host.services().tab(&self.tab_id, cx)?)
    }

    pub(super) fn persist_draft(&self, cx: &mut Context<Self>) {
        if self.host.services().tab(&self.tab_id, cx).is_none() {
            return;
        }
        let key = self.tab_id.clone();
        self.drafts.update(cx, |store, cx| {
            store.entries.insert(key, self.draft.clone());
            cx.notify();
        });
    }

    pub(super) fn publish_edit(&mut self, cx: &mut Context<Self>) {
        self.publish_edit_impl(true, cx);
    }

    pub(super) fn publish_edit_impl(&mut self, edited: bool, cx: &mut Context<Self>) {
        if self.track_ids.len() == 1
            && let Some(mut tab) = self.tab_state(cx)
        {
            let dirty = self.is_dirty();
            let previous = tab.selected_version(self.writer).cloned();
            let replacement = (edited && dirty).then(|| {
                let mut fields = BTreeMap::new();
                for (key, mode) in &self.draft.shared_modes {
                    match mode {
                        FieldMode::Keep => {}
                        FieldMode::Clear => {
                            fields.insert(key.clone(), String::new());
                        }
                        FieldMode::Set => {
                            let val = self
                                .draft
                                .shared_values
                                .get(key)
                                .cloned()
                                .unwrap_or_default();
                            fields.insert(key.clone(), val);
                        }
                    }
                }
                TrackDraftVersion::edited(self.writer, fields)
            });
            let changed = (edited || !dirty)
                && (tab.draft.is_some() || replacement.is_some())
                && tab.replace_draft_version(previous.as_ref(), replacement);
            if changed && !dirty && tab.bound_draft().is_some() {
                self.apply_restored_version(&tab);
            }
            if changed {
                self.host.set_state(&tab, cx);
            }
        }
        self.persist_draft(cx);
        self.host.services().drafts_changed(cx);
        cx.notify();
    }

    pub(super) fn apply_restored_version(&mut self, tab: &PropertiesTabState) {
        self.draft.reset_edits();
        let Some(version) = tab.selected_version(self.writer) else {
            return;
        };
        if self.tracks.is_empty() {
            for (k, v) in &version.fields {
                let norm = rv_core::normalize_tag_key(k);
                self.draft.shared_modes.insert(norm.clone(), FieldMode::Set);
                self.draft.shared_values.insert(norm, v.clone());
            }
            return;
        }
        let cue_only = self.any_cue_track();
        if !self.can_write_all_tags() {
            return;
        }
        for (k, v) in &version.fields {
            let norm = rv_core::normalize_tag_key(k);
            if norm.is_empty() || (cue_only && !CUE_KEYS.contains(&norm.as_str())) {
                continue;
            }
            let baseline = match self.shared_baseline(&norm) {
                SharedBaseline::Uniform(val) => val,
                SharedBaseline::Mixed => String::new(),
            };
            if v == &baseline {
                continue;
            }
            if js_trim(v).is_empty() {
                if !baseline.is_empty() {
                    self.draft.shared_modes.insert(norm, FieldMode::Clear);
                }
            } else {
                self.draft.shared_modes.insert(norm.clone(), FieldMode::Set);
                self.draft.shared_values.insert(norm, v.clone());
            }
        }
    }

    pub(super) fn reload_draft_from_tab_state(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_state(cx) {
            self.apply_restored_version(&tab);
        } else {
            self.draft.reset_edits();
        }
        self.persist_draft(cx);
        self.host.services().drafts_changed(cx);
        cx.notify();
    }

    pub(super) fn can_write_all_tags(&self) -> bool {
        !self.tracks.is_empty()
            && self.capabilities.len() == self.tracks.len()
            && self.capabilities.iter().all(|c| c.can_write_tags)
    }

    pub(super) fn can_write_all_covers(&self) -> bool {
        !self.tracks.is_empty()
            && self.capabilities.len() == self.tracks.len()
            && self.capabilities.iter().all(|c| c.can_write_cover)
    }

    pub(super) fn any_cue_track(&self) -> bool {
        self.can_write_all_tags() && self.capabilities.iter().any(|c| c.is_cue_virtual_track)
    }

    pub(super) fn can_write_field(&self, key: &str) -> bool {
        self.mode == PropertiesMode::Edit
            && !self.draft.saving
            && self.can_write_all_tags()
            && (!self.any_cue_track() || CUE_KEYS.contains(&key))
    }

    pub(super) fn shared_baseline(&self, key: &str) -> SharedBaseline {
        let Some(first) = self.tracks.first() else {
            return SharedBaseline::Uniform(String::new());
        };
        let first_val = canonical_field_from_detail(first, key);
        for detail in &self.tracks[1..] {
            if canonical_field_from_detail(detail, key) != first_val {
                return SharedBaseline::Mixed;
            }
        }
        SharedBaseline::Uniform(first_val)
    }

    pub(super) fn track_baseline(&self, track_id: i64, key: &str) -> String {
        self.tracks
            .iter()
            .find(|t| t.row.id == track_id)
            .map(|t| canonical_field_from_detail(t, key))
            .unwrap_or_default()
    }

    fn effective_single_field_value(&self, key: &str) -> String {
        if let Some(&tid) = self.track_ids.first()
            && let Some(ov) = self
                .draft
                .per_track_overrides
                .get(&tid)
                .and_then(|m| m.get(key))
        {
            return ov.clone();
        }
        match self
            .draft
            .shared_modes
            .get(key)
            .copied()
            .unwrap_or_default()
        {
            FieldMode::Keep => match self.shared_baseline(key) {
                SharedBaseline::Uniform(val) => val,
                SharedBaseline::Mixed => String::new(),
            },
            FieldMode::Clear => String::new(),
            FieldMode::Set => self
                .draft
                .shared_values
                .get(key)
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub(super) fn all_metadata_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = STANDARD_TAG_FIELDS
            .iter()
            .map(|(k, _)| (*k).to_owned())
            .collect();
        let standard_set: BTreeSet<&str> = STANDARD_TAG_FIELDS.iter().map(|(k, _)| *k).collect();
        let mut extra = BTreeSet::new();
        for track in &self.tracks {
            if track.row.track_total.is_some() {
                extra.insert("TRACKTOTAL".to_owned());
            }
            if track.row.disc_total.is_some() {
                extra.insert("DISCTOTAL".to_owned());
            }
            for tag_key in track.tags.keys() {
                let norm = tag_key.trim().to_uppercase();
                if !norm.is_empty()
                    && !standard_set.contains(norm.as_str())
                    && !norm.starts_with("REPLAYGAIN_")
                {
                    extra.insert(norm);
                }
            }
        }
        for custom in &self.draft.custom_keys {
            if !standard_set.contains(custom.as_str()) {
                extra.insert(custom.clone());
            }
        }
        for k in self.draft.shared_modes.keys() {
            if !standard_set.contains(k.as_str()) {
                extra.insert(k.clone());
            }
        }
        keys.extend(extra);
        keys
    }

    pub(super) fn custom_metadata_keys(&self) -> Vec<String> {
        let standard_set: BTreeSet<&str> = STANDARD_TAG_FIELDS.iter().map(|(k, _)| *k).collect();
        self.all_metadata_keys()
            .into_iter()
            .filter(|k| !standard_set.contains(k.as_str()))
            .collect()
    }

    pub fn is_dirty(&self) -> bool {
        if self.tracks.is_empty() {
            return false;
        }
        let req = self.build_unified_request();
        req.shared_fields
            .values()
            .any(|action| !matches!(action, FieldAction::Keep))
            || req.per_track_fields.values().any(|map| {
                map.values()
                    .any(|action| !matches!(action, FieldAction::Keep))
            })
            || req
                .cover
                .as_ref()
                .is_some_and(|c| !matches!(c, CoverEdit::Keep))
    }

    pub fn validation_error(&self) -> Option<String> {
        let req = self.build_unified_request();
        for (key, action) in &req.shared_fields {
            if let FieldAction::Set { values } = action {
                for val in values {
                    if validate_tag_value(key, val, TagValuePolicy::Raw).is_err() {
                        return Some(key.clone());
                    }
                }
            }
        }
        for map in req.per_track_fields.values() {
            for (key, action) in map {
                if let FieldAction::Set { values } = action {
                    for val in values {
                        if validate_tag_value(key, val, TagValuePolicy::Raw).is_err() {
                            return Some(key.clone());
                        }
                    }
                }
            }
        }
        None
    }

    pub fn build_unified_request(&self) -> UnifiedMetadataEditRequest {
        let cue_restricted = self.any_cue_track();
        let mut shared_fields = BTreeMap::new();
        for key in self.all_metadata_keys() {
            if cue_restricted && !CUE_KEYS.contains(&key.as_str()) {
                continue;
            }
            let mode = self
                .draft
                .shared_modes
                .get(&key)
                .copied()
                .unwrap_or_default();
            let baseline_empty = matches!(
                self.shared_baseline(&key),
                SharedBaseline::Uniform(ref orig) if orig.is_empty()
            );
            let action = match mode {
                FieldMode::Keep => FieldAction::Keep,
                FieldMode::Clear => {
                    if baseline_empty {
                        FieldAction::Keep
                    } else {
                        FieldAction::Clear
                    }
                }
                FieldMode::Set => {
                    let raw = self
                        .draft
                        .shared_values
                        .get(&key)
                        .map_or("", String::as_str);
                    let values = parse_tag_values(&key, raw);
                    if values.is_empty() {
                        if baseline_empty {
                            FieldAction::Keep
                        } else {
                            FieldAction::Clear
                        }
                    } else {
                        FieldAction::Set { values }
                    }
                }
            };
            shared_fields.insert(key, action);
        }

        let mut per_track_fields: BTreeMap<i64, BTreeMap<String, FieldAction>> = BTreeMap::new();
        if self.can_write_all_tags() {
            for (&track_id, map) in &self.draft.per_track_overrides {
                let mut track_actions = BTreeMap::new();
                for (key, raw_val) in map {
                    if cue_restricted && !CUE_KEYS.contains(&key.as_str()) {
                        continue;
                    }
                    let trimmed = js_trim(raw_val);
                    let orig = self.track_baseline(track_id, key);
                    let shared_mode = self
                        .draft
                        .shared_modes
                        .get(key)
                        .copied()
                        .unwrap_or_default();
                    let action = if trimmed == js_trim(&orig) && shared_mode == FieldMode::Keep {
                        FieldAction::Keep
                    } else if trimmed.is_empty() {
                        FieldAction::Clear
                    } else {
                        FieldAction::Set {
                            values: vec![trimmed.to_owned()],
                        }
                    };
                    track_actions.insert(key.clone(), action);
                }
                if !track_actions.is_empty() {
                    per_track_fields.insert(track_id, track_actions);
                }
            }
        }

        let cover = if self.can_write_all_covers() {
            match &self.draft.cover_edit {
                UnifiedCoverDraft::Keep => None,
                UnifiedCoverDraft::Clear => Some(CoverEdit::Clear),
                UnifiedCoverDraft::Replace { bytes, .. } => Some(CoverEdit::SetBase64 {
                    base64: encode_cover(bytes),
                }),
            }
        } else {
            None
        };

        UnifiedMetadataEditRequest {
            taglib: None,
            track_ids: self.track_ids.clone(),
            shared_fields,
            per_track_fields,
            cover,
            source: None,
            summary: String::new(),
            data_dir: PathBuf::new(),
        }
    }

    pub(super) fn ensure_load(&mut self, cx: &mut Context<Self>) {
        if self.track_ids.is_empty() {
            self.tracks.clear();
            self.capabilities.clear();
            self.cover_info = None;
            self.loading = false;
            self.loaded_once = true;
            return;
        }
        let key = (self.library_revision, self.track_ids.clone());
        if self.load_key.as_ref() == Some(&key) {
            return;
        }
        self.load_key = Some(key);
        self.loading = true;
        self.error = None;
        self.load_gen = self.load_gen.wrapping_add(1);
        let expected_gen = self.load_gen;
        let ids = self.track_ids.clone();
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || load_selection_blocking(&app, ids),
            move |this, result, cx| {
                if this.load_gen != expected_gen {
                    return;
                }
                let was_loaded = this.loaded_once;
                this.loading = false;
                this.loaded_once = true;
                match result {
                    Ok(payload) => {
                        this.tracks = payload.tracks;
                        this.capabilities = payload.capabilities;
                        this.cover_info = payload.cover_info;
                        this.error = None;
                        if this.track_ids.len() == 1
                            && let Some(first) = this.tracks.first()
                            && this
                                .host
                                .services()
                                .tab(&this.tab_id, cx)
                                .is_some_and(|tab| tab.title.is_none())
                            && let Some(title) = first
                                .row
                                .title
                                .as_deref()
                                .filter(|t| !t.trim().is_empty())
                                .map(str::to_owned)
                        {
                            let host = this.host.clone();
                            let tab_id = this.tab_id.clone();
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
                        if !was_loaded
                            && this.restored_from_tab_state
                            && this.track_ids.len() == 1
                            && let Some(tab) = this.tab_state(cx)
                            && tab.draft.is_some()
                        {
                            this.restored_from_tab_state = false;
                            this.apply_restored_version(&tab);
                            this.publish_edit_impl(false, cx);
                            return;
                        }
                        this.restored_from_tab_state = false;
                    }
                    Err(err) => {
                        this.error = Some(err);
                    }
                }
                cx.notify();
            },
        );
    }

    pub(super) fn ensure_field_input(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some((input, _)) = self.field_inputs.get(key) {
            return input.clone();
        }
        let input = cx.new(|cx| fresh_input("", window, cx));
        let owned = key.to_owned();
        let sub = watch_input(&input, &self.host, cx, move |this, cx| {
            if this.syncing_inputs {
                return;
            }
            if let Some((inp, _)) = this.field_inputs.get(&owned) {
                let value = inp.read(cx).value().to_string();
                this.on_shared_input_edited(&owned, value, cx);
            }
        });
        self.field_inputs
            .insert(key.to_owned(), (input.clone(), sub));
        input
    }

    pub(super) fn sync_all_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.syncing_inputs = true;
        if std::mem::take(&mut self.sync_custom_inputs) {
            sync_input(&self.new_key_input, &self.draft.new_key_text, window, cx);
            sync_input(&self.new_val_input, &self.draft.new_value_text, window, cx);
        }
        let multiple_label = self.host.t("properties.unified.multipleValues", cx);
        let clear_placeholder = self.host.t("properties.unified.willClearPlaceholder", cx);
        let keys = self.all_metadata_keys();
        for key in keys {
            let mode = self
                .draft
                .shared_modes
                .get(&key)
                .copied()
                .unwrap_or_default();
            let baseline = self.shared_baseline(&key);
            let desired = match mode {
                FieldMode::Keep => match &baseline {
                    SharedBaseline::Uniform(val) => val.clone(),
                    SharedBaseline::Mixed => String::new(),
                },
                FieldMode::Clear => String::new(),
                FieldMode::Set => self
                    .draft
                    .shared_values
                    .get(&key)
                    .cloned()
                    .unwrap_or_default(),
            };
            let placeholder = if mode == FieldMode::Clear {
                clear_placeholder.clone()
            } else if matches!(baseline, SharedBaseline::Mixed) && mode == FieldMode::Keep {
                multiple_label.clone()
            } else {
                String::new()
            };
            let input = self.ensure_field_input(&key, window, cx);
            self.set_field_placeholder(&key, &input, placeholder, window, cx);
            sync_input(&input, &desired, window, cx);
        }
        self.syncing_inputs = false;
    }

    pub(super) fn set_field_placeholder(
        &mut self,
        key: &str,
        input: &Entity<InputState>,
        placeholder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.field_placeholders.get(key).map(String::as_str) != Some(placeholder.as_str()) {
            self.field_placeholders
                .insert(key.to_owned(), placeholder.clone());
            input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
            });
        }
    }

    pub(super) fn on_shared_input_edited(
        &mut self,
        key: &str,
        typed: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_write_field(key) {
            return;
        }
        let prev_mode = self
            .draft
            .shared_modes
            .get(key)
            .copied()
            .unwrap_or_default();
        let prev_val = self
            .draft
            .shared_values
            .get(key)
            .cloned()
            .unwrap_or_default();
        let baseline = self.shared_baseline(key);

        let (next_mode, next_val) = match baseline {
            SharedBaseline::Uniform(orig) => {
                if typed == orig {
                    (FieldMode::Keep, String::new())
                } else if js_trim(&typed).is_empty() {
                    if orig.is_empty() {
                        (FieldMode::Keep, String::new())
                    } else {
                        (FieldMode::Clear, String::new())
                    }
                } else {
                    (FieldMode::Set, typed)
                }
            }
            SharedBaseline::Mixed => {
                if typed.is_empty() {
                    if prev_mode == FieldMode::Set {
                        (FieldMode::Clear, String::new())
                    } else {
                        (prev_mode, String::new())
                    }
                } else {
                    (FieldMode::Set, typed)
                }
            }
        };

        if next_mode == prev_mode && next_val == prev_val {
            return;
        }

        for overrides in self.draft.per_track_overrides.values_mut() {
            overrides.remove(key);
        }
        self.draft.per_track_overrides.retain(|_, m| !m.is_empty());

        if next_mode == FieldMode::Keep {
            self.draft.shared_modes.remove(key);
            self.draft.shared_values.remove(key);
        } else {
            self.draft.shared_modes.insert(key.to_owned(), next_mode);
            self.draft.shared_values.insert(key.to_owned(), next_val);
        }
        self.publish_edit(cx);
    }

    pub fn set_field(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        let norm = js_trim(key).to_uppercase();
        if !norm.is_empty() {
            self.on_shared_input_edited(&norm, value, cx);
        }
    }

    pub fn set_field_text(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        self.set_field(key, value, cx);
    }

    pub fn set_mode(&mut self, key: &str, mode: FieldMode, cx: &mut Context<Self>) {
        let norm = js_trim(key).to_uppercase();
        if norm.is_empty() || !self.can_write_field(&norm) {
            return;
        }
        for overrides in self.draft.per_track_overrides.values_mut() {
            overrides.remove(&norm);
        }
        self.draft.per_track_overrides.retain(|_, m| !m.is_empty());
        if mode == FieldMode::Keep {
            self.draft.shared_modes.remove(&norm);
            self.draft.shared_values.remove(&norm);
        } else {
            self.draft.shared_modes.insert(norm.clone(), mode);
            if mode == FieldMode::Clear {
                self.draft.shared_values.remove(&norm);
            }
        }
        self.publish_edit(cx);
    }

    pub fn add_custom_tag(&mut self, key: String, value: String, cx: &mut Context<Self>) -> bool {
        if !self.can_write_all_tags() || self.any_cue_track() || self.mode != PropertiesMode::Edit {
            return false;
        }
        let norm = js_trim(&key).to_uppercase();
        if norm.is_empty()
            || !norm
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return false;
        }
        if self
            .all_metadata_keys()
            .iter()
            .any(|existing| existing == &norm)
        {
            let msg = self.host.t("inspector.tags.duplicate", cx);
            self.host.services().push_toast(msg, ToastTone::Warn, cx);
            return false;
        }
        self.draft.custom_keys.insert(norm.clone());
        if !js_trim(&value).is_empty() {
            self.draft.shared_modes.insert(norm.clone(), FieldMode::Set);
            self.draft.shared_values.insert(norm, value);
        }
        self.draft.new_key_text.clear();
        self.draft.new_value_text.clear();
        self.sync_custom_inputs = true;
        self.publish_edit(cx);
        true
    }

    pub(super) fn reset_fields(&mut self, cx: &mut Context<Self>) {
        self.draft.reset_edits();
        self.publish_edit(cx);
    }

    pub(super) fn stage_cover(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.can_write_all_covers() || self.mode != PropertiesMode::Edit {
            return;
        }
        let Some((bytes, mime)) = read_cover_file(&path) else {
            let msg = self.host.t("inspector.cover.invalidImage", cx);
            self.host.services().push_toast(msg, ToastTone::Err, cx);
            return;
        };
        let dimensions = parse_image_dimensions(&bytes);
        let format = match mime {
            "image/png" => Some(ImageFormat::Png),
            "image/webp" => Some(ImageFormat::Webp),
            "image/jpeg" => Some(ImageFormat::Jpeg),
            _ => None,
        };
        let preview = format.map(|fmt| Arc::new(Image::from_bytes(fmt, bytes.clone())));
        self.draft.cover_edit = UnifiedCoverDraft::Replace {
            path,
            mime,
            bytes: Rc::from(bytes),
            dimensions,
            preview,
        };
        self.publish_edit(cx);
    }

    pub(super) fn pick_cover(&mut self, cx: &mut Context<Self>) {
        if !self.can_write_all_covers() || self.mode != PropertiesMode::Edit || self.draft.saving {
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
                }
            },
        );
    }

    pub(super) fn cancel_and_close(&mut self, cx: &mut Context<Self>) {
        if self.draft.saving {
            return;
        }
        if self.is_dirty() {
            self.reset_fields(cx);
        }
        self.host.services().close_tab(&self.tab_id, cx);
    }

    pub(super) fn save_and_close(&mut self, cx: &mut Context<Self>) {
        if self.draft.saving {
            return;
        }
        if !self.is_dirty() {
            self.host.services().close_tab(&self.tab_id, cx);
            return;
        }
        self.save_with_close(true, cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.save_with_close(false, cx);
    }

    fn save_with_close(&mut self, close_on_ok: bool, cx: &mut Context<Self>) {
        if self.mode != PropertiesMode::Edit
            || self.draft.saving
            || !self.is_dirty()
            || self.validation_error().is_some()
        {
            return;
        }
        let request = self.build_unified_request();
        let has_tag_changes = request
            .shared_fields
            .values()
            .any(|a| !matches!(a, FieldAction::Keep))
            || request
                .per_track_fields
                .values()
                .any(|m| m.values().any(|a| !matches!(a, FieldAction::Keep)));
        let has_cover_change = request.cover.is_some();
        if (has_tag_changes && !self.can_write_all_tags())
            || (has_cover_change && !self.can_write_all_covers())
        {
            return;
        }

        let submitted = self
            .tab_state(cx)
            .and_then(|tab| tab.selected_version(self.writer).cloned());
        let saved_title = (self.track_ids.len() == 1)
            .then(|| self.effective_single_field_value("TITLE"))
            .map(|value| js_trim(&value).to_owned())
            .filter(|value| !value.is_empty());

        self.draft.saving = true;
        self.draft.stale_from_sync = false;
        self.draft.save_warning = None;
        self.persist_draft(cx);
        cx.notify();

        let app = self.host.services().app(cx);
        let tab_id = self.tab_id.clone();
        let track_count = self.track_ids.len();
        let drafts_store = self.drafts.clone();

        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move { app.apply_unified_metadata_edits(request).await },
            move |host, result, tab_is_live, cx| match result {
                Ok(applied) => {
                    let warning = (!applied.unsaved_warnings.is_empty()).then(|| {
                        applied
                            .unsaved_warnings
                            .iter()
                            .flat_map(|w| w.fields.iter().cloned())
                            .collect::<Vec<_>>()
                            .join(", ")
                    });
                    let batch_id_opt = (applied.batch_id > 0).then_some(applied.batch_id);
                    if tab_is_live {
                        if let Some(submitted) = submitted.as_ref() {
                            clear_dock_draft(host, &tab_id, submitted, saved_title, cx);
                        } else if let Some(title) = saved_title {
                            host.services().set_tab_title(&tab_id, Some(title), cx);
                        }
                        let has_remaining_draft = host
                            .services()
                            .tab(&tab_id, cx)
                            .and_then(|rec| PropertiesTabState::from_record(&rec))
                            .is_some_and(|tab| tab.bound_draft().is_some());
                        drafts_store.update(cx, |store, cx| {
                            let stale = store
                                .entries
                                .get(&tab_id)
                                .is_some_and(|entry| entry.stale_from_sync);
                            if has_remaining_draft || stale {
                                store.entries.remove(&tab_id);
                            } else if let Some(entry) = store.entries.get_mut(&tab_id) {
                                entry.saving = false;
                                entry.stale_from_sync = false;
                                entry.reset_edits();
                                entry.save_warning = warning;
                                entry.batch_id = batch_id_opt;
                            }
                            cx.notify();
                        });
                    }
                    if let Some(batch_id) = batch_id_opt {
                        host.services().set_last_edit_batch_id(Some(batch_id), cx);
                    }
                    let updated_count = applied.updated_track_ids.len();
                    let toast = if track_count <= 1 {
                        host.t("inspector.toast.saved", cx)
                    } else {
                        host.t_args(
                            "properties.batch.appliedToast",
                            &[("count", &updated_count.to_string())],
                            cx,
                        )
                    };
                    host.services().push_toast(toast, ToastTone::Ok, cx);
                    host.services().drafts_changed(cx);
                    host.services().reload_after_write(cx);
                    if close_on_ok && tab_is_live {
                        host.services().close_tab(&tab_id, cx);
                    }
                }
                Err(_) => {
                    if tab_is_live {
                        drafts_store.update(cx, |store, cx| {
                            let stale = store
                                .entries
                                .get(&tab_id)
                                .is_some_and(|entry| entry.stale_from_sync);
                            if stale {
                                store.entries.remove(&tab_id);
                            } else if let Some(entry) = store.entries.get_mut(&tab_id) {
                                entry.saving = false;
                            }
                            cx.notify();
                        });
                    }
                    host.services().push_toast(
                        host.t("inspector.status.saveFailed", cx),
                        ToastTone::Err,
                        cx,
                    );
                }
            },
        );
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(batch_id) = (if self.track_ids.len() > 1 {
            self.draft.batch_id
        } else {
            self.draft
                .batch_id
                .or_else(|| self.host.services().last_edit_batch_id(cx))
        }) else {
            return;
        };
        let app = self.host.services().app(cx);
        let tab_id = self.tab_id.clone();
        let drafts_store = self.drafts.clone();
        let submitted = self
            .tab_state(cx)
            .and_then(|tab| tab.selected_version(self.writer).cloned());
        spawn_write(
            &self.host,
            tab_id.clone(),
            cx,
            async move { app.undo_batch(&UndoBatchParams { batch_id }).await },
            move |host, result, tab_is_live, cx| {
                let ok = result.is_ok();
                if ok && tab_is_live {
                    if let Some(submitted) = submitted.as_ref() {
                        clear_dock_draft(host, &tab_id, submitted, None, cx);
                    }
                    drafts_store.update(cx, |store, cx| {
                        if let Some(entry) = store.entries.get_mut(&tab_id) {
                            entry.reset_edits();
                            entry.batch_id = None;
                        }
                        cx.notify();
                    });
                    host.services().drafts_changed(cx);
                }
                finish_undo_result(host, batch_id, ok, cx);
            },
        );
    }

    pub(super) fn copy_single_path(&self, cx: &mut Context<Self>) {
        let Some(track) = self.tracks.first() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(track.row.path.clone()));
        let msg = self.host.t("inspector.file.pathCopied", cx);
        self.host.services().push_toast(msg, ToastTone::Ok, cx);
    }

    pub(super) fn reveal_single_track(&self, cx: &mut Context<Self>) {
        if self.track_ids.len() != 1 {
            return;
        }
        let Some(&track_id) = self.track_ids.first() else {
            return;
        };
        let app = self.host.services().app(cx);
        spawn_blocking(
            &self.host,
            cx,
            move || app.reveal_track(&TrackIdParams { id: track_id }),
            |this, res, cx| {
                if res.is_err() {
                    let msg = this.host.t("inspector.file.revealError", cx);
                    this.host.services().push_toast(msg, ToastTone::Err, cx);
                }
            },
        );
    }
}

pub(super) fn load_selection_blocking(
    app: &rv_app::AppService,
    track_ids: Vec<i64>,
) -> Result<LoadedSelectionPayload, String> {
    let loaded = app
        .get_tracks(&TrackIdsParams {
            ids: track_ids.clone(),
        })
        .map_err(|e| e.message)?;
    let by_id: BTreeMap<i64, TrackDetail> = loaded.into_iter().map(|t| (t.row.id, t)).collect();
    let tracks: Vec<TrackDetail> = track_ids
        .iter()
        .filter_map(|id| by_id.get(id).cloned())
        .collect();
    let capabilities: Vec<TrackEditCapabilities> =
        tracks.iter().map(inspect_track_edit_capabilities).collect();

    let representative_cover_track = tracks.iter().find(|t| t.row.has_cover).map(|t| t.row.id);
    let cover_info = representative_cover_track.and_then(|tid| {
        let resolved = app.resolve_cover(tid).ok()??;
        let path = Path::new(&resolved.file_path);
        let bytes = std::fs::read(path).ok()?;
        let dimensions = parse_image_dimensions(&bytes);
        Some(ResolvedCoverInfo {
            mime: resolved.mime,
            size_bytes: i64::try_from(bytes.len()).unwrap_or(0),
            dimensions,
        })
    });

    Ok(LoadedSelectionPayload {
        tracks,
        capabilities,
        cover_info,
    })
}
