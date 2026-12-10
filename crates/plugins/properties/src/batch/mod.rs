//! Batch tag, cover, and rule editor with a live diff preview.

mod apply;
mod form_view;
mod inputs;
mod preview_view;
mod rules;
mod rules_view;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use super::state::{BatchSubTab, PropertiesMode, PropertiesTabState};
use crate::shared::{cover_art, encode_cover, read_cover_file, spawn_write};
#[cfg(feature = "test-support")]
pub use apply::PREVIEW_DEBOUNCE;
use form_view::{shared_text, summary_key, toggle_line};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, LogicalStyledExt, TestSupportExt};
use gpui_kit::component::Icon;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, ExternalPaths, Image, ImageFormat, IntoElement, ObjectFit, ParentElement,
    Render, Role, ScrollStrategy, SharedString, Styled, Subscription, Task,
    UniformListScrollHandle, Window, div, img, px,
};
use inputs::{PreviewInputs, detail_ids};
use rules::parse_auto;
#[cfg(feature = "test-support")]
pub use rules::rule_error;
#[cfg(not(feature = "test-support"))]
use rules::rule_error;
use rv_core::{
    BatchEditPreview, BatchEditRequest, BatchEditWarningKind, BatchRule, CaseMode, CoverEdit,
    FieldAction, I64Map, SelectionCoverKind, SelectionSharedField, SelectionSummary, TrackDetail,
    TrackIdsParams, UndoBatchParams,
};
use rv_core::{TabRecord, js_trim};
use rv_plugin_api::pane::{
    dock_segmented_tabs, empty_mark, fresh_input, grid_cell, observed_text, pane_shell,
    preview_table, sync_input, watch_input,
};
use rv_plugin_api::tab_store::{TabStore, existing_tab_store, tab_store};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{HostEvent, PluginHost, track_set_key};
use rv_ui_kit::components::MonoCheckbox;
use rv_ui_kit::components::badges::{AlertBanner, AlertTone, BadgeVariant, StatusBadge};
use rv_ui_kit::components::empty_state::EmptyState;
use rv_ui_kit::components::{MonoButton, MonoButtonSize, MonoButtonVariant, ToastTone};
use rv_ui_kit::format::format_duration;
use rv_ui_kit::theme::tabular_font_features;

const BATCH_FIELDS: &[(&str, &str, &str)] = &[
    ("TITLE", "title", "library.columns.title"),
    ("ARTIST", "artist", "library.columns.artist"),
    ("ALBUM", "album", "library.columns.album"),
    ("ALBUMARTIST", "albumArtist", "library.columns.albumArtist"),
    ("GENRE", "genre", "library.columns.genre"),
    ("DATE", "year", "library.columns.year"),
    ("COMMENT", "comment", "properties.batch.field.comment"),
];

const FILENAME_TOKENS: &[&str] = &[
    "%track%", "%artist%", "%title%", "%album%", "%disc%", "%year%",
];

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldMode {
    Keep,
    Set,
    Clear,
}

#[cfg_attr(
    not(feature = "test-support"),
    expect(unreachable_pub, reason = "Used by plugin integration tests")
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleDraft {
    Auto {
        start: String,
        pad: String,
        write_total: bool,
        reset_per_disc: bool,
    },
    Find {
        fields: Vec<String>,
        pattern: String,
        replacement: String,
        regex: bool,
        case_sensitive: bool,
    },
    Clean {
        fields: Vec<String>,
        trim: bool,
        collapse: bool,
        case_mode: CaseMode,
    },
    Extract {
        pattern: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RuleEntry {
    enabled: bool,
    uid: u64,
    draft: RuleDraft,
}

#[derive(Default)]
struct BatchHistory {
    batch_id: Option<i64>,
    applying: bool,
    undoing: bool,
    draft: BatchDraft,
}

#[derive(Clone, PartialEq, Eq)]
struct BatchDraft {
    subject: Rc<[i64]>,
    modes: BTreeMap<String, FieldMode>,
    values: BTreeMap<String, String>,
    rules: [RuleEntry; 4],
    cover_edit: Rc<CoverEdit>,
    cover_preview: Option<(PathBuf, Arc<Image>)>,
    cover_path_text: String,
    only_changed: bool,
}

impl Default for BatchDraft {
    fn default() -> Self {
        Self {
            subject: Rc::default(),
            modes: BATCH_FIELDS
                .iter()
                .map(|(key, _, _)| ((*key).into(), FieldMode::Keep))
                .collect(),
            values: BTreeMap::new(),
            rules: fixed_rules(),
            cover_edit: Rc::new(CoverEdit::Keep),
            cover_preview: None,
            cover_path_text: String::new(),
            only_changed: true,
        }
    }
}

impl BatchDraft {
    fn set_cover(&mut self, edit: CoverEdit) {
        self.cover_edit = Rc::new(edit);
        self.cover_preview = None;
    }

    fn has_pending(&self) -> bool {
        self.modes.values().any(|mode| *mode != FieldMode::Keep)
            || !matches!(self.cover_edit.as_ref(), CoverEdit::Keep)
            || self.rules.iter().any(|rule| rule.enabled)
    }

    fn clear_submitted(&mut self, submitted: BatchDraft) {
        for (key, mode) in &mut self.modes {
            if Some(&*mode) == submitted.modes.get(key)
                && self.values.get(key) == submitted.values.get(key)
            {
                *mode = FieldMode::Keep;
                self.values.remove(key);
            }
        }
        for (rule, previous) in self.rules.iter_mut().zip(submitted.rules) {
            if *rule == previous {
                rule.enabled = false;
            }
        }
        if self.cover_edit == submitted.cover_edit && self.cover_preview == submitted.cover_preview
        {
            self.set_cover(CoverEdit::Keep);
        }
        if self.cover_path_text == submitted.cover_path_text {
            self.cover_path_text.clear();
        }
        if self.only_changed == submitted.only_changed {
            self.only_changed = true;
        }
    }
}

fn fixed_rules() -> [RuleEntry; 4] {
    [
        RuleDraft::Auto {
            start: "1".into(),
            pad: "2".into(),
            write_total: false,
            reset_per_disc: false,
        },
        RuleDraft::Find {
            fields: vec!["TITLE".into()],
            pattern: String::new(),
            replacement: String::new(),
            regex: false,
            case_sensitive: false,
        },
        RuleDraft::Clean {
            fields: vec!["TITLE".into()],
            trim: true,
            collapse: true,
            case_mode: CaseMode::None,
        },
        RuleDraft::Extract {
            pattern: "%track% - %artist% - %title%".into(),
        },
    ]
    .map(|draft| RuleEntry {
        uid: draft.uid(),
        draft,
        enabled: false,
    })
}

/// Batch properties pane for the tracks bound to one dock tab.
#[cfg_attr(
    not(feature = "test-support"),
    expect(
        unreachable_pub,
        reason = "The view is exported for plugin integration tests"
    )
)]
pub struct BatchView {
    host: PluginHost,
    tab_id: SharedString,
    mode: PropertiesMode,
    active_sub_tab: BatchSubTab,
    worklist_id: Option<i64>,
    library_revision: u64,
    draft: BatchDraft,
    inputs: BTreeMap<String, Entity<InputState>>,
    placeholders: BTreeMap<String, String>,
    cover_path: Entity<InputState>,
    rule_inputs: BTreeMap<String, (Entity<InputState>, Subscription)>,
    history: Entity<TabStore<BatchHistory>>,
    summary: Option<SelectionSummary>,
    /// Details of at most [`inputs::DETAIL_LOAD_LIMIT`] tracks, by id.
    tracks: I64Map<TrackDetail>,
    track_ids: Arc<[i64]>,
    preview: Option<BatchEditPreview>,
    filtered_preview: Vec<usize>,
    preview_scroll: UniformListScrollHandle,
    preview_error: Option<String>,
    preview_loading: bool,
    preview_key: Option<PreviewInputs>,
    preview_gen: u64,
    /// Starts the next preview once input changes pause; replacing it restarts the wait.
    preview_debounce: Option<Task<()>>,
    /// The preview request in flight. Replacing or dropping it aborts the request, which
    /// cancels its rule evaluation.
    preview_request: Option<apply::PreviewRequest>,
    #[cfg(feature = "test-support")]
    preview_delay: std::time::Duration,
    #[cfg(feature = "test-support")]
    previews_started: usize,
    load_key: Option<u64>,
    load_gen: u64,
    subs: Vec<Subscription>,
}

impl std::fmt::Debug for BatchView {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("BatchView").finish_non_exhaustive()
    }
}

impl BatchView {
    pub(crate) fn new(
        host: PluginHost,
        tab_id: SharedString,
        tab: PropertiesTabState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let history = tab_store::<BatchHistory>(&host, cx);
        let subject = Rc::from(track_set_key(&tab.track_ids));
        let draft = history
            .read(cx)
            .entries
            .get(&tab_id)
            .filter(|entry| entry.draft.subject == subject)
            .map(|entry| entry.draft.clone())
            .unwrap_or_else(|| BatchDraft {
                subject,
                ..BatchDraft::default()
            });
        let services = host.services();
        let events = services.events(cx);
        let mut pane = Self {
            host: host.clone(),
            tab_id,
            mode: tab.mode,
            active_sub_tab: tab.batch_sub_tab,
            worklist_id: tab.worklist_id,
            library_revision: 0,
            inputs: BTreeMap::new(),
            draft,
            placeholders: BTreeMap::new(),
            cover_path: cx.new(|cx| fresh_input("", window, cx)),
            rule_inputs: BTreeMap::new(),
            history: history.clone(),
            summary: None,
            tracks: I64Map::default(),
            track_ids: tab.track_ids.into(),
            preview: None,
            filtered_preview: Vec::new(),
            preview_scroll: UniformListScrollHandle::new(),
            preview_error: None,
            preview_loading: false,
            preview_key: None,
            preview_gen: 0,
            preview_debounce: None,
            preview_request: None,
            // Tests opt in to the virtual clock debounce when testing request timing.
            #[cfg(feature = "test-support")]
            preview_delay: std::time::Duration::ZERO,
            #[cfg(feature = "test-support")]
            previews_started: 0,
            load_key: None,
            load_gen: 0,
            subs: Vec::new(),
        };
        pane.subs
            .push(cx.subscribe(&events, |pane, _, event, cx| match event {
                HostEvent::LibraryChanged { revision } => {
                    pane.library_revision = *revision;
                    pane.load_gen = pane.load_gen.wrapping_add(1);
                    pane.cancel_preview();
                    cx.notify();
                }
                HostEvent::CoversChanged => cx.notify(),
                HostEvent::TabStateChanged { tab_id } if tab_id == &pane.tab_id => {
                    if let Some(tab) = pane.tab_state(cx) {
                        pane.mode = tab.mode;
                        pane.active_sub_tab = tab.batch_sub_tab;
                        let order_changed = pane.track_ids.as_ref() != tab.track_ids.as_slice();
                        if order_changed {
                            pane.track_ids = tab.track_ids.into();
                        }
                        let selection_changed =
                            order_changed || pane.worklist_id != tab.worklist_id;
                        if selection_changed {
                            pane.worklist_id = tab.worklist_id;
                            pane.load_key = None;
                            pane.load_gen = pane.load_gen.wrapping_add(1);
                        }
                        if selection_changed || pane.mode == PropertiesMode::View {
                            pane.cancel_preview();
                        }
                        cx.notify();
                    }
                }
                _ => {}
            }));
        pane.subs.push(cx.observe(&history, |pane, _, cx| {
            if let Some(entry) = pane.batch_history(cx)
                && entry.draft != pane.draft
            {
                let filter_changed = entry.draft.only_changed != pane.draft.only_changed;
                pane.draft = entry.draft.clone();
                pane.preview_key = None;
                if filter_changed {
                    pane.rebuild_filtered_preview();
                }
            }
            cx.notify();
        }));
        for (key, _, _) in BATCH_FIELDS {
            let input = cx.new(|cx| fresh_input("", window, cx));
            let owned = (*key).to_owned();
            let sub = watch_input(&input, &host, cx, move |this, cx| {
                if let Some(input) = this.inputs.get(&owned) {
                    let value = input.read(cx).value().to_string();
                    this.set_field_text(&owned, value, cx);
                }
            });
            pane.inputs.insert((*key).to_owned(), input);
            pane.subs.push(sub);
        }
        pane.subs
            .push(watch_input(&pane.cover_path, &host, cx, |this, cx| {
                let value = this.cover_path.read(cx).value().to_string();
                if this.mode == PropertiesMode::Edit && this.draft.cover_path_text != value {
                    this.draft.cover_path_text = value;
                    this.note_edit(cx);
                }
            }));
        pane
    }

    fn tab_state(&self, cx: &App) -> Option<PropertiesTabState> {
        PropertiesTabState::from_record(&self.host.services().tab(&self.tab_id, cx)?)
    }

    fn set_sub_tab(&mut self, sub: BatchSubTab, cx: &mut Context<Self>) {
        self.active_sub_tab = sub;
        if let Some(mut tab) = self.tab_state(cx)
            && tab.batch_sub_tab != sub
        {
            tab.batch_sub_tab = sub;
            self.host.set_state(&tab, cx);
        }
        cx.notify();
    }

    pub(crate) fn has_live_edits(
        host: &PluginHost,
        tab_id: &str,
        subject: &[i64],
        cx: &mut App,
    ) -> bool {
        tab_store::<BatchHistory>(host, cx)
            .read(cx)
            .entries
            .get(tab_id)
            .is_some_and(|entry| {
                entry.draft.subject.as_ref() == subject
                    && (entry.applying || entry.undoing || entry.draft.has_pending())
            })
    }

    #[cfg(test)]
    pub(crate) fn insert_pending_draft_for_test(
        host: &PluginHost,
        tab_id: &str,
        subject: &[i64],
        cx: &mut App,
    ) {
        let history = tab_store::<BatchHistory>(host, cx);
        history.update(cx, |store, cx| {
            let mut draft = BatchDraft {
                subject: Rc::from(track_set_key(subject)),
                ..BatchDraft::default()
            };
            draft.modes.insert("TITLE".to_owned(), FieldMode::Set);
            draft
                .values
                .insert("TITLE".to_owned(), "Updated".to_owned());
            store.entries.insert(
                SharedString::from(tab_id.to_owned()),
                BatchHistory {
                    draft,
                    ..BatchHistory::default()
                },
            );
            cx.notify();
        });
    }

    /// Whether the stored form for this tab's current selection has anything to apply.
    pub(crate) fn has_pending_edits(tab: &TabRecord, cx: &App) -> bool {
        existing_tab_store::<BatchHistory>(cx)
            .and_then(|history| {
                let entry = history.read(cx).entries.get(tab.id.as_str())?;
                entry
                    .draft
                    .has_pending()
                    .then(|| entry.draft.subject.clone())
            })
            .is_some_and(|subject| {
                PropertiesTabState::from_record(tab).is_some_and(|state| {
                    state.single_track_id().is_none()
                        && track_set_key(&state.track_ids)[..] == subject[..]
                })
            })
    }

    fn batch_history<'a>(&self, cx: &'a App) -> Option<&'a BatchHistory> {
        self.history
            .read(cx)
            .entries
            .get(&self.tab_id)
            .filter(|entry| entry.draft.subject == self.draft.subject)
    }

    fn persist_draft(&self, cx: &mut Context<Self>) {
        if self.host.services().tab(&self.tab_id, cx).is_none() {
            return;
        }
        self.history.update(cx, |store, cx| {
            store.entries.entry(self.tab_id.clone()).or_default().draft = self.draft.clone();
            cx.notify();
        });
    }

    fn note_edit(&mut self, cx: &mut Context<Self>) {
        self.persist_draft(cx);
        self.preview_key = None;
        self.host.services().drafts_changed(cx);
        cx.notify();
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn set_mode(&mut self, key: &str, mode: FieldMode, cx: &mut Context<Self>) {
        if self.mode != PropertiesMode::Edit {
            return;
        }
        self.draft.modes.insert(key.to_owned(), mode);
        self.note_edit(cx);
    }

    #[cfg_attr(
        not(feature = "test-support"),
        expect(unreachable_pub, reason = "Used by plugin integration tests")
    )]
    pub fn set_field_text(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        if self.mode != PropertiesMode::Edit {
            return;
        }
        if self.draft.values.get(key) == Some(&value)
            && self.draft.modes.get(key) == Some(&FieldMode::Set)
        {
            return;
        }
        self.draft.values.insert(key.to_owned(), value);
        self.draft.modes.insert(key.to_owned(), FieldMode::Set);
        self.note_edit(cx);
    }

    pub(super) fn set_preview(&mut self, preview: Option<BatchEditPreview>) {
        self.preview = preview;
        self.rebuild_filtered_preview();
    }

    pub(super) fn rebuild_filtered_preview(&mut self) {
        let only = self.draft.only_changed;
        self.filtered_preview = self.preview.as_ref().map_or_else(Vec::new, |preview| {
            preview
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| !only || !item.diffs.is_empty() || item.cover_changed)
                .map(|(index, _)| index)
                .collect()
        });
        self.preview_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn reset_form(&mut self, cx: &mut Context<Self>) {
        self.draft.values.clear();
        self.draft
            .modes
            .values_mut()
            .for_each(|mode| *mode = FieldMode::Keep);
        self.draft.set_cover(CoverEdit::Keep);
        self.draft.cover_path_text.clear();
        for rule in &mut self.draft.rules {
            rule.enabled = false;
        }
        self.rule_inputs.clear();
        self.draft.only_changed = true;
        self.set_preview(None);
        self.preview_error = None;
        self.note_edit(cx);
    }
}

impl Render for BatchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_loaded(cx);
        let editing = self.mode == PropertiesMode::Edit;
        if editing {
            self.ensure_preview(cx);
            self.sync_visible(window, cx);
        }
        let ids = &self.track_ids;
        let tab_id = self.tab_id.clone();
        let theme = self.host.services().theme(cx);
        let width = self
            .host
            .services()
            .pane_size(&tab_id, window, cx)
            .width
            .as_f32();
        let count_label = if ids.len() == 1 {
            self.host.t("properties.batch.selectionCountOne", cx)
        } else {
            self.host.t_args(
                "properties.batch.selectionCount",
                &[("count", &ids.len().to_string())],
                cx,
            )
        };
        let sub = self.active_sub_tab;
        let validation = editing.then(|| self.validation_error(cx)).flatten();
        let pending = self.draft.has_pending();
        let applying = self
            .batch_history(cx)
            .is_some_and(|history| history.applying);
        let undoing = self
            .batch_history(cx)
            .is_some_and(|history| history.undoing);
        let can_undo = self
            .batch_history(cx)
            .is_some_and(|history| history.batch_id.is_some());
        let apply_label = if applying {
            self.host.t("properties.batch.applying", cx)
        } else if ids.len() == 1 {
            self.host.t("properties.batch.applyOne", cx)
        } else {
            self.host.t_args(
                "properties.batch.apply",
                &[("count", &ids.len().to_string())],
                cx,
            )
        };
        let duration = self
            .summary
            .as_ref()
            .map(|summary| format_duration(summary.total_duration_ms))
            .unwrap_or_else(|| format_duration(0));
        let formats = self
            .summary
            .as_ref()
            .map(|summary| {
                summary
                    .by_container
                    .iter()
                    .map(|(container, count)| format!("{container} {count}"))
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .unwrap_or_default();
        let leading = div()
            .flex_row_dir(cx)
            .items_center()
            .gap_2()
            .font_features(tabular_font_features())
            .child(count_label)
            .child(duration)
            .child(formats);
        let pane = cx.entity();
        let reset_pane = pane.clone();
        let undo_pane = pane.clone();
        let actions = div()
            .flex_row_dir(cx)
            .flex_wrap()
            .gap_1()
            .when(editing, |actions| {
                actions
                    .when(can_undo, |this| {
                        this.child(
                            MonoButton::new(
                                SharedString::from(format!("multi-undo-{tab_id}")),
                                self.host.t("properties.batch.undo", cx),
                            )
                            .size(MonoButtonSize::Xs)
                            .build(&theme, cx)
                            .icon(Icon::new(IconName::RotateCcw))
                            .disabled(applying || undoing)
                            .on_click(move |_event, _window, cx| {
                                undo_pane.update(cx, |this, cx| this.undo(cx));
                            }),
                        )
                    })
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("multi-reset-{tab_id}")),
                            self.host.t("properties.batch.reset", cx),
                        )
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .disabled(applying)
                        .on_click(move |_event, _window, cx| {
                            reset_pane.update(cx, |this, cx| this.reset_form(cx));
                        }),
                    )
                    .child(
                        MonoButton::new(
                            SharedString::from(format!("multi-apply-{tab_id}")),
                            apply_label,
                        )
                        .variant(MonoButtonVariant::Primary)
                        .size(MonoButtonSize::Xs)
                        .build(&theme, cx)
                        .disabled(
                            !pending
                                || validation.is_some()
                                || applying
                                || undoing
                                || ids.is_empty()
                                || self.preview_loading
                                || self.preview.is_none()
                                || self.preview_error.is_some()
                                || self.worklist_id.is_none(),
                        )
                        .on_click(move |_event, _window, cx| {
                            pane.update(cx, |this, cx| this.apply_edits(cx));
                        }),
                    )
            });
        let body = if ids.is_empty() {
            EmptyState::new(
                SharedString::from(format!("multi-empty-{tab_id}")),
                IconName::Disc3,
                self.host.t("properties.batch.emptySelection", cx),
                self.host.t("properties.batch.description", cx),
                theme,
            )
            .into_any_element()
        } else {
            self.render_body(&tab_id, sub, theme, validation, width, cx)
        };
        pane_shell(
            SharedString::from(format!("multi-properties-scroll-{tab_id}")),
            theme,
            leading,
            actions,
            body,
            cx,
        )
        .id(SharedString::from(format!(
            "multi-properties-pane-{tab_id}"
        )))
        .test_support()
    }
}
