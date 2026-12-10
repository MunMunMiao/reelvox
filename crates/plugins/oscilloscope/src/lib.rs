#![forbid(unsafe_code)]
//! Built-in real-time oscilloscope and X-Y stereo vectorscope plugin.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext, Pixels, SharedString, Window, px, size};
use rv_plugin_api::{
    EntryManifest, LaunchPlan, LauncherContribution, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, encode_state,
};

mod render;
pub mod state;
mod view;

pub use state::OscilloscopeState;
pub use view::OscilloscopeView;

const ID: &str = "oscilloscope";
const LIVE_RUN_ID: &str = "live";
const MIN_WIDTH: Pixels = px(160.);
const MIN_HEIGHT: Pixels = px(96.);

#[derive(Debug)]
struct OscilloscopeEntry(EntryManifest);

/// Create the built-in oscilloscope plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "oscilloscope.name",
        vec![Rc::new(OscilloscopeEntry(EntryManifest {
            id: ID,
            module_id: ID,
            name_key: "oscilloscope.name",
            icon: IconName::Activity,
            category: PluginCategory::Analyze,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: LIVE_RUN_ID,
                command_label_key: "oscilloscope.command.open",
                keywords: &[
                    "oscilloscope",
                    "scope",
                    "waveform",
                    "phase",
                    "vectorscope",
                    "xy",
                ],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (16, 8),
            },
            min_size: size(MIN_WIDTH, MIN_HEIGHT),
            menu_items: vec![],
            commands: vec![],
        }))],
    )
}

impl PluginEntry for OscilloscopeEntry {
    fn manifest(&self) -> &EntryManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| view::OscilloscopeView::new(tab_id, host, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: LIVE_RUN_ID.to_owned(),
            state: encode_state(&OscilloscopeState::default()),
            title: None,
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{OscilloscopeState, ScopeLineWidth, ScopeViewMode};
    pub use crate::view::OscilloscopeView;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::{decode_state, encode_state};

    #[test]
    fn manifest_matches_the_realtime_analyzer_contract() {
        let module = module();
        assert_eq!(module.id(), "oscilloscope");
        assert_eq!(module.name_key(), "oscilloscope.name");
        assert!(module.settings_pages().is_empty());
        assert_eq!(module.entries().len(), 1);

        let manifest = module.entries()[0].manifest();
        assert_eq!(manifest.id, "oscilloscope");
        assert_eq!(manifest.module_id, "oscilloscope");
        assert_eq!(manifest.name_key, "oscilloscope.name");
        assert_eq!(manifest.icon, IconName::Activity);
        assert_eq!(manifest.category, PluginCategory::Analyze);
        assert_eq!(manifest.selection, SelectionScope::Any);
        let launcher = manifest.launcher.expect("live launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "oscilloscope.command.open");
        assert_eq!(
            manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (16, 8),
            }
        );
        assert!(manifest.menu_items.is_empty());
        assert!(manifest.commands.is_empty());
        assert_eq!(manifest.min_size, size(px(160.), px(96.)));
    }

    #[test]
    fn open_state_carries_factory_defaults() {
        let state: OscilloscopeState = decode_state(&encode_state(&OscilloscopeState::default()));
        assert_eq!(state, OscilloscopeState::default());
    }
}
