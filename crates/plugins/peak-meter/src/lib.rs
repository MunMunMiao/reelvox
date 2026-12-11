#![forbid(unsafe_code)]
//! Built-in real-time peak and RMS meter plugin.
//!
//! Each tab reads the lock-free `rv_audio::AudioTap` independently, so several peak meters can
//! show different palettes, tap points, ranges and channel layouts side by side.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{Pixels, Size, px, size};
use rv_plugin_api::PluginModule;
use rv_plugin_api::realtime::{AnalyzerPluginSpec, realtime_analyzer_module};

mod render;
mod state;
mod view;

pub use state::{MeterBarStyle, MeterOrientation, PeakMeterState};
pub use view::PeakMeterView;

const MIN_SIZE: Size<Pixels> = size(px(120.), px(96.));

/// Create the built-in peak-meter plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    realtime_analyzer_module::<PeakMeterView, PeakMeterState>(
        AnalyzerPluginSpec {
            id: "peak-meter",
            name_key: "peakMeter.name",
            icon: IconName::ChartNoAxesColumn,
            command_label_key: "peakMeter.command.open",
            keywords: &["peak", "meter", "vu", "db", "level", "clip"],
            default_span: (12, 8),
            min_size: MIN_SIZE,
        },
        PeakMeterView::new,
    )
}

/// Test hooks for the shared `rv-ui` plugin integration tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{MeterBarStyle, MeterOrientation, PeakMeterState};
    pub use crate::view::PeakMeterView;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_plugin_api::{PluginCategory, SelectionScope, SurfaceKind, decode_state, encode_state};

    #[test]
    fn manifest_is_an_autonomous_analyzer_without_row_menu_or_settings() {
        let module = module();
        assert_eq!(module.id(), "peak-meter");
        assert_eq!(module.name_key(), "peakMeter.name");
        assert!(module.settings_pages().is_empty());
        assert_eq!(module.entries().len(), 1);

        let manifest = module.entries()[0].manifest();
        assert_eq!(manifest.id, "peak-meter");
        assert_eq!(manifest.module_id, "peak-meter");
        assert_eq!(manifest.category, PluginCategory::Analyze);
        assert_eq!(manifest.selection, SelectionScope::Any);
        let launcher = manifest.launcher.expect("live launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "peakMeter.command.open");
        assert_eq!(
            manifest.surface,
            SurfaceKind::CanvasBlock {
                default_span: (12, 8),
            }
        );
        assert!(manifest.menu_items.is_empty());
        assert!(manifest.commands.is_empty());
        assert_eq!(manifest.min_size, size(px(120.), px(96.)));
    }

    #[test]
    fn open_state_carries_factory_defaults() {
        let state: PeakMeterState = decode_state(&encode_state(&PeakMeterState::default()));
        assert_eq!(state, PeakMeterState::default());
    }
}
