//! Unified foobar2000-style 3-tab track properties & artwork inspector (`元数据 | 文件详情 | 封面`).

mod actions;
#[cfg(test)]
pub(crate) use actions::is_platform_save_shortcut;
#[cfg(any(test, feature = "test-support"))]
mod compat;
mod details_and_cover;
mod metadata_tab;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Image, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, px,
};
use rv_components::{
    AlertBanner, AlertTone, BadgeVariant, ControlSize, EmptyState, InputState, MonoButton,
    MonoButtonVariant, MonoPopupMenuItem, MonoSegmentedTab, MonoSegmentedTabs, PaneFooter,
    StatusBadge,
};
#[cfg(feature = "test-support")]
use rv_core::BatchEditPreview;
use rv_core::{TabRecord, TrackDetail};
use rv_media::TrackEditCapabilities;
use rv_plugin_api::pane::{fresh_input, observed_text, pane_shell, watch_input};
use rv_plugin_api::tab_store::{TabStore, existing_tab_store, tab_store};
use rv_plugin_api::{HostEvent, PluginHost, track_set_key};
use rv_ui_kit::theme::metrics;
use uuid::Uuid;

use crate::legacy_compat::FieldMode;
#[cfg(feature = "test-support")]
use crate::legacy_compat::RuleDraft;
use crate::state::{PropertiesMode, PropertiesSubTab, PropertiesTabState};

pub(super) const STANDARD_TAG_FIELDS: &[(&str, &str)] = &[
    ("TITLE", "inspector.field.title"),
    ("ARTIST", "inspector.field.artist"),
    ("ALBUM", "inspector.field.album"),
    ("ALBUMARTIST", "inspector.field.albumArtist"),
    ("TRACKNUMBER", "inspector.field.trackNo"),
    ("DISCNUMBER", "inspector.field.discNo"),
    ("DATE", "inspector.field.year"),
    ("GENRE", "inspector.field.genre"),
    ("COMPOSER", "properties.single.field.composer"),
    ("CONDUCTOR", "properties.unified.field.conductor"),
    ("COMMENT", "properties.unified.field.comment"),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SharedBaseline {
    Uniform(String),
    Mixed,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) enum UnifiedCoverDraft {
    #[default]
    Keep,
    Clear,
    Replace {
        path: PathBuf,
        mime: &'static str,
        bytes: Rc<[u8]>,
        dimensions: Option<(u32, u32)>,
        preview: Option<Arc<Image>>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ResolvedCoverInfo {
    pub(super) mime: String,
    pub(super) size_bytes: i64,
    pub(super) dimensions: Option<(u32, u32)>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct UnifiedInspectorDraft {
    pub(super) subject: Rc<[i64]>,
    pub(super) active_sub_tab: PropertiesSubTab,
    pub(super) shared_modes: BTreeMap<String, FieldMode>,
    pub(super) shared_values: BTreeMap<String, String>,
    pub(super) per_track_overrides: BTreeMap<i64, BTreeMap<String, String>>,
    pub(super) custom_keys: BTreeSet<String>,
    pub(super) new_key_text: String,
    pub(super) new_value_text: String,
    pub(super) cover_edit: UnifiedCoverDraft,
    pub(super) cover_path_text: String,
    pub(super) save_warning: Option<String>,
    pub(super) saving: bool,
    pub(super) stale_from_sync: bool,
    pub(super) batch_id: Option<i64>,
}

impl UnifiedInspectorDraft {
    pub(crate) fn has_pending(&self) -> bool {
        self.shared_modes
            .values()
            .any(|mode| *mode != FieldMode::Keep)
            || self.per_track_overrides.values().any(|map| !map.is_empty())
            || !matches!(self.cover_edit, UnifiedCoverDraft::Keep)
    }

    pub(crate) fn reset_edits(&mut self) {
        self.shared_modes.clear();
        self.shared_values.clear();
        self.per_track_overrides.clear();
        self.cover_edit = UnifiedCoverDraft::Keep;
        self.cover_path_text.clear();
        self.save_warning = None;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CoverSlot {
    #[default]
    Front,
    Back,
    Disc,
    Artist,
}

impl CoverSlot {
    pub(super) const fn index(self) -> usize {
        match self {
            Self::Front => 0,
            Self::Back => 1,
            Self::Disc => 2,
            Self::Artist => 3,
        }
    }

    pub(super) const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Back,
            2 => Self::Disc,
            3 => Self::Artist,
            _ => Self::Front,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InspectModalMode {
    SingleValue,
    PerTrack,
}

pub(super) struct FieldInspectModalState {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) mode: InspectModalMode,
    pub(super) single_input: Entity<InputState>,
    pub(super) _single_sub: Subscription,
    pub(super) rows: Vec<(i64, String, Entity<InputState>, Subscription)>,
}

/// Unified foobar2000-style 3-tab inspector (`元数据 | 文件详情 | 封面`) for 1 or N tracks.
pub struct PropertiesView {
    pub(super) host: PluginHost,
    pub(super) tab_id: SharedString,
    pub(super) writer: Uuid,
    pub(super) mode: PropertiesMode,
    pub(super) worklist_id: Option<i64>,
    pub(super) track_ids: Vec<i64>,
    pub(super) focus: FocusHandle,
    pub(super) draft: UnifiedInspectorDraft,
    pub(super) drafts: Entity<TabStore<UnifiedInspectorDraft>>,
    pub(super) tracks: Vec<TrackDetail>,
    pub(super) capabilities: Vec<TrackEditCapabilities>,
    pub(super) cover_info: Option<ResolvedCoverInfo>,
    pub(super) cover_slot: CoverSlot,
    pub(super) field_inputs: BTreeMap<String, (Entity<InputState>, Subscription)>,
    pub(super) field_placeholders: BTreeMap<String, String>,
    pub(super) new_key_input: Entity<InputState>,
    pub(super) new_val_input: Entity<InputState>,
    pub(super) sync_custom_inputs: bool,
    pub(super) syncing_inputs: bool,
    pub(super) restored_from_tab_state: bool,
    pub(super) inspect_modal: Option<FieldInspectModalState>,
    pub(super) subs: Vec<Subscription>,
    pub(super) loading: bool,
    pub(super) loaded_once: bool,
    pub(super) error: Option<String>,
    pub(super) library_revision: u64,
    pub(super) load_key: Option<(u64, Vec<i64>)>,
    pub(super) load_gen: u64,
    #[cfg(feature = "test-support")]
    pub(super) compat_rules: Vec<RuleDraft>,
    #[cfg(feature = "test-support")]
    pub(super) compat_rule_slots: BTreeMap<String, String>,
    #[cfg(feature = "test-support")]
    pub(super) compat_preview: Option<BatchEditPreview>,
    #[cfg(feature = "test-support")]
    pub(super) compat_previews_started: usize,
}

rv_core::impl_debug_non_exhaustive!(PropertiesView);

impl PropertiesView {
    pub fn new(
        host: PluginHost,
        tab_id: SharedString,
        tab_state: PropertiesTabState,
        writer: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let drafts = tab_store::<UnifiedInspectorDraft>(&host, cx);
        let subject: Rc<[i64]> = Rc::from(track_set_key(&tab_state.track_ids));
        let stored_draft = drafts
            .read(cx)
            .entries
            .get(&tab_id)
            .filter(|entry| entry.subject == subject)
            .cloned();
        let restored_from_tab_state = stored_draft.is_none();
        let mut draft = stored_draft.unwrap_or_else(|| UnifiedInspectorDraft {
            subject: subject.clone(),
            active_sub_tab: tab_state.effective_sub_tab(),
            ..UnifiedInspectorDraft::default()
        });

        if !draft.has_pending()
            && let Some(persisted) = tab_state.selected_version(writer)
        {
            for (k, v) in &persisted.fields {
                draft.shared_modes.insert(k.clone(), FieldMode::Set);
                draft.shared_values.insert(k.clone(), v.clone());
            }
        }

        let events = host.services().events(cx);
        let new_key_placeholder = host.t("inspector.tags.newKey", cx);
        let new_val_placeholder = host.t("inspector.tags.valuePlaceholder", cx);
        let new_key_input = cx.new(|cx| fresh_input(&new_key_placeholder, window, cx));
        let new_val_input = cx.new(|cx| fresh_input(&new_val_placeholder, window, cx));

        let mut pane = Self {
            host: host.clone(),
            tab_id,
            writer,
            mode: tab_state.mode,
            worklist_id: tab_state.worklist_id,
            track_ids: tab_state.track_ids,
            focus: cx.focus_handle(),
            draft,
            drafts: drafts.clone(),
            tracks: Vec::new(),
            capabilities: Vec::new(),
            cover_info: None,
            cover_slot: CoverSlot::Front,
            field_inputs: BTreeMap::new(),
            field_placeholders: BTreeMap::new(),
            new_key_input,
            new_val_input,
            sync_custom_inputs: true,
            syncing_inputs: false,
            restored_from_tab_state,
            inspect_modal: None,
            subs: Vec::new(),
            loading: false,
            loaded_once: false,
            error: None,
            library_revision: 0,
            load_key: None,
            load_gen: 0,
            #[cfg(feature = "test-support")]
            compat_rules: Vec::new(),
            #[cfg(feature = "test-support")]
            compat_rule_slots: BTreeMap::new(),
            #[cfg(feature = "test-support")]
            compat_preview: None,
            #[cfg(feature = "test-support")]
            compat_previews_started: 0,
        };

        pane.subs
            .push(cx.subscribe(&events, |pane, _, event, cx| match event {
                HostEvent::LibraryChanged { revision } => {
                    pane.library_revision = *revision;
                    pane.load_key = None;
                    pane.load_gen = pane.load_gen.wrapping_add(1);
                    cx.notify();
                }
                HostEvent::CoversChanged => cx.notify(),
                HostEvent::TabStateChanged { tab_id } if tab_id == &pane.tab_id => {
                    if let Some(tab) = pane.tab_state(cx) {
                        pane.mode = tab.mode;
                        pane.draft.active_sub_tab = tab.effective_sub_tab();
                        if pane.track_ids != tab.track_ids || pane.worklist_id != tab.worklist_id {
                            let same_set =
                                track_set_key(&pane.track_ids) == track_set_key(&tab.track_ids);
                            pane.track_ids = tab.track_ids;
                            pane.worklist_id = tab.worklist_id;
                            if !same_set {
                                pane.draft.subject = Rc::from(track_set_key(&pane.track_ids));
                                pane.draft.reset_edits();
                            }
                            pane.load_key = None;
                            pane.load_gen = pane.load_gen.wrapping_add(1);
                        } else if pane.track_ids.len() == 1
                            && !pane.draft.saving
                            && tab.bound_draft().is_none()
                            && pane.draft.has_pending()
                            && matches!(pane.draft.cover_edit, UnifiedCoverDraft::Keep)
                        {
                            pane.reload_draft_from_tab_state(cx);
                            return;
                        }
                        cx.notify();
                    }
                }
                _ => {}
            }));

        pane.subs.push(cx.observe(&drafts, |pane, drafts, cx| {
            if let Some(stored) = drafts.read(cx).entries.get(&pane.tab_id) {
                if stored.subject == pane.draft.subject && stored != &pane.draft {
                    pane.sync_custom_inputs |= stored.new_key_text != pane.draft.new_key_text
                        || stored.new_value_text != pane.draft.new_value_text;
                    pane.draft = stored.clone();
                    cx.notify();
                }
            } else {
                pane.draft.saving = false;
                pane.draft.stale_from_sync = false;
                pane.reload_draft_from_tab_state(cx);
            }
        }));

        actions::register_save_shortcut(cx);

        pane.subs
            .push(watch_input(&pane.new_key_input, &host, cx, |this, cx| {
                if this.syncing_inputs {
                    return;
                }
                let value = this.new_key_input.read(cx).value().to_string();
                if this.draft.new_key_text != value {
                    this.draft.new_key_text = value;
                    this.persist_draft(cx);
                    cx.notify();
                }
            }));
        pane.subs
            .push(watch_input(&pane.new_val_input, &host, cx, |this, cx| {
                if this.syncing_inputs {
                    return;
                }
                let value = this.new_val_input.read(cx).value().to_string();
                if this.draft.new_value_text != value {
                    this.draft.new_value_text = value;
                    this.persist_draft(cx);
                }
            }));

        pane
    }

    pub(crate) fn write_pending(host: &PluginHost, tab_id: &str, cx: &mut App) -> bool {
        tab_store::<UnifiedInspectorDraft>(host, cx)
            .read(cx)
            .entries
            .get(tab_id)
            .is_some_and(|draft| draft.saving)
    }

    pub(crate) fn has_live_edits(
        host: &PluginHost,
        tab_id: &str,
        subject: &[i64],
        cx: &mut App,
    ) -> bool {
        tab_store::<UnifiedInspectorDraft>(host, cx)
            .read(cx)
            .entries
            .get(tab_id)
            .is_some_and(|draft| {
                draft.subject.as_ref() == subject && (draft.saving || draft.has_pending())
            })
    }

    pub(crate) fn has_pending_edits(tab: &TabRecord, cx: &App) -> bool {
        existing_tab_store::<UnifiedInspectorDraft>(cx)
            .and_then(|store| {
                let entry = store.read(cx).entries.get(tab.id.as_str())?;
                entry.has_pending().then(|| entry.subject.clone())
            })
            .is_some_and(|subject| {
                PropertiesTabState::from_record(tab)
                    .is_some_and(|state| track_set_key(&state.track_ids)[..] == subject[..])
            })
    }

    pub(crate) fn forget_loaded_draft(tab_id: &str, cx: &mut App) {
        let Some(store) = existing_tab_store::<UnifiedInspectorDraft>(cx) else {
            return;
        };
        store.update(cx, |store, cx| {
            if let Some(entry) = store.entries.get_mut(tab_id)
                && entry.saving
            {
                entry.stale_from_sync = true;
                return;
            }
            store.entries.remove(tab_id);
            cx.notify();
        });
    }

    #[cfg(test)]
    pub(crate) fn insert_saving_draft_for_test(host: &PluginHost, tab_id: &str, cx: &mut App) {
        let store = tab_store::<UnifiedInspectorDraft>(host, cx);
        let subject = host
            .services()
            .tab(tab_id, cx)
            .and_then(|rec| PropertiesTabState::from_record(&rec))
            .map(|st| Rc::from(track_set_key(&st.track_ids)))
            .unwrap_or_default();
        store.update(cx, |s, cx| {
            s.entries.insert(
                SharedString::from(tab_id.to_owned()),
                UnifiedInspectorDraft {
                    subject,
                    saving: true,
                    ..UnifiedInspectorDraft::default()
                },
            );
            cx.notify();
        });
    }

    #[cfg(test)]
    pub(crate) fn insert_pending_draft_for_test(
        host: &PluginHost,
        tab_id: &str,
        subject: &[i64],
        cx: &mut App,
    ) {
        let store = tab_store::<UnifiedInspectorDraft>(host, cx);
        store.update(cx, |s, cx| {
            let mut draft = UnifiedInspectorDraft {
                subject: Rc::from(track_set_key(subject)),
                ..UnifiedInspectorDraft::default()
            };
            draft
                .shared_modes
                .insert("TITLE".to_owned(), FieldMode::Set);
            draft
                .shared_values
                .insert("TITLE".to_owned(), "Updated".to_owned());
            s.entries
                .insert(SharedString::from(tab_id.to_owned()), draft);
            cx.notify();
        });
    }

    pub fn active_sub_tab(&self) -> PropertiesSubTab {
        self.draft.active_sub_tab
    }

    pub fn set_sub_tab(&mut self, sub: PropertiesSubTab, cx: &mut Context<Self>) {
        self.draft.active_sub_tab = sub;
        self.persist_draft(cx);
        if let Some(mut tab) = self.tab_state(cx)
            && tab.effective_sub_tab() != sub
        {
            tab.set_effective_sub_tab(sub);
            self.host.set_state(&tab, cx);
        }
        cx.notify();
    }

    pub fn loaded_tracks(&self) -> &[TrackDetail] {
        &self.tracks
    }

    pub fn capabilities(&self) -> &[TrackEditCapabilities] {
        &self.capabilities
    }
}

impl Render for PropertiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_load(cx);
        let editing = self.mode == PropertiesMode::Edit;
        let loaded = !self.tracks.is_empty();
        if loaded && editing {
            self.sync_all_inputs(window, cx);
        }

        let tab_id = self.tab_id.clone();
        let theme = self.host.services().theme(cx);
        let width = self
            .host
            .services()
            .pane_size(&tab_id, window, cx)
            .width
            .as_f32();
        let sub = self.draft.active_sub_tab;
        let dirty = editing && loaded && self.is_dirty();
        let invalid = dirty.then(|| self.validation_error()).flatten();
        let saving = self.draft.saving;
        let can_write_tags = self.can_write_all_tags();
        let can_write_covers = self.can_write_all_covers();
        let read_only = loaded && !can_write_tags && !can_write_covers;
        let can_undo = if self.track_ids.len() > 1 {
            self.draft.batch_id.is_some()
        } else {
            self.draft.batch_id.is_some() || self.host.services().last_edit_batch_id(cx).is_some()
        };

        let other_drafts = dirty
            && self.tab_state(cx).is_some_and(|tab| {
                tab.bound_draft()
                    .is_some_and(|draft| draft.has_alternatives())
            });
        let draft_status = if other_drafts {
            "inspector.field.multipleDrafts"
        } else {
            "inspector.field.dirty"
        };

        let pane_tabs = cx.entity();
        let tabs = MonoSegmentedTabs::new(
            SharedString::from(format!("track-property-tabs-{tab_id}")),
            theme,
        )
        .size(ControlSize::Compact)
        .selected_index(sub.index())
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.tab.metadata", cx)).id(
                SharedString::from(format!("properties-tab-metadata-{tab_id}")),
            ),
        )
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.tab.fileDetails", cx))
                .id(SharedString::from(format!("properties-tab-file-{tab_id}"))),
        )
        .tab(
            MonoSegmentedTab::new(self.host.t("properties.unified.tab.cover", cx))
                .id(SharedString::from(format!("properties-tab-cover-{tab_id}"))),
        )
        .on_select(move |index, _, cx| {
            pane_tabs.update(cx, |this, cx| {
                this.set_sub_tab(PropertiesSubTab::from_index(index), cx);
            });
        });

        let leading = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_8)
            .child(tabs)
            .when(self.track_ids.len() > 1, |d| {
                d.child(StatusBadge::new(
                    "properties-selection-count-badge",
                    self.host.t_args(
                        "properties.batch.selectionCount",
                        &[("count", &self.track_ids.len().to_string())],
                        cx,
                    ),
                    BadgeVariant::Neutral,
                    theme,
                ))
            })
            .when(read_only, |d| {
                d.child(StatusBadge::new(
                    "properties-readonly-badge",
                    self.host.t("properties.unified.readonly.badge", cx),
                    BadgeVariant::Neutral,
                    theme,
                ))
            })
            .when(dirty, |d| {
                d.child(StatusBadge::new(
                    "properties-dirty-badge",
                    self.host.t(draft_status, cx),
                    BadgeVariant::Warn,
                    theme,
                ))
            });

        let can_add_custom_field = editing
            && loaded
            && sub == PropertiesSubTab::Metadata
            && can_write_tags
            && !self.any_cue_track()
            && !saving;
        let actions = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap(metrics::SPACE_4);

        let apply_label = if saving {
            self.host.t("inspector.action.saving", cx)
        } else {
            self.host.t("properties.unified.action.apply", cx)
        };
        let show_footer = editing && sub != PropertiesSubTab::FileDetails;
        let footer = show_footer.then(|| {
            let pane_tools = cx.entity();
            let pane_undo = cx.entity();
            let pane_reset = cx.entity();
            let pane_cancel = cx.entity();
            let pane_apply = cx.entity();
            let pane_ok = cx.entity();
            let can_commit = dirty && !read_only && !saving && invalid.is_none();
            let ok_disabled = saving || (dirty && (read_only || invalid.is_some()));
            let is_single_track = self.track_ids.len() == 1 && loaded;

            let tools_label = self.host.t("properties.unified.tools", cx);
            let add_custom_label = self.host.t("properties.unified.addCustomField", cx);
            let reset_label = self.host.t("inspector.action.reset", cx);
            let undo_label = self.host.t("inspector.batch.undo", cx);
            let copy_path_label = self.host.t("inspector.action.copyPath", cx);
            let tab_id_tools = tab_id.clone();

            let tools_btn = MonoButton::new(
                SharedString::from(format!("track-tools-{tab_id}")),
                tools_label,
            )
            .variant(MonoButtonVariant::Secondary)
            .size(ControlSize::Compact)
            .build(&theme, cx)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _window, _cx| {
                if can_add_custom_field {
                    let pane_add = pane_tools.clone();
                    menu = menu.item(
                        MonoPopupMenuItem::new(
                            format!("track-tools-add-custom-{tab_id_tools}"),
                            add_custom_label.clone(),
                            theme,
                        )
                        .icon(IconName::Plus)
                        .on_click(move |_, window, cx| {
                            pane_add.update(cx, |this, cx| {
                                this.new_key_input.update(cx, |input, cx| {
                                    input.focus(window, cx);
                                });
                            });
                        }),
                    );
                }
                let pane_r = pane_tools.clone();
                menu = menu.item(
                    MonoPopupMenuItem::new(
                        format!("track-tools-reset-{tab_id_tools}"),
                        reset_label.clone(),
                        theme,
                    )
                    .icon(IconName::RotateCcw)
                    .disabled(!dirty || saving)
                    .on_click(move |_, _, cx| {
                        pane_r.update(cx, |this, cx| this.reset_fields(cx));
                    }),
                );
                if can_undo {
                    let pane_u = pane_tools.clone();
                    menu = menu.item(
                        MonoPopupMenuItem::new(
                            format!("track-tools-undo-{tab_id_tools}"),
                            undo_label.clone(),
                            theme,
                        )
                        .icon(IconName::Undo2)
                        .disabled(!loaded || saving)
                        .on_click(move |_, _, cx| {
                            pane_u.update(cx, |this, cx| this.undo(cx));
                        }),
                    );
                }
                if is_single_track {
                    let pane_cp = pane_tools.clone();
                    menu = menu.separator().item(
                        MonoPopupMenuItem::new(
                            format!("track-tools-copy-path-{tab_id_tools}"),
                            copy_path_label.clone(),
                            theme,
                        )
                        .icon(IconName::Copy)
                        .on_click(move |_, _, cx| {
                            pane_cp.update(cx, |this, cx| this.copy_single_path(cx));
                        }),
                    );
                }
                menu
            });

            let mut pane_footer = PaneFooter::new(
                SharedString::from(format!("track-properties-footer-{tab_id}")),
                theme,
            )
            .leading(tools_btn);

            if can_undo {
                pane_footer = pane_footer.leading(
                    MonoButton::new(
                        SharedString::from(format!("track-undo-{tab_id}")),
                        self.host.t("inspector.batch.undo", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .icon(IconName::RotateCcw)
                    .build(&theme, cx)
                    .disabled(!loaded || saving)
                    .on_click(move |_, _, cx| {
                        pane_undo.update(cx, |this, cx| this.undo(cx));
                    }),
                );
            }

            pane_footer
                .leading(
                    MonoButton::new(
                        SharedString::from(format!("track-reset-{tab_id}")),
                        self.host.t("inspector.action.reset", cx),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(!dirty || saving)
                    .on_click(move |_, _, cx| {
                        pane_reset.update(cx, |this, cx| this.reset_fields(cx));
                    }),
                )
                .trailing(
                    MonoButton::new(
                        SharedString::from(format!("track-cancel-{tab_id}")),
                        self.host.t("properties.unified.action.cancel", cx),
                    )
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(saving)
                    .on_click(move |_, _, cx| {
                        pane_cancel.update(cx, |this, cx| this.cancel_and_close(cx));
                    }),
                )
                .trailing(
                    MonoButton::new(
                        SharedString::from(format!("track-save-{tab_id}")),
                        apply_label,
                    )
                    .variant(MonoButtonVariant::Secondary)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(!can_commit)
                    .on_click(move |_, _, cx| {
                        pane_apply.update(cx, |this, cx| this.save(cx));
                    }),
                )
                .trailing(
                    MonoButton::new(
                        SharedString::from(format!("track-ok-{tab_id}")),
                        self.host.t("properties.unified.action.ok", cx),
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .disabled(ok_disabled)
                    .on_click(move |_, _, cx| {
                        pane_ok.update(cx, |this, cx| this.save_and_close(cx));
                    }),
                )
        });

        let body: AnyElement = if self.track_ids.is_empty() {
            EmptyState::new(
                SharedString::from(format!("multi-empty-{tab_id}")),
                IconName::Disc3,
                self.host.t("properties.batch.emptySelection", cx),
                self.host.t("properties.batch.description", cx),
                theme,
            )
            .into_any_element()
        } else if self.loading && !loaded {
            div()
                .id(SharedString::from(format!("track-loading-{tab_id}")))
                .test_support()
                .child(observed_text(self.host.t("inspector.state.loading", cx)))
                .into_any_element()
        } else if let Some(error) = self.error.clone() {
            let pane = cx.entity();
            div()
                .flex()
                .flex_col()
                .gap(metrics::SPACE_8)
                .child(AlertBanner::new(
                    SharedString::from(format!("track-error-{tab_id}")),
                    AlertTone::Err,
                    self.host.t("inspector.track.errorTitle", cx),
                    error,
                    theme,
                ))
                .child(
                    MonoButton::new(
                        SharedString::from(format!("track-retry-{tab_id}")),
                        self.host.t("inspector.action.retry", cx),
                    )
                    .size(ControlSize::Compact)
                    .icon(IconName::RefreshCw)
                    .build(&theme, cx)
                    .on_click(move |_, _, cx| {
                        pane.update(cx, |this, cx| {
                            this.load_key = None;
                            cx.notify();
                        });
                    }),
                )
                .into_any_element()
        } else if !loaded {
            EmptyState::new(
                SharedString::from(format!("track-missing-{tab_id}")),
                IconName::Disc3,
                self.host.t("inspector.track.missingTitle", cx),
                self.host.t("inspector.track.missingBody", cx),
                theme,
            )
            .into_any_element()
        } else {
            match sub {
                PropertiesSubTab::Metadata => {
                    self.render_metadata_tab(&tab_id, theme, width, window, cx)
                }
                PropertiesSubTab::FileDetails => {
                    self.render_file_details_tab(&tab_id, theme, width, cx)
                }
                PropertiesSubTab::Cover => self.render_cover_tab(&tab_id, theme, cx),
            }
        };

        let wrapped_body = div()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_8)
            .when_some(invalid, |col, key| {
                col.child(AlertBanner::new(
                    SharedString::from(format!("track-validation-{tab_id}")),
                    AlertTone::Err,
                    self.host.t("inspector.error.invalidArgument", cx),
                    key,
                    theme,
                ))
            })
            .when_some(
                self.draft.save_warning.clone().filter(|_| editing),
                |col, warning| {
                    col.child(AlertBanner::new(
                        SharedString::from(format!("track-save-warning-{tab_id}")),
                        AlertTone::Warn,
                        self.host.t("inspector.batch.unsaved", cx),
                        warning,
                        theme,
                    ))
                },
            )
            .child(body);

        let mut root = div()
            .id(SharedString::from(format!(
                "track-properties-pane-{tab_id}"
            )))
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .child(div().flex_1().min_h(px(0.)).w_full().child(pane_shell(
                SharedString::from(format!("track-properties-scroll-{tab_id}")),
                theme,
                leading,
                actions,
                wrapped_body,
                cx,
            )))
            .when_some(footer, |col, bar| col.child(bar));

        if let Some(modal) = self.render_field_inspect_modal(theme, cx) {
            root = root.child(modal);
        }

        root
    }
}
