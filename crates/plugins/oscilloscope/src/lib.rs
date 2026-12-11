#![forbid(unsafe_code)]
//! Built-in real-time oscilloscope and X-Y stereo vectorscope plugin.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{Pixels, Size, px, size};
use rv_plugin_api::PluginModule;
use rv_plugin_api::realtime::{AnalyzerPluginSpec, realtime_analyzer_module};

mod render;
pub mod state;
mod view;

pub use state::OscilloscopeState;
pub use view::OscilloscopeView;

const MIN_SIZE: Size<Pixels> = size(px(160.), px(96.));

/// Create the built-in oscilloscope plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    realtime_analyzer_module::<OscilloscopeView, OscilloscopeState>(
        AnalyzerPluginSpec {
            id: "oscilloscope",
            name_key: "oscilloscope.name",
            icon: IconName::Activity,
            command_label_key: "oscilloscope.command.open",
            keywords: &[
                "oscilloscope",
                "scope",
                "waveform",
                "phase",
                "vectorscope",
                "xy",
            ],
            default_span: (16, 8),
            min_size: MIN_SIZE,
        },
        OscilloscopeView::new,
    )
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{OscilloscopeState, ScopeLineWidth, ScopeViewMode};
    pub use crate::view::OscilloscopeView;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::{PluginCategory, SelectionScope, SurfaceKind, decode_state, encode_state};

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
