#![forbid(unsafe_code)]
//! Built-in real-time peak and RMS meter plugin.
//!
//! Each tab reads the lock-free `rv_audio::AudioTap` independently, so several peak meters can
//! show different palettes, tap points, ranges and channel layouts side by side.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext as _, Pixels, SharedString, Window, px, size};
use rv_plugin_api::{
    EntryManifest, LaunchPlan, LauncherContribution, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, encode_state,
};

mod render;
mod state;
mod view;

pub use state::{MeterBarStyle, MeterOrientation, PeakMeterState};
pub use view::PeakMeterView;

const ID: &str = "peak-meter";
const LIVE_RUN_ID: &str = "live";
const MIN_WIDTH: Pixels = px(120.);
const MIN_HEIGHT: Pixels = px(96.);

#[derive(Debug)]
struct PeakMeterEntry(EntryManifest);

/// Create the built-in peak-meter plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "peakMeter.name",
        vec![Rc::new(PeakMeterEntry(EntryManifest {
            id: ID,
            module_id: ID,
            name_key: "peakMeter.name",
            icon: IconName::ChartNoAxesColumn,
            category: PluginCategory::Analyze,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: LIVE_RUN_ID,
                command_label_key: "peakMeter.command.open",
                keywords: &["peak", "meter", "vu", "db", "level", "clip"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (12, 8),
            },
            min_size: size(MIN_WIDTH, MIN_HEIGHT),
            menu_items: vec![],
            commands: vec![],
        }))],
    )
}

impl PluginEntry for PeakMeterEntry {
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
        cx.new(|cx| PeakMeterView::new(tab_id, host, cx)).into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(LaunchPlan {
            run_id: LIVE_RUN_ID.to_owned(),
            state: encode_state(&PeakMeterState::default()),
            title: None,
        })
    }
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
    use rv_plugin_api::{decode_state, encode_state};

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
