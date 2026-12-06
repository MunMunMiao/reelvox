#![forbid(unsafe_code)]
//! Built-in track properties viewer and editor.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, SharedString, Window};
use rv_core::{DockZoneId, TabRecord};
use rv_plugin_api::{
    CommandContribution, DEFAULT_MIN_SIZE, Invocation, MenuContribution, MenuGroup, MenuItemAction,
    NativeMenuSlot, NewTab, Plugin, PluginCategory, PluginHost, PluginManifest, Shortcut,
    encode_state, track_set_key,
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

struct Properties {
    manifest: PluginManifest,
    // The plugin registry lives for one GPUI application session.
    writer: Uuid,
}

pub fn plugin() -> Rc<dyn Plugin> {
    let manifest = PluginManifest {
        id: PROPERTIES_PLUGIN,
        name_key: "properties.menu.view",
        icon: IconName::SlidersHorizontal,
        category: PluginCategory::Edit,
        new_tab_command: None,
        default_zone: DockZoneId::Bottom,
        min_size: DEFAULT_MIN_SIZE,
        menu_items: vec![
            MenuContribution {
                id: "view",
                group: MenuGroup::View,
                order: 10,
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
                needs_selection: true,
            },
            CommandContribution {
                id: "view",
                label_key: "properties.command.view",
                keywords: &[],
                shortcuts: &[],
                native_menu: None,
                needs_selection: true,
            },
        ],
        settings_pages: vec![],
    };
    Rc::new(Properties {
        manifest,
        writer: Uuid::new_v4(),
    })
}

impl Plugin for Properties {
    fn manifest(&self) -> &PluginManifest {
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

    fn tab_subject_changed(&self, previous: &TabRecord, current: &TabRecord) -> bool {
        let previous = PropertiesTabState::from_record(previous).unwrap_or_default();
        let current = PropertiesTabState::from_record(current).unwrap_or_default();
        previous.track_ids != current.track_ids
            && track_set_key(&previous.track_ids) != track_set_key(&current.track_ids)
    }

    fn run_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) {
        let mode = match command_id {
            "view" => PropertiesMode::View,
            "edit" => PropertiesMode::Edit,
            _ => return,
        };
        let mut seen = HashSet::new();
        let track_ids: Vec<_> = invocation
            .track_ids
            .into_iter()
            .filter(|&id| id > 0 && seen.insert(id))
            .collect();
        if track_ids.is_empty() {
            return;
        }
        let key = track_set_key(&track_ids);
        let services = host.services();
        if let Some(id) = host.find_tab::<PropertiesTabState>(PROPERTIES_PLUGIN, cx, |tab| {
            track_set_key(&tab.track_ids) == key
        }) {
            if let Some(record) = services.tab(&id, cx)
                && let Some(mut tab) = PropertiesTabState::from_record(&record)
                && tab.mode != mode
            {
                let pending = mode == PropertiesMode::View
                    && if track_ids.len() == 1 {
                        self.has_unsaved_changes(&record, cx)
                            || single::SingleView::write_pending(host, &id, cx)
                    } else {
                        batch::BatchView::has_live_edits(host, &id, &key, cx)
                    };
                if !pending {
                    tab.mode = mode;
                    services.set_tab_state(&id, encode_state(&tab), cx);
                }
            }
            services.focus_tab(&id, cx);
            return;
        }
        let title = if let [id] = track_ids.as_slice() {
            services.cached_track_title(*id, cx)
        } else {
            Some(host.t("properties.batch.title", cx))
        };
        services.open_tab(
            PROPERTIES_PLUGIN,
            NewTab {
                title,
                state: encode_state(&PropertiesTabState {
                    worklist_id: invocation
                        .worklist_id
                        .or_else(|| services.active_worklist_id(cx)),
                    track_ids,
                    mode,
                    ..PropertiesTabState::default()
                }),
                zone: None,
            },
            cx,
        );
    }
}
