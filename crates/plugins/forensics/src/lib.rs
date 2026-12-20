#![forbid(unsafe_code)]
//! Built-in audio forensics microscope and Bit-Monitor plugin (`forensics.inspector`).

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_core::dedup_ids;
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, PluginCategory, PluginEntry, PluginHost,
    PluginModule, ReopenAction, SelectionScope, SimplePluginModule, SurfaceKind, encode_state,
};

mod bit_monitor_canvas;
mod microscope_drawer;
mod table_pane;
mod view;

pub use view::{ForensicsFilter, ForensicsInspectorView, ForensicsTabState};

/// Module ID for the audio forensics plugin.
pub const ID: &str = "forensics";
/// Entry ID for the Audio Forensics & Bit-Monitor canvas block.
pub const INSPECTOR_ID: &str = "forensics.inspector";
const INSPECTOR_RUN_ID: &str = "inspector";
const MIN_WIDTH: Pixels = px(440.);
const MIN_HEIGHT: Pixels = px(340.);

/// Re-exports used by integration tests and internal unit tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::view::{ForensicsFilter, ForensicsInspectorView, ForensicsTabState};
    pub use crate::{ID, INSPECTOR_ID};
}

/// Creates the built-in Audio Forensics plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "forensics.name",
        vec![Rc::new(ForensicsInspectorEntry::new())],
    )
}

#[derive(Debug)]
struct ForensicsInspectorEntry {
    manifest: EntryManifest,
}

impl ForensicsInspectorEntry {
    fn new() -> Self {
        Self {
            manifest: EntryManifest {
                id: INSPECTOR_ID,
                module_id: ID,
                name_key: "forensics.name",
                icon: IconName::Search,
                category: PluginCategory::Analyze,
                selection: SelectionScope::Any,
                launcher: Some(LauncherContribution {
                    run_id: INSPECTOR_RUN_ID,
                    command_label_key: "forensics.command.open",
                    keywords: &[
                        "forensics",
                        "lossless",
                        "bit-monitor",
                        "lufs",
                        "dr14",
                        "md5",
                        "transcode",
                    ],
                }),
                surface: SurfaceKind::CanvasBlock {
                    default_span: (26, 18),
                },
                min_size: size(MIN_WIDTH, MIN_HEIGHT),
                menu_items: vec![MenuContribution {
                    id: "audit",
                    group: MenuGroup::View,
                    order: 25,
                    label_key: |_| "forensics.menu.audit",
                    enabled: |_| true,
                    action: MenuItemAction::Command("audit"),
                }],
                commands: vec![CommandContribution {
                    id: "audit",
                    label_key: "forensics.menu.audit",
                    keywords: &["forensics", "audit", "lossless", "bit-monitor"],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::SingleOrMulti,
                    hidden: false,
                }],
            },
        }
    }
}

impl PluginEntry for ForensicsInspectorEntry {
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
        debug_assert_eq!(host.tab_id(), Some(&tab_id));
        cx.new(|cx| ForensicsInspectorView::new(tab_id, host, window, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: INSPECTOR_RUN_ID.to_owned(),
            state: encode_state(&ForensicsTabState::default()),
            title: None,
        })
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        if command_id != "audit" {
            return None;
        }
        let positive: Vec<i64> = invocation
            .track_ids
            .into_iter()
            .filter(|&id| id > 0)
            .collect();
        let track_ids = dedup_ids(&positive);
        let selected_track_id = track_ids.first().copied();
        let state = ForensicsTabState {
            track_ids,
            selected_track_id,
            filter: ForensicsFilter::All,
            auto_enqueue: selected_track_id.is_some(),
        };
        Some(LaunchPlan {
            run_id: INSPECTOR_RUN_ID.to_owned(),
            state: encode_state(&state),
            title: None,
        })
    }

    fn on_reopen(
        &self,
        existing: &rv_core::TabRecord,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        _plan: &LaunchPlan,
        host: &PluginHost,
        cx: &mut App,
    ) -> ReopenAction {
        if command_id == Some("audit")
            && let Some(inv) = invocation
        {
            let positive: Vec<i64> = inv.track_ids.iter().copied().filter(|&id| id > 0).collect();
            let ids = dedup_ids(&positive);
            if !ids.is_empty() {
                let mut current: ForensicsTabState = rv_plugin_api::decode_state(&existing.state);
                current.selected_track_id = ids.first().copied();
                current.track_ids = ids;
                current.filter = ForensicsFilter::All;
                current.auto_enqueue = true;
                host.services()
                    .set_tab_state(&existing.id, encode_state(&current), cx);
            }
        }
        ReopenAction::Focus
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forensics_inspector_manifest_matches_contract() {
        let m = module();
        assert_eq!(m.id(), "forensics");
        assert_eq!(m.name_key(), "forensics.name");
        assert_eq!(m.entries().len(), 1);
        let entry = &m.entries()[0];
        let manifest = entry.manifest();
        assert_eq!(manifest.id, "forensics.inspector");
        assert_eq!(manifest.module_id, "forensics");
        assert_eq!(manifest.category, PluginCategory::Analyze);
        assert_eq!(manifest.selection, SelectionScope::Any);
        assert_eq!(
            manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (26, 18),
            }
        );
        let launcher = manifest.launcher.expect("launcher");
        assert_eq!(launcher.run_id, "inspector");
        assert_eq!(manifest.menu_items.len(), 1);
        assert_eq!(manifest.menu_items[0].id, "audit");
        assert_eq!(manifest.menu_items[0].group, MenuGroup::View);
        assert_eq!(manifest.menu_items[0].order, 25);
        assert_eq!(manifest.commands.len(), 1);
        assert_eq!(manifest.commands[0].id, "audit");
        assert_eq!(
            manifest.commands[0].selection,
            SelectionScope::SingleOrMulti
        );
    }
}
