#![forbid(unsafe_code)]
//! Built-in track properties viewer and editor.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::{TabRecord, canonical_tracks_run_id};
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, MenuContribution, MenuGroup,
    MenuItemAction, NativeMenuSlot, PluginCategory, PluginEntry, PluginHost, PluginModule,
    ReopenAction, SelectionScope, Shortcut, SimplePluginModule, SurfaceKind, encode_state,
    track_set_key,
};
use uuid::Uuid;

mod batch;
mod shared;
mod single;
mod state;
mod view_mode;

#[cfg(test)]
mod tests;

#[cfg(feature = "test-support")]
pub use batch::{BatchView, FieldMode, PREVIEW_DEBOUNCE, RuleDraft, rule_error};
#[cfg(feature = "test-support")]
pub use single::{SingleView, compute_fields_delta, write_exported_cover};
#[cfg(feature = "test-support")]
pub use state::{
    BatchSubTab, PROPERTIES_PLUGIN, PersistedTrackDraft, PropertiesMode, PropertiesTabState,
    SingleSubTab,
};
#[cfg(not(feature = "test-support"))]
use state::{PROPERTIES_PLUGIN, PropertiesMode, PropertiesTabState};

const DEFAULT_WIDTH: Pixels = px(680.);
const DEFAULT_HEIGHT: Pixels = px(560.);
const MIN_WIDTH: Pixels = px(440.);
const MIN_HEIGHT: Pixels = px(380.);

#[derive(Debug)]
struct PropertiesEntry {
    manifest: EntryManifest,
    // The plugin registry lives for one GPUI application session.
    writer: Uuid,
}

/// Create the built-in track properties plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    let manifest = EntryManifest {
        id: PROPERTIES_PLUGIN,
        module_id: PROPERTIES_PLUGIN,
        name_key: "properties.menu.view",
        icon: IconName::SlidersHorizontal,
        category: PluginCategory::Edit,
        selection: SelectionScope::SingleOrMulti,
        launcher: None,
        surface: SurfaceKind::ToolWindow {
            default_size: size(DEFAULT_WIDTH, DEFAULT_HEIGHT),
        },
        min_size: size(MIN_WIDTH, MIN_HEIGHT),
        menu_items: vec![
            MenuContribution {
                id: "view",
                group: MenuGroup::View,
                order: 20,
                label_key: |_| "properties.menu.view",
                enabled: |_| true,
                action: MenuItemAction::Command("view"),
            },
            MenuContribution {
                id: "edit",
                group: MenuGroup::Edit,
                order: 10,
                label_key: |_| "properties.menu.edit",
                enabled: |_| true,
                action: MenuItemAction::Command("edit"),
            },
        ],
        commands: vec![
            CommandContribution {
                id: "edit",
                label_key: "properties.command.edit",
                keywords: &["properties", "tags"],
                shortcuts: &[Shortcut {
                    mac: "cmd-e",
                    other: "ctrl-e",
                }],
                native_menu: Some(NativeMenuSlot::Edit),
                selection: SelectionScope::SingleOrMulti,
                hidden: false,
            },
            CommandContribution {
                id: "view",
                label_key: "properties.command.view",
                keywords: &[],
                shortcuts: &[],
                native_menu: None,
                selection: SelectionScope::SingleOrMulti,
                hidden: false,
            },
        ],
    };
    SimplePluginModule::new(
        PROPERTIES_PLUGIN,
        "properties.menu.view",
        vec![Rc::new(PropertiesEntry {
            manifest,
            writer: Uuid::new_v4(),
        })],
    )
}

impl PluginEntry for PropertiesEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.manifest
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        let state = host
            .services()
            .tab(&tab_id, cx)
            .as_ref()
            .and_then(PropertiesTabState::from_record)
            .unwrap_or_default();
        if state.track_ids.len() > 1 && state.single_track_id().is_none() {
            cx.new(|cx| batch::BatchView::new(host, tab_id, state, window, cx))
                .into()
        } else {
            cx.new(|cx| single::SingleView::new(host, tab_id, state, self.writer, window, cx))
                .into()
        }
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<LaunchPlan> {
        let mode = match command_id {
            "view" => PropertiesMode::View,
            "edit" => PropertiesMode::Edit,
            _ => return None,
        };
        let run_id = canonical_tracks_run_id(&invocation.track_ids)?;
        let mut seen = HashSet::new();
        let track_ids: Vec<_> = invocation
            .track_ids
            .into_iter()
            .filter(|&id| id > 0 && seen.insert(id))
            .collect();
        if track_ids.is_empty() {
            return None;
        }
        let services = host.services();
        let title = if let [id] = track_ids.as_slice() {
            services.cached_track_title(*id, cx)
        } else {
            Some(host.t("properties.batch.title", cx))
        };
        let state = encode_state(&PropertiesTabState {
            worklist_id: invocation
                .worklist_id
                .filter(|&id| id > 0)
                .or_else(|| services.active_worklist_id(cx)),
            track_ids,
            mode,
            ..PropertiesTabState::default()
        });
        Some(LaunchPlan {
            run_id,
            state,
            title,
        })
    }

    fn on_reopen(
        &self,
        existing: &TabRecord,
        command_id: Option<&str>,
        _invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        let mode = match command_id {
            Some("view") => PropertiesMode::View,
            Some("edit") => PropertiesMode::Edit,
            _ => return ReopenAction::Focus,
        };
        if let Some(mut tab) = PropertiesTabState::from_record(existing)
            && tab.mode != mode
        {
            let key = track_set_key(&tab.track_ids);
            let pending = mode == PropertiesMode::View
                && if tab.single_track_id().is_some() {
                    self.has_unsaved_changes(existing, cx)
                        || single::SingleView::write_pending(host, &existing.id, cx)
                } else {
                    batch::BatchView::has_live_edits(host, &existing.id, &key, cx)
                };
            if !pending {
                tab.mode = mode;
                host.services()
                    .set_tab_state(&existing.id, encode_state(&tab), cx);
            }
        }
        ReopenAction::Focus
    }

    fn has_unsaved_changes(&self, tab: &TabRecord, cx: &App) -> bool {
        // Single-track edits are written through to the record; batch forms live only in
        // their tab store. The host asks on render paths, so a record is decoded only when it
        // carries a draft: batch records can hold thousands of ids.
        batch::BatchView::has_pending_edits(tab, cx)
            || (tab.state.get("draft").is_some_and(|draft| !draft.is_null())
                && PropertiesTabState::from_record(tab).is_some_and(|state| {
                    state.bound_draft().is_some_and(|draft| draft.has_edits())
                }))
    }

    fn reconcile_replaced_tab(
        &self,
        previous: Option<&TabRecord>,
        incoming: &mut TabRecord,
        cx: &mut App,
    ) -> bool {
        if previous == Some(&*incoming) {
            return false;
        }
        if let Some(prev) = previous
            && self.tab_subject_changed(prev, incoming)
        {
            single::SingleView::forget_loaded_draft(&incoming.id, cx);
            return false;
        }
        let Some(mut next) = PropertiesTabState::from_record(incoming) else {
            return false;
        };
        let previous = previous.and_then(PropertiesTabState::from_record);
        let live = previous.as_ref().and_then(PropertiesTabState::bound_draft);
        let local = live.and_then(|draft| draft.owned_by(self.writer));
        let incoming_local = next
            .bound_draft()
            .and_then(|draft| draft.owned_by(self.writer));
        let changed = if let Some(local) = local.filter(|local| Some(*local) != incoming_local) {
            let incoming_local = incoming_local.cloned();
            next.replace_draft_version(incoming_local.as_ref(), Some(local.clone()))
        } else {
            false
        };
        if changed {
            incoming.state = encode_state(&next);
        }
        if previous
            .as_ref()
            .and_then(|tab| tab.selected_version(self.writer))
            != next.selected_version(self.writer)
        {
            single::SingleView::forget_loaded_draft(&incoming.id, cx);
        }
        changed
    }
}
