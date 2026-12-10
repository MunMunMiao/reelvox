//! Single-track tag, cover, and technical inspector.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::state::{PropertiesMode, PropertiesTabState, SingleSubTab, TrackDraftVersion};
use crate::shared::{cover_art, encode_cover, read_cover_file, spawn_write};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, LogicalStyledExt, TestSupportExt};
use gpui_kit::component::Icon;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Window, div,
};
use rv_core::js_trim;
use rv_core::{
    CoverEdit, EditSource, FieldAction, SetCoverInput, TrackDetail, TrackIdParams, TrackIdsParams,
    UndoBatchParams, UpdateTagsInput,
};
use rv_plugin_api::pane::{
    dock_segmented_tabs, form_grid_cols, fresh_input, grid_cell, observed_text, pane_shell,
    sync_input, watch_input,
};
use rv_plugin_api::tab_store::{TabStore, existing_tab_store, tab_store};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost};
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::empty_state::EmptyState;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::format::{format_bytes, format_duration};
use uuid::Uuid;

/// Label column of the single-track properties forms (common and all-tags views).
pub(super) const FIELD_LABEL_W: gpui_kit::Rems = gpui_kit::rems(112. / rv_core::REM_BASE_PX);

mod common_view;
mod editing;
mod fields;
mod file_view;
mod loading;
mod save;
mod tags_view;
#[cfg(feature = "test-support")]
pub use fields::{compute_fields_delta, write_exported_cover};
#[cfg(not(feature = "test-support"))]
pub(super) use fields::{compute_fields_delta, write_exported_cover};
use fields::{fields_from_detail, raw_texts_from_tags, split_raw_values};

const STANDARD_KEYS: &[&str] = &[
    "TITLE",
    "ARTIST",
    "ALBUM",
    "ALBUMARTIST",
    "TRACKNUMBER",
    "TRACKTOTAL",
    "DISCNUMBER",
    "DISCTOTAL",
    "DATE",
    "GENRE",
    "COMPOSER",
    "LYRICIST",
    "BPM",
    "COMMENT",
];

const CUE_KEYS: &[&str] = &["TITLE", "ARTIST", "ALBUM", "ALBUMARTIST", "GENRE", "DATE"];

#[derive(Clone, Default, PartialEq, Eq)]
enum TrackCoverDraft {
    #[default]
    Keep,
    Clear,
    Replace {
        path: PathBuf,
        mime: &'static str,
        bytes: Rc<[u8]>,
    },
}

#[derive(Clone, Default, PartialEq, Eq)]
struct TrackDraft {
    detail: Option<Rc<TrackDetail>>,
    baseline_fields: BTreeMap<String, String>,
    baseline_tags: BTreeMap<String, Vec<String>>,
    fields: BTreeMap<String, String>,
    raw_tags: BTreeMap<String, Vec<String>>,
    raw_texts: BTreeMap<String, String>,
    new_key_text: String,
    new_value_text: String,
    cover_edit: TrackCoverDraft,
    cover_path_text: String,
    show_cover_path: bool,
    active_sub_tab: SingleSubTab,
    save_warning: Option<String>,
    saving: bool,
}

impl TrackDraft {
    fn set_canonical(&mut self, key: &str, value: String) {
        let values = if self.baseline_fields.get(key) == Some(&value) {
            self.baseline_tags.get(key).cloned()
        } else {
            Some(vec![value.clone()])
        };
        self.fields.insert(key.to_owned(), value);
        if let Some(values) = values {
            self.raw_texts.insert(key.to_owned(), values.join("; "));
            self.raw_tags.insert(key.to_owned(), values);
        } else {
            self.raw_texts.remove(key);
            self.raw_tags.remove(key);
        }
    }

    /// Drop the loaded tags and edits, keeping the pane's scratch inputs, so the next load
    /// starts from the tab record.
    fn unload(&mut self) {
        *self = Self {
            new_key_text: std::mem::take(&mut self.new_key_text),
            new_value_text: std::mem::take(&mut self.new_value_text),
            cover_path_text: std::mem::take(&mut self.cover_path_text),
            show_cover_path: self.show_cover_path,
            active_sub_tab: self.active_sub_tab,
            saving: self.saving,
            ..Self::default()
        };
    }

    fn restore_baseline(&mut self) {
        self.fields = self.baseline_fields.clone();
        self.raw_tags = self.baseline_tags.clone();
        self.raw_texts = raw_texts_from_tags(&self.baseline_tags);
        self.cover_edit = TrackCoverDraft::Keep;
        self.cover_path_text.clear();
        self.save_warning = None;
    }
}

/// Single-track properties pane.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "The view is exported for plugin integration tests"
    )
)]
pub struct SingleView {
    host: PluginHost,
    tab_id: SharedString,
    track_id: Option<i64>,
    writer: Uuid,
    mode: PropertiesMode,
    library_revision: u64,
    focus: FocusHandle,
    draft: TrackDraft,
    drafts: Entity<TabStore<TrackDraft>>,
    inputs: BTreeMap<String, Entity<InputState>>,
    raw_inputs: BTreeMap<String, (Entity<InputState>, Subscription)>,
    new_key: Entity<InputState>,
    new_value: Entity<InputState>,
    sync_custom_inputs: bool,
    cover_path: Entity<InputState>,
    subs: Vec<Subscription>,
    loading: bool,
    error: Option<String>,
    load_key: Option<u64>,
    load_gen: u64,
}

impl std::fmt::Debug for SingleView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SingleView").finish_non_exhaustive()
    }
}

impl SingleView {
    pub(crate) fn new(
        host: PluginHost,
        tab_id: SharedString,
        tab_state: PropertiesTabState,
        writer: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let drafts = tab_store::<TrackDraft>(&host, cx);
        let track_id = tab_state.single_track_id();
        let draft = drafts
            .read(cx)
            .entries
            .get(&tab_id)
            .cloned()
            .unwrap_or_else(|| TrackDraft {
                active_sub_tab: tab_state.single_sub_tab,
                ..TrackDraft::default()
            });
        let events = host.services().events(cx);
        let mut pane = Self {
            host: host.clone(),
            tab_id,
            track_id,
            writer,
            mode: tab_state.mode,
            library_revision: 0,
            draft,
            drafts: drafts.clone(),
            focus: cx.focus_handle(),
            inputs: BTreeMap::new(),
            raw_inputs: BTreeMap::new(),
            new_key: cx.new(|cx| fresh_input("", window, cx)),
            new_value: cx.new(|cx| fresh_input("", window, cx)),
            sync_custom_inputs: true,
            cover_path: cx
                .new(|cx| fresh_input(host.t("inspector.cover.pathPlaceholder", cx), window, cx)),
            subs: Vec::new(),
            loading: false,
            error: None,
            load_key: None,
            load_gen: 0,
        };
        pane.subs
            .push(cx.subscribe(&events, |pane, _, event, cx| match event {
                HostEvent::LibraryChanged { revision } => {
                    pane.library_revision = *revision;
                    pane.load_gen = pane.load_gen.wrapping_add(1);
                    cx.notify();
                }
                HostEvent::CoversChanged => cx.notify(),
                HostEvent::TabStateChanged { tab_id } if tab_id == &pane.tab_id => {
                    if let Some(tab) = pane.tab_state(cx) {
                        pane.mode = tab.mode;
                        pane.draft.active_sub_tab = tab.single_sub_tab;
                        cx.notify();
                    }
                }
                _ => {}
            }));
        pane.subs.push(cx.observe(&drafts, |pane, drafts, cx| {
            if let Some(draft) = drafts.read(cx).entries.get(&pane.tab_id)
                && draft != &pane.draft
            {
                if draft.detail.is_none() && pane.draft.detail.is_some() {
                    pane.load_key = None;
                    pane.load_gen = pane.load_gen.wrapping_add(1);
                }
                pane.sync_custom_inputs |= draft.new_key_text != pane.draft.new_key_text
                    || draft.new_value_text != pane.draft.new_value_text;
                pane.draft = draft.clone();
                cx.notify();
            }
        }));
        for key in STANDARD_KEYS {
            pane.install_standard(key, window, cx);
        }
        pane.subs
            .push(watch_input(&pane.new_key, &host, cx, |this, cx| {
                let value = this.new_key.read(cx).value().to_string();
                if this.draft.new_key_text != value {
                    this.draft.new_key_text = value;
                    this.persist_draft(cx);
                    cx.notify();
                }
            }));
        pane.subs
            .push(watch_input(&pane.new_value, &host, cx, |this, cx| {
                let value = this.new_value.read(cx).value().to_string();
                if this.draft.new_value_text != value {
                    this.draft.new_value_text = value;
                    this.persist_draft(cx);
                }
            }));
        pane.subs
            .push(watch_input(&pane.cover_path, &host, cx, |this, cx| {
                let value = this.cover_path.read(cx).value().to_string();
                this.set_cover_text(value, cx);
            }));
        save::register_shortcut(cx);
        pane
    }

    fn install_standard(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| fresh_input("", window, cx));
        let owned = key.to_owned();
        let sub = watch_input(&input, &self.host, cx, move |this, cx| {
            if let Some(input) = this.inputs.get(&owned) {
                let value = input.read(cx).value().to_string();
                this.set_field(&owned, value, cx);
            }
        });
        self.inputs.insert(key.to_owned(), input);
        self.subs.push(sub);
    }

    pub(crate) fn write_pending(host: &PluginHost, tab_id: &str, cx: &mut App) -> bool {
        tab_store::<TrackDraft>(host, cx)
            .read(cx)
            .entries
            .get(tab_id)
            .is_some_and(|draft| draft.saving)
    }

    #[cfg(test)]
    pub(crate) fn insert_saving_draft_for_test(host: &PluginHost, tab_id: &str, cx: &mut App) {
        let drafts = tab_store::<TrackDraft>(host, cx);
        drafts.update(cx, |store, cx| {
            store.entries.insert(
                SharedString::from(tab_id.to_owned()),
                TrackDraft {
                    saving: true,
                    ..TrackDraft::default()
                },
            );
            cx.notify();
        });
    }

    /// The record's draft was replaced from outside: the cached editor state is stale,
    /// whether or not a pane is mounted.
    pub(crate) fn forget_loaded_draft(tab_id: &str, cx: &mut App) {
        let Some(drafts) = existing_tab_store::<TrackDraft>(cx) else {
            return;
        };
        drafts.update(cx, |store, cx| {
            if let Some(draft) = store.entries.get_mut(tab_id) {
                draft.unload();
                cx.notify();
            }
        });
    }

    #[cfg(feature = "test-support")]
    pub fn save_pending(&self, cx: &App) -> bool {
        self.drafts
            .read(cx)
            .entries
            .get(&self.tab_id)
            .is_some_and(|draft| draft.saving)
    }

    fn persist_draft(&self, cx: &mut Context<Self>) {
        if self.host.services().tab(&self.tab_id, cx).is_none() {
            return;
        }
        let key = self.tab_id.clone();
        self.drafts.update(cx, |store, cx| {
            store.entries.insert(key, self.draft.clone());
            cx.notify();
        });
    }

    fn tab_state(&self, cx: &App) -> Option<PropertiesTabState> {
        PropertiesTabState::from_record(&self.host.services().tab(&self.tab_id, cx)?)
    }

    fn bound_detail(&self) -> Option<&TrackDetail> {
        self.draft.detail.as_deref()
    }

    fn can_edit(&self) -> bool {
        self.mode == PropertiesMode::Edit
            && !self.draft.saving
            && self.bound_detail().is_some()
            && !self.read_only()
    }
}

impl Render for SingleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_load(cx);
        let editing = self.mode == PropertiesMode::Edit;
        if editing && std::mem::take(&mut self.sync_custom_inputs) {
            sync_input(&self.new_key, &self.draft.new_key_text, window, cx);
            sync_input(&self.new_value, &self.draft.new_value_text, window, cx);
        }
        let loaded = self.bound_detail().is_some();
        if loaded && editing {
            self.sync_inputs(window, cx);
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
        let delta = self.fields_delta();
        let invalid = dirty.then(|| self.invalid_field(&delta)).flatten();
        let saving = self.draft.saving;
        let read_only = !loaded || self.read_only();
        let can_undo = self.host.services().last_edit_batch_id(cx).is_some();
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
        let t = |key: &str| self.host.t(key, cx);
        let common = t("inspector.tab.common");
        let all_tags = t("inspector.tab.allTags");
        let file = t("inspector.tab.file");
        let save_label = if saving {
            t("inspector.action.saving")
        } else {
            t("inspector.action.save")
        };
        let pane = cx.entity();
        let leading = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(dock_segmented_tabs(
                SharedString::from(format!("track-property-tabs-{tab_id}")),
                None,
                [
                    (
                        SharedString::from(format!("track-sub-common-{tab_id}")),
                        common,
                        SingleSubTab::Common,
                    ),
                    (
                        SharedString::from(format!("track-sub-all-tags-{tab_id}")),
                        all_tags,
                        SingleSubTab::AllTags,
                    ),
                    (
                        SharedString::from(format!("track-sub-file-{tab_id}")),
                        file,
                        SingleSubTab::File,
                    ),
                ],
                sub,
                theme,
                move |target, cx| pane.update(cx, |this, cx| this.set_sub_tab(target, cx)),
            ))
            .when(dirty, |this| {
                this.child(StatusBadge::new(
                    "properties-dirty-badge",
                    self.host.t(draft_status, cx),
                    BadgeVariant::Warn,
                    theme,
                ))
            });
        let actions = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .items_center()
            .gap_1()
            .when(editing && can_undo, |this| {
                let pane = cx.entity();
                this.child(
                    MonoButton::new(
                        SharedString::from(format!("track-undo-{tab_id}")),
                        self.host.t("inspector.batch.undo", cx),
                    )
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .icon(Icon::new(IconName::RotateCcw))
                    .disabled(!loaded || saving)
                    .on_click(move |_event, _window, cx| {
                        pane.update(cx, |this, cx| this.undo(cx));
                    }),
                )
            })
            .when(editing && sub != SingleSubTab::File, |this| {
                this.child({
                    let pane = cx.entity();
                    MonoButton::new(
                        SharedString::from(format!("track-reset-{tab_id}")),
                        self.host.t("inspector.action.reset", cx),
                    )
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .disabled(!dirty || saving)
                    .on_click(move |_event, _window, cx| {
                        pane.update(cx, |this, cx| this.reset_fields(cx));
                    })
                })
            })
            .when(editing && sub != SingleSubTab::File, |this| {
                this.child({
                    let pane = cx.entity();
                    MonoButton::new(
                        SharedString::from(format!("track-save-{tab_id}")),
                        save_label,
                    )
                    .variant(MonoButtonVariant::Primary)
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .disabled(!dirty || read_only || saving || invalid.is_some())
                    .on_click(move |_event, _window, cx| {
                        pane.update(cx, |this, cx| this.save(cx));
                    })
                })
            });
        let body = if self.loading && !loaded {
            div()
                .id(SharedString::from(format!("track-loading-{tab_id}")))
                .test_support()
                .child(self.host.t("inspector.state.loading", cx))
                .into_any_element()
        } else if let Some(error) = self.error.clone() {
            let pane = cx.entity();
            div()
                .flex()
                .flex_col()
                .gap_2()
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
                    .size(MonoButtonSize::Xs)
                    .build(&theme, cx)
                    .icon(Icon::new(IconName::RefreshCw))
                    .on_click(move |_event, _window, cx| {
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
            self.render_loaded(sub, &tab_id, theme, width, cx)
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(invalid, |body, key| {
                body.child(AlertBanner::new(
                    SharedString::from(format!("track-validation-{tab_id}")),
                    AlertTone::Err,
                    self.host.t("inspector.error.invalidArgument", cx),
                    key.to_owned(),
                    theme,
                ))
            })
            .when_some(
                self.draft.save_warning.clone().filter(|_| editing),
                |body, warning| {
                    body.child(AlertBanner::new(
                        SharedString::from(format!("track-save-warning-{tab_id}")),
                        AlertTone::Warn,
                        self.host.t("inspector.batch.unsaved", cx),
                        warning,
                        theme,
                    ))
                },
            )
            .child(body);
        pane_shell(
            SharedString::from(format!("track-properties-scroll-{tab_id}")),
            theme,
            leading,
            actions,
            body,
            cx,
        )
        .id(SharedString::from(format!(
            "track-properties-pane-{tab_id}"
        )))
        .test_support()
        .track_focus(&self.focus)
    }
}
