#![forbid(unsafe_code)]
//! Offline Spek-style acoustic spectrogram analyzer and multi-track comparator plugin.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext, Context, IntoElement as _, Pixels, SharedString,
    WeakEntity, Window, px, size,
};
use rv_audio::{SpectrogramChannelMode, SpectrogramFreqScale, SpectrogramTimeAlign, WindowKind};
use rv_core::{SpectrogramPaletteChoice, canonical_tracks_run_id, dedup_ids};
use rv_plugin_api::realtime::{SettingsRows, spectrogram_palette_swatch};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{
    CommandContribution, EntryManifest, Invocation, LaunchPlan, LauncherContribution,
    MenuContribution, MenuGroup, MenuItemAction, PluginCategory, PluginEntry, PluginHost,
    PluginModule, SelectionScope, SimplePluginModule, SurfaceKind, encode_state,
};
use rv_ui_kit::components::{BlockSettingsFooterAction, BlockSettingsSection, ToastTone};
use rv_ui_kit::theme::MonoTheme;

use crate::export::ExportTrackMeta;
use crate::state::{effective_channel_mode, resolve_compare_pair};
use crate::view::SpectrogramSubject;

mod colormap;
mod export;
mod render;
mod slot;
mod state;
mod view;

pub use state::{
    CompareLayout, LiveSpectrogramState, MAX_COMPARE_TRACKS, SpectrogramConfig,
    TrackSpectrogramState,
};
pub use view::SpectrogramView;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{
        CompareLayout, LiveSpectrogramState, MAX_COMPARE_TRACKS, SpectrogramConfig,
        TrackSpectrogramState,
    };
    pub use crate::view::SpectrogramView;
    pub use crate::{ExportSink, ID, LIVE_ID, TRACK_ID, set_export_sink_for_test};
}

/// Module id for the offline spectrogram analyzer plugin.
pub const ID: &str = "spectrogram";
/// Entry id for the live playback-following spectrogram analyzer.
pub const LIVE_ID: &str = "spectrogram.live";
/// Entry id for the track/selection-bound spectrogram analyzer and A/B comparator.
pub const TRACK_ID: &str = "spectrogram.track";
const LIVE_RUN_ID: &str = "live";
const LIVE_MIN_WIDTH: Pixels = px(220.);
const LIVE_MIN_HEIGHT: Pixels = px(140.);
const TRACK_DEFAULT_WIDTH: Pixels = px(780.);
const TRACK_DEFAULT_HEIGHT: Pixels = px(520.);
const TRACK_MIN_WIDTH: Pixels = px(460.);
const TRACK_MIN_HEIGHT: Pixels = px(340.);

#[cfg(any(test, feature = "test-support"))]
use std::sync::{Arc, Mutex};

/// Captures one exported PNG's default filename and bytes in UI tests.
#[cfg(any(test, feature = "test-support"))]
pub type ExportSink = Arc<dyn Fn(String, Vec<u8>) + Send + Sync>;

#[cfg(any(test, feature = "test-support"))]
static EXPORT_SINK: Mutex<Option<ExportSink>> = Mutex::new(None);

/// Installs or clears the in-memory PNG sink used by integration tests instead of the
/// native save dialog.
#[cfg(any(test, feature = "test-support"))]
pub fn set_export_sink_for_test(sink: Option<ExportSink>) {
    *EXPORT_SINK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = sink;
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn export_sink_for_test() -> Option<ExportSink> {
    EXPORT_SINK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

/// Create the built-in offline spectrogram analyzer plugin module.
pub fn module() -> Rc<dyn PluginModule> {
    SimplePluginModule::new(
        ID,
        "spectrogram.name",
        vec![
            Rc::new(LiveSpectrogramEntry::new()),
            Rc::new(TrackSpectrogramEntry::new()),
        ],
    )
}

struct LiveSpectrogramEntry(EntryManifest);

impl LiveSpectrogramEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: LIVE_ID,
            module_id: ID,
            name_key: "spectrogram.live.name",
            icon: IconName::ChartArea,
            category: PluginCategory::Analyze,
            selection: SelectionScope::Any,
            launcher: Some(LauncherContribution {
                run_id: LIVE_RUN_ID,
                command_label_key: "spectrogram.command.open",
                keywords: &["spectrogram", "spek", "frequency", "lossless", "fft"],
            }),
            surface: SurfaceKind::CanvasBlock {
                default_span: (20, 16),
            },
            min_size: size(LIVE_MIN_WIDTH, LIVE_MIN_HEIGHT),
            menu_items: Vec::new(),
            commands: Vec::new(),
        })
    }
}

impl PluginEntry for LiveSpectrogramEntry {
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
        cx.new(|cx| view::SpectrogramView::live(tab_id, host, cx))
            .into()
    }

    fn plan_default(&self, _host: &PluginHost, _cx: &mut App) -> Option<LaunchPlan> {
        Some(plan_live_default())
    }
}

fn plan_live_default() -> LaunchPlan {
    LaunchPlan {
        run_id: LIVE_RUN_ID.to_owned(),
        state: encode_state(&LiveSpectrogramState::default()),
        title: None,
    }
}

struct TrackSpectrogramEntry(EntryManifest);

impl TrackSpectrogramEntry {
    fn new() -> Self {
        Self(EntryManifest {
            id: TRACK_ID,
            module_id: ID,
            name_key: "spectrogram.track.name",
            icon: IconName::ChartArea,
            category: PluginCategory::Analyze,
            selection: SelectionScope::SingleOrMulti,
            launcher: None,
            surface: SurfaceKind::ToolWindow {
                default_size: size(TRACK_DEFAULT_WIDTH, TRACK_DEFAULT_HEIGHT),
            },
            min_size: size(TRACK_MIN_WIDTH, TRACK_MIN_HEIGHT),
            menu_items: vec![MenuContribution {
                id: "inspect",
                group: MenuGroup::View,
                order: 20,
                label_key: |_| "spectrogram.menu.inspect",
                enabled: |_| true,
                action: MenuItemAction::Command("inspect"),
            }],
            commands: vec![CommandContribution {
                id: "inspect",
                label_key: "spectrogram.menu.inspect",
                keywords: &["spectrogram", "spek", "frequency", "compare"],
                shortcuts: &[],
                native_menu: None,
                selection: SelectionScope::SingleOrMulti,
                hidden: false,
            }],
        })
    }
}

impl PluginEntry for TrackSpectrogramEntry {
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
        cx.new(|cx| view::SpectrogramView::track(tab_id, host, cx))
            .into()
    }

    fn plan_command(
        &self,
        command_id: &str,
        invocation: Invocation,
        host: &PluginHost,
        cx: &mut App,
    ) -> Option<LaunchPlan> {
        if command_id != "inspect" {
            return None;
        }
        let output = plan_track_inspect(
            &invocation.track_ids,
            |id| host.services().cached_track_title(id, cx),
            |count| {
                host.t_args(
                    "spectrogram.tab.count",
                    &[("count", &count.to_string())],
                    cx,
                )
            },
        )?;
        if let Some(max) = output.truncated_max {
            host.services().push_toast(
                host.t_args(
                    "spectrogram.toast.maxTracks",
                    &[("max", &max.to_string())],
                    cx,
                ),
                ToastTone::Info,
                cx,
            );
        }
        Some(output.plan)
    }
}

struct InspectPlanOutput {
    plan: LaunchPlan,
    truncated_max: Option<usize>,
}

fn plan_track_inspect(
    raw_ids: &[i64],
    cached_title: impl FnOnce(i64) -> Option<String>,
    multi_title: impl FnOnce(usize) -> String,
) -> Option<InspectPlanOutput> {
    let positive_ids: Vec<i64> = raw_ids.iter().copied().filter(|&id| id > 0).collect();
    let mut ids = dedup_ids(&positive_ids);
    if ids.is_empty() {
        return None;
    }
    let truncated_max = (ids.len() > state::MAX_COMPARE_TRACKS).then(|| {
        ids.truncate(state::MAX_COMPARE_TRACKS);
        state::MAX_COMPARE_TRACKS
    });
    let run_id = canonical_tracks_run_id(&ids)?;
    let title = if let [id] = ids.as_slice() {
        cached_title(*id).filter(|title| !title.trim().is_empty())
    } else {
        Some(multi_title(ids.len()))
    };
    let state = TrackSpectrogramState {
        track_ids: ids,
        config: SpectrogramConfig::default(),
    };
    Some(InspectPlanOutput {
        plan: LaunchPlan {
            run_id,
            state: encode_state(&state),
            title,
        },
        truncated_max,
    })
}

impl SpectrogramView {
    fn sample_db(&self, track_index: usize, lane: usize, time_norm: f64, hz: f32) -> Option<f32> {
        let slot = self.slots.get(track_index)?;
        let data = slot.data.as_deref()?;
        let mode = effective_channel_mode(&self.config, self.slots.len());
        let time_norm = time_norm.clamp(0.0, 1.0);
        if slot.is_partial {
            let expected = slot.expected_duration_sec().max(1.0e-9);
            let time_sec = match self.config.time_align {
                SpectrogramTimeAlign::Normalized => time_norm * expected,
                SpectrogramTimeAlign::Seconds => time_norm * self.aligned_duration().max(expected),
            };
            return data.sample_db(
                mode,
                lane,
                time_sec,
                hz,
                Some(expected),
                SpectrogramTimeAlign::Seconds,
            );
        }
        let (time_sec, total) = match self.config.time_align {
            SpectrogramTimeAlign::Normalized => (time_norm, Some(1.0)),
            SpectrogramTimeAlign::Seconds => {
                let aligned = self.aligned_duration().max(1.0e-9);
                (time_norm * aligned, Some(aligned))
            }
        };
        data.sample_db(mode, lane, time_sec, hz, total, self.config.time_align)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn probe_text(&self, cx: &App) -> String {
        self.hover_readout(cx).unwrap_or_default()
    }

    pub(crate) fn hover_readout(&self, cx: &App) -> Option<String> {
        let hover = self.hover?;
        let config = &self.config;
        let compare = self.slots.len() >= 2;
        let time = if compare
            && matches!(config.compare_layout, CompareLayout::Diff)
            && config.time_align == SpectrogramTimeAlign::Normalized
        {
            render::format_percent(hover.time_norm as f32)
        } else {
            render::format_clock(hover.time_sec)
        };
        let freq = render::format_probe_hz(hover.hz);
        let formatted = if compare
            && matches!(
                config.compare_layout,
                CompareLayout::Wipe | CompareLayout::Diff
            ) {
            let (track_a, track_b) = resolve_compare_pair(config, self.slots.len());
            let db_a = self.sample_db(track_a, 0, hover.time_norm, hover.hz);
            let db_b = self.sample_db(track_b, 0, hover.time_norm, hover.hz);
            let floor = config.floor_db as f32;
            let delta = db_a.unwrap_or(floor) - db_b.unwrap_or(floor);
            self.host.t_args(
                "spectrogram.probe.compare",
                &[
                    ("time", &time),
                    ("freq", &freq),
                    ("dbA", &render::format_probe_db(db_a)),
                    ("dbB", &render::format_probe_db(db_b)),
                    ("delta", &format!("{delta:+.1} dB")),
                ],
                cx,
            )
        } else {
            let db = self.sample_db(
                hover.track_index,
                hover.lane_index,
                hover.time_norm,
                hover.hz,
            );
            self.host.t_args(
                "spectrogram.probe.single",
                &[
                    ("time", &time),
                    ("freq", &freq),
                    ("db", &render::format_probe_db(db)),
                ],
                cx,
            )
        };
        Some(formatted)
    }

    pub(crate) fn summary_readout(&self, compact: bool, cx: &App) -> String {
        if self.slots.is_empty() {
            return self.host.t("spectrogram.empty.title", cx);
        }
        let title = match &self.subject {
            SpectrogramSubject::Live { .. } => self.host.t("spectrogram.tab.following", cx),
            SpectrogramSubject::Track { .. } if self.slots.len() > 1 => self.host.t_args(
                "spectrogram.tab.count",
                &[("count", &self.slots.len().to_string())],
                cx,
            ),
            SpectrogramSubject::Track { .. } => self.slots[0].display_title(&self.host, cx),
        };
        let mut parts = vec![title];
        if self.slots.len() > 1 {
            parts.push(layout_label(&self.host, self.config.compare_layout, cx));
        }
        if !compact && let Some(slot) = self.slots.first() {
            let specs = slot.specs(self.config.show_diagnostics, &self.host, cx);
            if !specs.is_empty() {
                parts.push(specs);
            }
        }
        parts.join(" · ")
    }

    pub(crate) fn header_readout(&self, compact: bool, cx: &App) -> String {
        self.hover_readout(cx)
            .unwrap_or_else(|| self.summary_readout(compact, cx))
    }

    pub(crate) fn export_png(&mut self, cx: &mut Context<Self>) {
        let show_diagnostics = self.config.show_diagnostics;
        let tracks: Vec<ExportTrackMeta> = self
            .slots
            .iter()
            .filter_map(|slot| {
                let data = slot.data.clone()?;
                Some(ExportTrackMeta {
                    title: slot.display_title(&self.host, cx),
                    specs_line: slot.specs(show_diagnostics, &self.host, cx),
                    data,
                })
            })
            .collect();
        if tracks.is_empty() {
            return;
        }
        let config = self.config;
        let viewport = self.viewport;
        let wipe_pos = self.wipe_pos;
        let theme = self.host.services().theme(cx);
        let color_theme = theme.color_theme;
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_theme = config.is_light_plot(theme.is_dark, diff);
        let header_title = self.summary_readout(false, cx);
        let base = tracks
            .first()
            .map_or_else(|| "spectrogram".to_owned(), |track| track.title.clone());
        let default_name = export::sanitize_export_filename(&base);
        let host = self.host.clone();

        #[cfg(any(test, feature = "test-support"))]
        let test_sink = crate::export_sink_for_test();
        #[cfg(not(any(test, feature = "test-support")))]
        let test_sink: Option<()> = None;

        if test_sink.is_none() && !self.host.services().native_dialogs_enabled(cx) {
            return;
        }
        spawn_blocking(
            &host,
            cx,
            move || -> Result<(), String> {
                let image = export::render_export_png_image(
                    &tracks,
                    &config,
                    &viewport,
                    wipe_pos,
                    color_theme,
                    light_theme,
                    &header_title,
                );
                let bytes = export::encode_png_bytes(&image)?;
                #[cfg(any(test, feature = "test-support"))]
                if let Some(sink) = test_sink {
                    sink(default_name, bytes);
                    return Ok(());
                }
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("PNG", &["png"])
                    .set_file_name(&default_name)
                    .save_file()
                else {
                    return Ok(());
                };
                export::write_png_atomic(&path, &bytes)
            },
            move |view, result, cx| view.export_finished(result, cx),
        );
    }

    fn export_finished(&self, result: Result<(), String>, cx: &mut Context<Self>) {
        let (message, tone) = match result {
            Ok(()) => (self.host.t("spectrogram.toast.exportOk", cx), ToastTone::Ok),
            Err(error) => (
                self.host.t_args(
                    "spectrogram.toast.exportErr",
                    &[("error", error.as_str())],
                    cx,
                ),
                ToastTone::Err,
            ),
        };
        self.host.services().push_toast(message, tone, cx);
    }

    fn config_sections(&self, theme: &MonoTheme, cx: &Context<Self>) -> Vec<BlockSettingsSection> {
        let tab = self.tab_id.as_ref();
        let config = &self.config;
        let light_theme = !theme.is_dark;
        let rows = SettingsRows::new(&self.host, cx);
        let id = |group: &str| format!("spectrogram-{tab}-{group}");
        let opt =
            |group: &'static str| move |slug: &str| format!("spectrogram-{tab}-opt-{group}-{slug}");

        let display_section = rows
            .section("spectrogram.config.sectionDisplay")
            .row(rows.drill_swatched(
                (id("palette"), "palette"),
                "spectrogram.config.palette",
                PALETTE_ENTRIES,
                config.palette,
                opt("palette"),
                |c| spectrogram_palette_swatch(c, light_theme),
                |v, c, cx| v.edit(cx, |cfg| cfg.palette = c),
            ))
            .row(rows.segmented_table(
                id("scale"),
                "spectrogram.config.freqScale",
                SCALE_ENTRIES,
                config.freq_scale,
                opt("scale"),
                |v, sc, cx| v.edit(cx, |cfg| cfg.freq_scale = sc),
            ))
            .row(rows.switch(
                id("grid"),
                "spectrogram.config.showGrid",
                config.show_grid,
                |v, checked, cx| v.edit(cx, |cfg| cfg.show_grid = checked),
            ))
            .row(rows.switch(
                id("guides"),
                "spectrogram.config.showCutoffGuides",
                config.show_cutoff_guides,
                |v, checked, cx| v.edit(cx, |cfg| cfg.show_cutoff_guides = checked),
            ))
            .row(rows.switch(
                id("diag"),
                "spectrogram.config.showDiagnostics",
                config.show_diagnostics,
                |v, checked, cx| v.edit(cx, |cfg| cfg.show_diagnostics = checked),
            ));

        let analysis_section = rows
            .section("spectrogram.config.sectionAnalysis")
            .row(rows.drill(
                (id("floor"), "floor"),
                "spectrogram.config.floorDb",
                &[-90, -120, -140],
                config.floor_db,
                |v| {
                    (
                        format!("spectrogram-{tab}-opt-floor-{v}"),
                        format!("{v} dB"),
                    )
                },
                |v, db, cx| v.edit(cx, |cfg| cfg.floor_db = db),
            ))
            .row(rows.segmented_inline(
                id("ceiling"),
                "spectrogram.config.ceilingDb",
                &[0, -12],
                config.ceiling_db,
                |v| {
                    (
                        format!("spectrogram-{tab}-opt-ceiling-{v}"),
                        format!("{v} dB"),
                    )
                },
                |v, db, cx| v.edit(cx, |cfg| cfg.ceiling_db = db),
            ))
            .row(rows.segmented_inline(
                id("fft"),
                "spectrogram.config.fftSize",
                &[1024usize, 2048, 4096, 8192],
                config.fft_size,
                |v| (format!("spectrogram-{tab}-opt-fft-{v}"), v.to_string()),
                |v, n, cx| v.edit(cx, |cfg| cfg.fft_size = n),
            ))
            .row(rows.drill_table(
                (id("window"), "window"),
                "spectrogram.config.window",
                WINDOW_ENTRIES,
                config.window,
                opt("window"),
                |v, w, cx| v.edit(cx, |cfg| cfg.window = w),
            ))
            .row(rows.drill_table(
                (id("channels"), "channels"),
                "spectrogram.config.channelMode",
                CHANNEL_ENTRIES,
                config.channel_mode,
                opt("channels"),
                |v, m, cx| v.edit(cx, |cfg| cfg.channel_mode = m),
            ))
            .row(rows.drill_table(
                (id("max-freq"), "max-freq"),
                "spectrogram.config.maxFreq",
                MAX_FREQ_ENTRIES,
                config.cap_24khz,
                opt("max-freq"),
                |v, cap, cx| v.edit(cx, |cfg| cfg.cap_24khz = cap),
            ));

        let mut sections = vec![display_section, analysis_section];

        // Section 3: Compare (only when 2+ tracks are mounted)
        if self.slots.len() >= 2 {
            let mut compare_section = rows
                .section("spectrogram.config.sectionCompare")
                .row(rows.drill_table(
                    (id("compare-layout"), "compare-layout"),
                    "spectrogram.config.compareLayout",
                    LAYOUT_ENTRIES,
                    config.compare_layout,
                    opt("compare-layout"),
                    |v, l, cx| v.edit(cx, |cfg| cfg.compare_layout = l),
                ))
                .row(rows.drill_table(
                    (id("time-align"), "time-align"),
                    "spectrogram.config.timeAlign",
                    ALIGN_ENTRIES,
                    config.time_align,
                    opt("time-align"),
                    |v, a, cx| v.edit(cx, |cfg| cfg.time_align = a),
                ));

            if self.slots.len() >= 3 {
                let slot_indices: Vec<usize> = (0..self.slots.len()).collect();
                let slot_label = |index: usize, fallback: &str| {
                    self.slots.get(index).map_or_else(
                        || fallback.to_owned(),
                        |slot| slot.display_title(&self.host, cx),
                    )
                };
                compare_section = compare_section
                    .row(rows.drill(
                        (id("compare-a"), "compare-a"),
                        "spectrogram.config.compareA",
                        &slot_indices,
                        config.compare_a,
                        |i| {
                            (
                                format!("spectrogram-{tab}-opt-compare-a-{i}"),
                                slot_label(i, "A"),
                            )
                        },
                        |v, i, cx| v.edit(cx, |cfg| cfg.compare_a = i),
                    ))
                    .row(rows.drill(
                        (id("compare-b"), "compare-b"),
                        "spectrogram.config.compareB",
                        &slot_indices,
                        config.compare_b,
                        |i| {
                            (
                                format!("spectrogram-{tab}-opt-compare-b-{i}"),
                                slot_label(i, "B"),
                            )
                        },
                        |v, i, cx| v.edit(cx, |cfg| cfg.compare_b = i),
                    ));
            }

            sections.insert(0, compare_section);
        }

        sections
    }

    pub(crate) fn config_popover(
        &self,
        cx: &Context<Self>,
        theme: &MonoTheme,
        _view: &WeakEntity<Self>,
    ) -> AnyElement {
        let rows = SettingsRows::new(&self.host, cx);
        let ready = self.slots.iter().any(|slot| slot.data.is_some());

        let mut popover = rows
            .popover(
                (
                    format!("spectrogram-{}-config", self.tab_id),
                    format!("spectrogram-{}-config-btn", self.tab_id),
                ),
                ("spectrogram.config.title", "spectrogram.config.title"),
                self.config_open,
                *theme,
                |this, open, cx| {
                    this.config_open = open;
                    cx.notify();
                },
            )
            .reset(
                format!("spectrogram-{}-reset", self.tab_id),
                rows.t("spectrogram.config.reset"),
                rows.action(|this, cx| this.reset_defaults(cx)),
            )
            .footer_action(
                BlockSettingsFooterAction::new(
                    format!("spectrogram-{}-export-png", self.tab_id),
                    IconName::Download,
                    rows.t("spectrogram.header.exportPng"),
                    rows.action(|this, cx| {
                        if this.slots.iter().any(|slot| slot.data.is_some()) {
                            this.export_png(cx);
                            cx.notify();
                        }
                    }),
                )
                .disabled(!ready),
            );

        if self.config_open {
            popover = popover.sections(self.config_sections(theme, cx));
        }

        popover.into_any_element()
    }
}

const PALETTE_ENTRIES: &[(SpectrogramPaletteChoice, &str, &str)] = &[
    (
        SpectrogramPaletteChoice::Spek,
        "spek",
        "spectrogram.config.palette.spek",
    ),
    (
        SpectrogramPaletteChoice::Magma,
        "magma",
        "spectrogram.config.palette.magma",
    ),
    (
        SpectrogramPaletteChoice::Viridis,
        "viridis",
        "spectrogram.config.palette.viridis",
    ),
    (
        SpectrogramPaletteChoice::Inferno,
        "inferno",
        "spectrogram.config.palette.inferno",
    ),
    (
        SpectrogramPaletteChoice::Mono,
        "mono",
        "spectrogram.config.palette.mono",
    ),
    (
        SpectrogramPaletteChoice::DarkScope,
        "darkScope",
        "spectrogram.config.palette.darkScope",
    ),
];
const SCALE_ENTRIES: &[(SpectrogramFreqScale, &str, &str)] = &[
    (
        SpectrogramFreqScale::Linear,
        "linear",
        "spectrogram.config.freqScale.linear",
    ),
    (
        SpectrogramFreqScale::Log,
        "log",
        "spectrogram.config.freqScale.log",
    ),
    (
        SpectrogramFreqScale::Mel,
        "mel",
        "spectrogram.config.freqScale.mel",
    ),
];
const WINDOW_ENTRIES: &[(WindowKind, &str, &str)] = &[
    (WindowKind::Hann, "hann", "spectrogram.config.window.hann"),
    (
        WindowKind::BlackmanHarris,
        "blackmanHarris",
        "spectrogram.config.window.blackmanHarris",
    ),
    (
        WindowKind::Hamming,
        "hamming",
        "spectrogram.config.window.hamming",
    ),
];
const CHANNEL_ENTRIES: &[(SpectrogramChannelMode, &str, &str)] = &[
    (
        SpectrogramChannelMode::Combined,
        "combined",
        "spectrogram.config.channelMode.combined",
    ),
    (
        SpectrogramChannelMode::SplitChannels,
        "splitChannels",
        "spectrogram.config.channelMode.splitChannels",
    ),
    (
        SpectrogramChannelMode::Left,
        "left",
        "spectrogram.config.channelMode.left",
    ),
    (
        SpectrogramChannelMode::Right,
        "right",
        "spectrogram.config.channelMode.right",
    ),
    (
        SpectrogramChannelMode::Mid,
        "mid",
        "spectrogram.config.channelMode.mid",
    ),
    (
        SpectrogramChannelMode::Side,
        "side",
        "spectrogram.config.channelMode.side",
    ),
];
const MAX_FREQ_ENTRIES: &[(bool, &str, &str)] = &[
    (false, "auto", "spectrogram.config.maxFreq.auto"),
    (true, "cap24k", "spectrogram.config.maxFreq.cap24k"),
];
const LAYOUT_ENTRIES: &[(CompareLayout, &str, &str)] = &[
    (
        CompareLayout::Stack,
        "stack",
        "spectrogram.config.compareLayout.stack",
    ),
    (
        CompareLayout::SideBySide,
        "sideBySide",
        "spectrogram.config.compareLayout.sideBySide",
    ),
    (
        CompareLayout::Wipe,
        "wipe",
        "spectrogram.config.compareLayout.wipe",
    ),
    (
        CompareLayout::Diff,
        "diff",
        "spectrogram.config.compareLayout.diff",
    ),
];
const ALIGN_ENTRIES: &[(SpectrogramTimeAlign, &str, &str)] = &[
    (
        SpectrogramTimeAlign::Seconds,
        "seconds",
        "spectrogram.config.timeAlign.seconds",
    ),
    (
        SpectrogramTimeAlign::Normalized,
        "normalized",
        "spectrogram.config.timeAlign.normalized",
    ),
];

fn layout_label(host: &PluginHost, value: CompareLayout, cx: &App) -> String {
    let key = LAYOUT_ENTRIES
        .iter()
        .find(|(v, _, _)| *v == value)
        .map_or("spectrogram.config.compareLayout.stack", |(_, _, k)| k);
    host.t(key, cx)
}

#[cfg(test)]
mod tests {
    use rv_core::TabRecord;
    use rv_plugin_api::{MenuContext, decode_state};

    use super::*;

    fn record(run_id: &str, config: SpectrogramConfig) -> TabRecord {
        TabRecord {
            id: "tab".to_owned(),
            plugin: LIVE_ID.to_owned(),
            run_id: run_id.to_owned(),
            title: None,
            state: encode_state(&LiveSpectrogramState { config }),
        }
    }

    #[test]
    fn module_registers_live_and_track_entries_with_distinct_scopes() {
        let plugin_module = module();
        assert_eq!(plugin_module.id(), "spectrogram");
        assert_eq!(plugin_module.name_key(), "spectrogram.name");
        assert!(plugin_module.settings_pages().is_empty());
        assert_eq!(plugin_module.entries().len(), 2);

        let live = plugin_module.entries()[0].manifest();
        assert_eq!(live.id, "spectrogram.live");
        assert_eq!(live.module_id, "spectrogram");
        assert_eq!(live.name_key, "spectrogram.live.name");
        assert_eq!(live.icon, IconName::ChartArea);
        assert_eq!(live.category, PluginCategory::Analyze);
        assert_eq!(live.selection, SelectionScope::Any);
        let launcher = live.launcher.expect("live entry has launcher");
        assert_eq!(launcher.run_id, "live");
        assert_eq!(launcher.command_label_key, "spectrogram.command.open");
        assert_eq!(
            live.surface,
            SurfaceKind::CanvasBlock {
                default_span: (20, 16),
            }
        );
        assert_eq!(live.min_size, size(px(220.), px(140.)));
        assert!(live.menu_items.is_empty());
        assert!(live.commands.is_empty());

        let track = plugin_module.entries()[1].manifest();
        assert_eq!(track.id, "spectrogram.track");
        assert_eq!(track.module_id, "spectrogram");
        assert_eq!(track.name_key, "spectrogram.track.name");
        assert_eq!(track.icon, IconName::ChartArea);
        assert_eq!(track.category, PluginCategory::Analyze);
        assert_eq!(track.selection, SelectionScope::SingleOrMulti);
        assert!(track.launcher.is_none());
        assert_eq!(
            track.surface,
            SurfaceKind::ToolWindow {
                default_size: size(px(780.), px(520.)),
            }
        );
        assert_eq!(track.min_size, size(px(460.), px(340.)));
        assert_eq!(track.menu_items.len(), 1);
        assert_eq!(track.menu_items[0].id, "inspect");
        assert_eq!(track.menu_items[0].group, MenuGroup::View);
        assert_eq!(track.menu_items[0].order, 20);
        assert!((track.menu_items[0].enabled)(&MenuContext {
            track_ids: vec![7],
            worklist_id: None,
            row_has_cover: false,
        }));
        assert_eq!(track.commands.len(), 1);
        assert_eq!(track.commands[0].id, "inspect");
        assert_eq!(track.commands[0].selection, SelectionScope::SingleOrMulti);
        assert!(!track.commands[0].hidden);
    }

    #[test]
    fn live_and_inspect_plans_canonicalize_and_truncate_before_run_id() {
        let live_plan = plan_live_default();
        assert_eq!(live_plan.run_id, "live");
        assert_eq!(live_plan.title, None);
        assert!(live_plan.state.get("follow").is_none());
        assert_eq!(
            decode_state::<LiveSpectrogramState>(&live_plan.state),
            LiveSpectrogramState::default()
        );

        assert!(plan_track_inspect(&[], |_| None, |n| format!("{n}")).is_none());
        assert!(plan_track_inspect(&[0, -3], |_| None, |n| format!("{n}")).is_none());

        let single = plan_track_inspect(
            &[42],
            |id| Some(format!("Track {id}")),
            |count| format!("{count} Spectrograms"),
        )
        .expect("single track plan");
        assert_eq!(single.truncated_max, None);
        assert_eq!(single.plan.run_id, "tracks:42");
        assert_eq!(single.plan.title.as_deref(), Some("Track 42"));
        assert!(single.plan.state.get("follow").is_none());
        assert_eq!(
            decode_state::<TrackSpectrogramState>(&single.plan.state),
            TrackSpectrogramState {
                track_ids: vec![42],
                config: SpectrogramConfig::default(),
            }
        );

        let permuted = plan_track_inspect(
            &[9, 0, 3, 9, -2],
            |_| None,
            |count| format!("{count} Spectrograms"),
        )
        .expect("permuted plan");
        let sorted = plan_track_inspect(&[3, 9], |_| None, |count| format!("{count} Spectrograms"))
            .expect("sorted plan");
        assert_eq!(permuted.truncated_max, None);
        assert_eq!(permuted.plan.run_id, "tracks:3,9");
        assert_eq!(sorted.plan.run_id, "tracks:3,9");
        assert_eq!(permuted.plan.title.as_deref(), Some("2 Spectrograms"));

        let over_cap = plan_track_inspect(
            &[10, 2, 8, 4, 6, 1, 7, 3],
            |_| None,
            |count| format!("{count} Spectrograms"),
        )
        .expect("truncated plan");
        assert_eq!(over_cap.truncated_max, Some(MAX_COMPARE_TRACKS));
        assert_eq!(over_cap.plan.run_id, "tracks:1,2,4,6,8,10");
        assert_eq!(
            decode_state::<TrackSpectrogramState>(&over_cap.plan.state).track_ids,
            vec![10, 2, 8, 4, 6, 1]
        );
        assert_eq!(over_cap.plan.title.as_deref(), Some("6 Spectrograms"));
    }

    #[test]
    fn only_run_id_changes_remount_the_tab() {
        let plugin_module = module();
        let entry = &plugin_module.entries()[0];
        let base = SpectrogramConfig::default();
        let mut recolored = base;
        recolored.palette = rv_core::SpectrogramPaletteChoice::Magma;

        assert!(!entry.tab_subject_changed(&record("live", base), &record("live", recolored)));
        assert!(entry.tab_subject_changed(&record("live", base), &record("tracks:4,9", base)));
    }
}
