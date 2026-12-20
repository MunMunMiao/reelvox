#![forbid(unsafe_code)]
//! Built-in 64-bit dynamic 10-processor DSP plugin (`dsp.studio` canvas block + `dsp.window` tool window).

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{AnyView, App, AppContext as _, Pixels, SharedString, Window, px, size};
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    PluginCategory, PluginEntry, PluginHost, PluginModule, SelectionScope, SimplePluginModule,
    SurfaceKind,
};

mod chain_list;
mod geq_convolver_viz;
mod inspectors_dynamics;
mod inspectors_eq;
mod model;
mod rta_peq_canvas;
mod toolbar;
mod view;

pub use model::{DspSharedModel, PresetDialogMode};
pub use view::{DspSectionTab, DspStudioView};

/// Module ID for the DSP plugin.
pub const ID: &str = "dsp";
/// Entry ID for the DSP canvas block (`SurfaceKind::CanvasBlock { default_span: (24, 12) }`).
pub const STUDIO_ID: &str = "dsp.studio";
/// Entry ID for the independent DSP tool window (`SurfaceKind::ToolWindow { default_size: 640x460 }`).
pub const WINDOW_ID: &str = "dsp.window";
/// Command ID opening `dsp.window` (`音频 -> DSP…` and bottom signal-chain popover).
pub const OPEN_WINDOW_COMMAND_ID: &str = "open_window";

const STUDIO_RUN_ID: &str = "studio";
const STUDIO_MIN_WIDTH: Pixels = px(420.);
const STUDIO_MIN_HEIGHT: Pixels = px(280.);
const WINDOW_DEFAULT_WIDTH: Pixels = px(640.);
const WINDOW_DEFAULT_HEIGHT: Pixels = px(460.);
const WINDOW_MIN_WIDTH: Pixels = px(560.);
const WINDOW_MIN_HEIGHT: Pixels = px(360.);

/// Re-exports used by integration tests and internal unit tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::model::{DspSharedModel, PresetDialogMode};
    pub use crate::view::{DspSectionTab, DspStudioView};
    pub use crate::{ID, OPEN_WINDOW_COMMAND_ID, STUDIO_ID, WINDOW_ID};
    use rv_components::{PlotPoint, PlotRect};
    use rv_core::PeqBandConfig;

    /// Maps a frequency (`20 Hz – 20 kHz`) onto normalized logarithmic X `[0.0, 1.0]`.
    pub fn freq_to_norm(freq_hz: f64) -> f32 {
        crate::rta_peq_canvas::freq_to_norm(freq_hz)
    }

    /// Maps normalized logarithmic X `[0.0, 1.0]` back to `20 Hz – 20 kHz`.
    pub fn norm_to_freq(norm: f32) -> f64 {
        crate::rta_peq_canvas::norm_to_freq(norm)
    }

    /// Maps gain (`-18 .. +18 dB`) to normalized vertical offset `[0.0, 1.0]`.
    pub fn gain_to_norm(gain_db: f64) -> f32 {
        crate::rta_peq_canvas::gain_to_norm(gain_db)
    }

    /// Maps normalized vertical offset `[0.0, 1.0]` back to `-18 .. +18 dB`.
    pub fn norm_to_gain(norm: f32) -> f64 {
        crate::rta_peq_canvas::norm_to_gain(norm)
    }

    /// Plot region inside the canvas after reserving left/bottom axis gutters.
    pub fn plot_rect(width: f32, height: f32) -> PlotRect {
        crate::rta_peq_canvas::plot_rect(width, height)
    }

    /// Projects a [`PeqBandConfig`] onto its canvas-local [`PlotPoint`].
    pub fn band_to_plot_point(band: &PeqBandConfig, plot: PlotRect) -> PlotPoint {
        crate::rta_peq_canvas::band_to_plot_point(band, plot)
    }

    /// Inverse-projects a canvas-local [`PlotPoint`] to `(freq_hz, gain_db)`.
    pub fn plot_point_to_freq_gain(point: PlotPoint, plot: PlotRect) -> (f64, f64) {
        crate::rta_peq_canvas::plot_point_to_freq_gain(point, plot)
    }

    /// Aggregates spectrum analyzer band levels into `target_bins` smoothed bins.
    pub fn aggregate_rta_bins(levels: &[f32], target_bins: usize) -> Vec<f32> {
        crate::rta_peq_canvas::aggregate_rta_bins(levels, target_bins)
    }
}

/// Creates the built-in DSP plugin module (`settings_pages()` returns `&[]`).
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "dsp.name",
        vec![
            Rc::new(DspSurfaceEntry::studio()),
            Rc::new(DspSurfaceEntry::tool_window()),
        ],
    )
}

#[derive(Debug)]
struct DspSurfaceEntry {
    manifest: EntryManifest,
    is_tool_window: bool,
}

impl DspSurfaceEntry {
    fn studio() -> Self {
        Self {
            manifest: EntryManifest {
                id: STUDIO_ID,
                module_id: ID,
                name_key: "dsp.studioName",
                icon: IconName::SlidersHorizontal,
                category: PluginCategory::Tool,
                selection: SelectionScope::Any,
                launcher: Some(LauncherContribution {
                    run_id: STUDIO_RUN_ID,
                    command_label_key: "dsp.command.open",
                    keywords: &[
                        "dsp",
                        "eq",
                        "peq",
                        "graphic eq",
                        "convolver",
                        "resampler",
                        "crossfeed",
                        "compressor",
                        "limiter",
                    ],
                }),
                surface: SurfaceKind::CanvasBlock {
                    default_span: (24, 12),
                },
                min_size: size(STUDIO_MIN_WIDTH, STUDIO_MIN_HEIGHT),
                menu_items: Vec::new(),
                commands: Vec::new(),
            },
            is_tool_window: false,
        }
    }

    fn tool_window() -> Self {
        Self {
            manifest: EntryManifest {
                id: WINDOW_ID,
                module_id: ID,
                name_key: "dsp.name",
                icon: IconName::SlidersHorizontal,
                category: PluginCategory::Tool,
                selection: SelectionScope::Any,
                launcher: None,
                surface: SurfaceKind::ToolWindow {
                    default_size: size(WINDOW_DEFAULT_WIDTH, WINDOW_DEFAULT_HEIGHT),
                },
                min_size: size(WINDOW_MIN_WIDTH, WINDOW_MIN_HEIGHT),
                menu_items: Vec::new(),
                commands: vec![CommandContribution {
                    id: OPEN_WINDOW_COMMAND_ID,
                    label_key: "dsp.command.openWindow",
                    keywords: &["dsp", "eq", "window"],
                    shortcuts: &[],
                    native_menu: None,
                    selection: SelectionScope::Any,
                    hidden: false,
                }],
            },
            is_tool_window: true,
        }
    }
}

impl PluginEntry for DspSurfaceEntry {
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
        let is_tool_window = self.is_tool_window;
        cx.new(|cx| DspStudioView::new(tab_id, host, is_tool_window, window, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        let run_id = if self.is_tool_window {
            "window"
        } else {
            STUDIO_RUN_ID
        };
        Some(LaunchPlan {
            run_id: run_id.to_owned(),
            state: serde_json::Value::Null,
            title: None,
        })
    }

    fn plan_command(
        &self,
        command_id: &str,
        _invocation: Invocation,
        _host: &PluginHost,
        _cx: &mut App,
    ) -> Option<LaunchPlan> {
        (self.is_tool_window && command_id == OPEN_WINDOW_COMMAND_ID).then(|| LaunchPlan {
            run_id: "window".to_owned(),
            state: serde_json::Value::Null,
            title: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    };
    use rv_app::{AppService, AppServiceConfig};
    use rv_components::ToastTone;
    use rv_core::{
        ColorThemeId, DspProcessorConfig, DspProcessorKind, Locale, OutputAccessMode,
        SettingsPatch, TabRecord, ThemePreference, WorklistSummary,
    };
    use rv_plugin_api::{
        CoverLoad, HostEvent, HostEventBus, HostServices, KeepAliveId, KeepAliveKind, MenuContext,
        PlayerSnapshot, ResolvedTrackMenuItem, TabVisibility,
    };
    use rv_ui_kit::theme::MonoTheme;
    use serde_json::Value;
    use std::cell::RefCell;
    use std::sync::Arc;
    use tokio::runtime::Handle;
    use tokio::task::AbortHandle;

    struct FakeDspHost {
        app: Arc<AppService>,
        runtime: Handle,
        events: Entity<HostEventBus>,
        locale: Locale,
        opened_tool_windows: RefCell<Vec<&'static str>>,
        tab_states: RefCell<std::collections::HashMap<String, Value>>,
    }

    impl HostServices for FakeDspHost {
        fn app(&self, _cx: &App) -> Arc<AppService> {
            Arc::clone(&self.app)
        }
        fn tokio(&self, _cx: &App) -> Handle {
            self.runtime.clone()
        }
        fn locale(&self, _cx: &App) -> Locale {
            self.locale
        }
        fn theme(&self, _cx: &App) -> MonoTheme {
            MonoTheme::resolve(ColorThemeId::default(), ThemePreference::Dark, true)
        }
        fn is_rtl(&self, _cx: &App) -> bool {
            false
        }
        fn note_text_editing(&self, _active: bool, _cx: &mut App) {}
        fn pane_size(
            &self,
            _tab_id: &str,
            window: &Window,
            _cx: &App,
        ) -> gpui_kit::Size<gpui_kit::Pixels> {
            window.viewport_size()
        }
        fn cover_thumbnail(
            &self,
            _: i64,
            _: Option<&str>,
            _: &mut App,
        ) -> Option<Arc<gpui_kit::RenderImage>> {
            None
        }
        fn cover_full(&self, _: i64, _: Option<&str>, _: &mut App) -> CoverLoad {
            CoverLoad::Missing
        }
        fn open_cover_lightbox(
            &self,
            _: i64,
            _: String,
            _: Option<String>,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn events(&self, _cx: &App) -> Entity<HostEventBus> {
            self.events.clone()
        }
        fn notify_plugin_settings_changed(&self, _: &'static str, _: &mut App) {}
        fn tab(&self, tab_id: &str, _: &App) -> Option<TabRecord> {
            self.tab_states
                .borrow()
                .get(tab_id)
                .cloned()
                .map(|state| TabRecord {
                    id: tab_id.to_owned(),
                    plugin: WINDOW_ID.to_owned(),
                    run_id: "window".to_owned(),
                    title: None,
                    state,
                })
        }
        fn set_tab_state(&self, _: &str, _: Value, _: &mut App) {}
        fn set_tab_state_quiet(&self, _: &str, _: Value, _: &mut App) {}
        fn set_tab_state_and_title(&self, _: &str, _: Value, _: Option<String>, _: &mut App) {}
        fn set_tab_title(&self, _: &str, _: Option<String>, _: &mut App) {}
        fn drafts_changed(&self, _: &mut App) {}
        fn has_running_tab(&self, _: &str, _: &str, _: &App) -> bool {
            false
        }
        fn rebind_tab_run_id(&self, _: &str, _: String, _: &mut App) -> bool {
            false
        }
        fn launch_default(&self, _: &'static str, _: &mut App) {}
        fn close_tab(&self, _: &str, _: &mut App) {}
        fn tab_visibility(&self, _: &str, _: &App) -> TabVisibility {
            TabVisibility::Visible
        }
        fn acquire_keep_alive(
            &self,
            _: &str,
            _: KeepAliveKind,
            _: std::time::Duration,
            _: &mut App,
        ) -> KeepAliveId {
            KeepAliveId(1)
        }
        fn renew_keep_alive(&self, _: KeepAliveId, _: std::time::Duration, _: &mut App) -> bool {
            true
        }
        fn release_keep_alive(&self, _: KeepAliveId, _: &mut App) {}
        fn register_tab_task(
            &self,
            _: &str,
            _: AbortHandle,
            _: Option<Box<dyn FnOnce() + Send>>,
            _: Option<KeepAliveId>,
            _: &mut App,
        ) -> u64 {
            1
        }
        fn unregister_tab_task(&self, _: u64, _: &mut App) {}
        fn worklists(&self, _: &App) -> Vec<WorklistSummary> {
            Vec::new()
        }
        fn active_worklist_id(&self, _: &App) -> Option<i64> {
            None
        }
        fn selected_track_ids(&self, _: &App) -> Arc<[i64]> {
            Arc::from([])
        }
        fn active_track_id(&self, _: &App) -> Option<i64> {
            None
        }
        fn cached_track_title(&self, _: i64, _: &App) -> Option<String> {
            None
        }
        fn locate_track(&self, _: i64, _: Option<i64>, _: &mut App) {}
        fn import_paths_to_worklist(&self, _: Vec<String>, _: Option<i64>, _: &mut App) {}
        fn reload_library(&self, _: &mut App) {}
        fn last_edit_batch_id(&self, _: &App) -> Option<i64> {
            None
        }
        fn set_last_edit_batch_id(&self, _: Option<i64>, _: &mut App) {}
        fn reload_after_write(&self, _: &mut App) {}
        fn modal_open(&self, _: &App) -> bool {
            false
        }
        fn open_settings_page(&self, _: &'static str, _: &'static str, _: &mut App) {}
        fn open_tool_window_entry(&self, entry_id: &'static str, _: &mut App) {
            self.opened_tool_windows.borrow_mut().push(entry_id);
        }
        fn bump_ai_catalog(&self, _: &mut App) {}
        fn native_dialogs_enabled(&self, _: &App) -> bool {
            false
        }
        fn player(&self, _: &App) -> PlayerSnapshot {
            PlayerSnapshot::default()
        }
        fn seek_or_play_track(&self, _: i64, _: f64, _: &mut App) {}
        fn run_plugin_command(&self, _: &'static str, _: &'static str, _: Invocation, _: &mut App) {
        }
        fn push_toast(&self, _: String, _: ToastTone, _: &mut App) {}
        fn track_menu_items(&self, _: &MenuContext, _: &App) -> Vec<ResolvedTrackMenuItem> {
            Vec::new()
        }
        fn set_selection(&self, _: Option<i64>, _: Arc<[i64]>, _: Option<i64>, _: &mut App) {}
        fn search_query(&self, _: &App) -> Option<SharedString> {
            None
        }
    }

    struct PaneHost(AnyView);
    impl Render for PaneHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui_kit::div().size_full().child(self.0.clone())
        }
    }

    #[test]
    fn dsp_manifest_exposes_zero_settings_pages_and_studio_plus_tool_window_entries() {
        let m = module();
        assert_eq!(m.id(), "dsp");
        assert_eq!(m.name_key(), "dsp.name");
        assert!(
            m.settings_pages().is_empty(),
            "DSP must contribute zero Settings pages"
        );
        assert_eq!(m.entries().len(), 2);

        let studio = m.entries()[0].manifest();
        assert_eq!(studio.id, "dsp.studio");
        assert_eq!(studio.name_key, "dsp.studioName");
        assert_eq!(
            studio.surface,
            SurfaceKind::CanvasBlock {
                default_span: (24, 12)
            }
        );
        assert!(studio.launcher.is_some());

        let win = m.entries()[1].manifest();
        assert_eq!(win.id, "dsp.window");
        assert_eq!(
            win.surface,
            SurfaceKind::ToolWindow {
                default_size: size(px(640.), px(460.))
            }
        );
        assert!(win.launcher.is_none());
        assert_eq!(win.commands.len(), 1);
        assert_eq!(win.commands[0].id, "open_window");
    }

    #[gpui_kit::test]
    fn studio_and_tool_window_share_single_live_model_and_render_all_10_processors(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("tokio");
        let app = Arc::new(
            AppService::open(AppServiceConfig::in_memory_for_testing(dir.path())).expect("app"),
        );
        let host_rc = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let events = cx.new(|_| HostEventBus);
            Rc::new(FakeDspHost {
                app: Arc::clone(&app),
                runtime: runtime.handle().clone(),
                events,
                locale: Locale::ZhHans,
                opened_tool_windows: RefCell::new(Vec::new()),
                tab_states: RefCell::new(std::collections::HashMap::new()),
            })
        });

        let m = module();
        let studio_entry = m.entries()[0].clone();
        let window_entry = m.entries()[1].clone();

        let host_studio = PluginHost::new(host_rc.clone(), Some("tab-studio".into()));
        let mut studio_view_out = None;
        let (win_studio, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(760.), px(500.))),
            |window, cx| {
                let any = studio_entry.create_view("tab-studio".into(), host_studio, window, cx);
                studio_view_out = Some(any.clone().downcast::<DspStudioView>().expect("studio"));
                cx.new(|_| PaneHost(any))
            },
        );
        let studio_view = studio_view_out.expect("studio view");

        let host_tool = PluginHost::new(host_rc.clone(), Some("tab-window".into()));
        let mut tool_view_out = None;
        let (win_tool, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(760.), px(500.))),
            |window, cx| {
                let any = window_entry.create_view("tab-window".into(), host_tool, window, cx);
                tool_view_out = Some(any.clone().downcast::<DspStudioView>().expect("window"));
                cx.new(|_| PaneHost(any))
            },
        );
        let tool_view = tool_view_out.expect("tool view");

        // Both views bind to the exact same Entity<DspSharedModel>.
        let same_model = cx.read(|cx| studio_view.read(cx).model == tool_view.read(cx).model);
        assert!(
            same_model,
            "dsp.studio and dsp.window must share one Entity<DspSharedModel>"
        );

        // Initial empty state: pure text "添加" with zero '+' character and zero "当前作用于" text.
        cx.update_window(win_studio, |_, window, cx| {
            window.render_frame(cx);
            window.find("dsp-empty-chain");
            let add_label = window
                .find("dsp-empty-add-node")
                .label()
                .unwrap_or_default()
                .to_owned();
            let header_add = window
                .find("dsp-add-node")
                .label()
                .unwrap_or_default()
                .to_owned();
            assert_eq!(add_label, "添加");
            assert_eq!(header_add, "添加");
            assert!(!add_label.contains('+'));
            assert!(window.try_find("dsp-import-autoeq-btn").is_none());
            for t in texts(window) {
                assert!(
                    !t.text().contains("当前作用于"),
                    "forbidden legacy text painted: {}",
                    t.text()
                );
            }
        })
        .expect("render initial empty studio");

        // Adding and editing a processor via dsp.window updates dsp.studio live on the same frame!
        let model = cx.read(|cx| tool_view.read(cx).model.clone());
        for kind in DspProcessorKind::ALL {
            cx.update(|cx| {
                model.update(cx, |m, cx| m.add_processor(kind, cx));
            });
            cx.update_window(win_studio, |_, window, cx| {
                window.render_frame(cx);
                let expected_inspector = match kind {
                    DspProcessorKind::ParametricEq => "dsp-inspector-parametric-eq",
                    DspProcessorKind::GraphicEq => "dsp-inspector-graphic-eq",
                    DspProcessorKind::FirConvolver => "dsp-inspector-fir-convolver",
                    DspProcessorKind::Resampler => "dsp-inspector-resampler",
                    DspProcessorKind::Crossfeed => "dsp-inspector-crossfeed",
                    DspProcessorKind::Loudness => "dsp-inspector-loudness",
                    DspProcessorKind::GainLimiter => "dsp-inspector-gain-limiter",
                    DspProcessorKind::DynamicCompressor => "dsp-inspector-dynamic-compressor",
                    DspProcessorKind::StereoMatrix => "dsp-inspector-stereo-matrix",
                    DspProcessorKind::PitchTempo => "dsp-inspector-pitch-tempo",
                };
                window.find(expected_inspector);
            })
            .expect("studio reflects processor added from shared model on same frame");
        }

        // Clearing selection when chain is non-empty shows centered "请从左侧选择要调整的 DSP 节点" prompt.
        cx.update(|cx| {
            model.update(cx, |m, cx| m.select_node(None, cx));
        });
        cx.update_window(win_tool, |_, window, cx| {
            window.render_frame(cx);
            window.find("dsp-select-node-prompt");
        })
        .expect("render unselected node prompt");

        // Preset dirty suffix "(已修改)" (NO Unicode "●") and save/revert round-trip.
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                m.open_preset_dialog(PresetDialogMode::SaveFirst, cx);
                m.submit_preset_dialog("母带监听", cx);
            });
        });
        assert!(!cx.read(|cx| model.read(cx).is_preset_dirty()));
        cx.update(|cx| {
            model.update(cx, |m, cx| {
                let first_id = m.workspace.nodes[0].id.clone();
                m.select_node(Some(first_id), cx);
                m.mutate_selected_processor(true, cx, |proc| {
                    if let DspProcessorConfig::ParametricEq(peq) = proc {
                        peq.auto_preamp = false;
                        peq.preamp_db = -3.5;
                    }
                });
            });
        });
        assert!(cx.read(|cx| model.read(cx).is_preset_dirty()));
        cx.update_window(win_studio, |_, window, cx| {
            window.render_frame(cx);
            let label = window
                .find("dsp-preset-trigger")
                .label()
                .unwrap_or_default()
                .to_owned();
            assert!(
                label.contains("已修改") && !label.contains('●'),
                "dirty preset trigger must show (已修改) without ●: {label}"
            );
        })
        .expect("dirty preset indicator");

        // Selecting a specific node via tab.state["selectedNodeId"] on HostEvent::TabStateChanged.
        let target_node_id = cx.read(|cx| model.read(cx).workspace.nodes[2].id.clone());
        host_rc.tab_states.borrow_mut().insert(
            "tab-window".to_owned(),
            serde_json::json!({ "selectedNodeId": target_node_id }),
        );
        cx.update(|cx| {
            host_rc.events.update(cx, |_, cx| {
                cx.emit(HostEvent::TabStateChanged {
                    tab_id: "tab-window".into(),
                });
            });
        });
        assert_eq!(
            cx.read(|cx| model.read(cx).selected_node_id.clone()),
            Some(target_node_id),
            "TabStateChanged selectedNodeId must select matching processor node"
        );

        // Bit-Perfect mode displays warning StatusBadge.
        let mut playback = app.get_settings().expect("settings").playback;
        playback.output_access_mode = OutputAccessMode::ExclusiveBitPerfect;
        app.set_settings(SettingsPatch {
            playback: Some(Some(playback)),
            ..SettingsPatch::default()
        })
        .expect("enable bit-perfect");
        cx.update(|cx| {
            host_rc
                .events
                .update(cx, |_, cx| cx.emit(HostEvent::DspSettingsChanged));
        });
        cx.update_window(win_studio, |_, window, cx| {
            window.render_frame(cx);
            window.find("dsp-bitperfect-badge");
        })
        .expect("bit-perfect warning badge");
    }
}
