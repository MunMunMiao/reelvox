#![forbid(unsafe_code)]
//! Built-in real-time FFT spectrum analyzer plugin.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{Pixels, Size, px, size};
use rv_plugin_api::PluginModule;
use rv_plugin_api::realtime::{AnalyzerPluginSpec, realtime_analyzer_module};

mod render;
mod state;
mod view;

pub use state::{SpectrumDisplayMode, SpectrumState};
pub use view::SpectrumView;

const MIN_SIZE: Size<Pixels> = size(px(180.), px(96.));

/// Create the built-in spectrum analyzer plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    realtime_analyzer_module::<SpectrumView, SpectrumState>(
        AnalyzerPluginSpec {
            id: "spectrum",
            name_key: "spectrum.name",
            icon: IconName::AudioLines,
            command_label_key: "spectrum.command.open",
            keywords: &["spectrum", "fft", "frequency", "eq", "analyzer"],
            default_span: (20, 8),
            min_size: MIN_SIZE,
        },
        SpectrumView::new,
    )
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{SpectrumDisplayMode, SpectrumState};
    pub use crate::view::SpectrumView;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::{PluginCategory, SelectionScope, SurfaceKind, decode_state, encode_state};

    #[test]
    fn manifest_matches_the_realtime_analyzer_contract() {
        let module = module();
        assert_eq!(module.id(), "spectrum");
        assert_eq!(module.name_key(), "spectrum.name");
        assert!(module.settings_pages().is_empty());
        assert_eq!(module.entries().len(), 1);

        let manifest = module.entries()[0].manifest();
        assert_eq!(manifest.id, "spectrum");
        assert_eq!(manifest.module_id, "spectrum");
        assert_eq!(manifest.name_key, "spectrum.name");
        assert_eq!(manifest.icon, IconName::AudioLines);
        assert_eq!(manifest.category, PluginCategory::Analyze);
        assert_eq!(manifest.selection, SelectionScope::Any);
        let launcher = manifest.launcher.expect("live launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "spectrum.command.open");
        assert_eq!(
            manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (20, 8),
            }
        );
        assert_eq!(manifest.min_size, size(px(180.), px(96.)));
        assert!(manifest.menu_items.is_empty());
        assert!(manifest.commands.is_empty());
    }

    #[test]
    fn open_state_carries_factory_defaults() {
        let state: SpectrumState = decode_state(&encode_state(&SpectrumState::default()));
        assert_eq!(state, SpectrumState::default());
    }
}
