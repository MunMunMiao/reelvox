#![forbid(unsafe_code)]
//! Offline Spek-style acoustic spectrogram analyzer and multi-track comparator plugin.

use rv_ui_kit::components::MonoSwitch;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext, Context, Pixels, SharedString, WeakEntity, Window, px,
    size,
};
use rv_audio::{SpectrogramChannelMode, SpectrogramFreqScale, SpectrogramTimeAlign, WindowKind};
use rv_core::{DockZoneId, SpectrogramPaletteChoice, dedup_ids};
use rv_plugin_api::realtime::{analyzer_config_popover, config_row};
use rv_plugin_api::tasks::spawn_blocking;
use rv_plugin_api::{
    CommandContribution, Invocation, MenuContribution, MenuGroup, MenuItemAction, NewTab, Plugin,
    PluginCategory, PluginHost, PluginManifest, decode_state, encode_state, track_set_key,
};
use rv_ui_kit::components::{MonoButton, MonoButtonSize, ToastTone, compact_select_end};
use rv_ui_kit::theme::MonoTheme;

use crate::export::ExportTrackMeta;
use crate::state::{effective_channel_mode, resolve_compare_pair};

mod colormap;
mod export;
mod render;
mod state;
mod view;

pub use state::{CompareLayout, SpectrogramConfig, SpectrogramTabState};
pub use view::SpectrogramView;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    pub use crate::state::{CompareLayout, SpectrogramConfig, SpectrogramTabState};
    pub use crate::view::SpectrogramView;
    pub use crate::{ExportSink, set_export_sink_for_test};
}

/// Plugin id used by the dock and the command palette.
pub const ID: &str = "spectrogram";
const MIN_WIDTH: Pixels = px(220.);
const MIN_HEIGHT: Pixels = px(160.);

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

struct Spectrogram(PluginManifest);

/// Create the built-in offline spectrogram analyzer plugin.
pub fn plugin() -> Rc<dyn Plugin> {
    Rc::new(Spectrogram(PluginManifest {
        id: ID,
        name_key: "spectrogram.name",
        icon: IconName::ChartArea,
        category: PluginCategory::Analyze,
        new_tab_command: Some("open"),
        default_zone: DockZoneId::Bottom,
        min_size: size(MIN_WIDTH, MIN_HEIGHT),
        menu_items: vec![MenuContribution {
            id: "inspect",
            group: MenuGroup::View,
            order: 20,
            label_key: |_| "spectrogram.menu.inspect",
            enabled: |context| !context.track_ids.is_empty(),
            action: MenuItemAction::Command("inspect"),
        }],
        commands: vec![CommandContribution {
            id: "open",
            label_key: "spectrogram.command.open",
            keywords: &["spectrogram", "spek", "frequency", "lossless", "fft"],
            shortcuts: &[],
            native_menu: None,
            needs_selection: false,
        }],
        settings_pages: vec![],
    }))
}

impl Plugin for Spectrogram {
    fn manifest(&self) -> &PluginManifest {
        &self.0
    }

    fn create_view(
        &self,
        tab_id: SharedString,
        host: PluginHost,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| view::SpectrogramView::new(tab_id, host, cx))
            .into()
    }

    fn tab_subject_changed(
        &self,
        previous: &rv_core::TabRecord,
        current: &rv_core::TabRecord,
    ) -> bool {
        let previous: state::SpectrogramTabState = decode_state(&previous.state);
        let current: state::SpectrogramTabState = decode_state(&current.state);
        previous.follow != current.follow || previous.track_ids != current.track_ids
    }

    fn run_command(&self, command: &str, invocation: Invocation, host: &PluginHost, cx: &mut App) {
        let mut state = state::SpectrogramTabState::default();
        let (existing, title) = match command {
            "open" => {
                state.follow = true;
                (
                    host.find_tab::<state::SpectrogramTabState>(ID, cx, |tab| tab.follow),
                    Some(host.t("spectrogram.tab.following", cx)),
                )
            }
            "inspect" if !invocation.track_ids.is_empty() => {
                let mut ids = dedup_ids(&invocation.track_ids);
                let truncated = ids.len() > state::MAX_COMPARE_TRACKS;
                if truncated {
                    ids.truncate(state::MAX_COMPARE_TRACKS);
                }
                let key = track_set_key(&ids);
                state.track_ids = ids.clone();
                if truncated {
                    host.services().push_toast(
                        host.t_args(
                            "spectrogram.toast.maxTracks",
                            &[("max", &state::MAX_COMPARE_TRACKS.to_string())],
                            cx,
                        ),
                        ToastTone::Info,
                        cx,
                    );
                }
                let title = (ids.len() > 1).then(|| {
                    host.t_args(
                        "spectrogram.tab.count",
                        &[("count", &ids.len().to_string())],
                        cx,
                    )
                });
                (
                    host.find_tab::<state::SpectrogramTabState>(ID, cx, |tab| {
                        !tab.follow && track_set_key(&tab.track_ids) == key
                    }),
                    title,
                )
            }
            _ => return,
        };
        if let Some(id) = existing {
            host.services().focus_tab(&id, cx);
        } else {
            host.services().open_tab(
                ID,
                NewTab {
                    title,
                    state: encode_state(&state),
                    zone: None,
                },
                cx,
            );
        }
    }
}

impl SpectrogramView {
    fn sample_db(&self, track_index: usize, lane: usize, time_norm: f64, hz: f32) -> Option<f32> {
        let data = self.slots.get(track_index)?.data.as_deref()?;
        let mode = effective_channel_mode(&self.state.config, self.slots.len());
        let time_norm = time_norm.clamp(0.0, 1.0);
        let (time_sec, total) = match self.state.config.time_align {
            SpectrogramTimeAlign::Normalized => (time_norm, Some(1.0)),
            SpectrogramTimeAlign::Seconds => {
                let aligned = self.aligned_duration().max(1.0e-9);
                (time_norm * aligned, Some(aligned))
            }
        };
        data.sample_db(
            mode,
            lane,
            time_sec,
            hz,
            total,
            self.state.config.time_align,
        )
    }

    pub(crate) fn probe_text(&self, cx: &App) -> String {
        let Some(hover) = self.hover else {
            return self.host.t("spectrogram.probe.idle", cx);
        };
        let config = &self.state.config;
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
        if compare
            && matches!(
                config.compare_layout,
                CompareLayout::Wipe | CompareLayout::Diff
            )
        {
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
        }
    }

    pub(crate) fn header_readout(&self, compact: bool, cx: &App) -> String {
        if self.slots.is_empty() {
            return self.host.t("spectrogram.empty.title", cx);
        }
        let title = if self.state.follow {
            self.host.t("spectrogram.tab.following", cx)
        } else if self.slots.len() > 1 {
            self.host.t_args(
                "spectrogram.tab.count",
                &[("count", &self.slots.len().to_string())],
                cx,
            )
        } else {
            self.slots[0].display_title(&self.host, cx)
        };
        let mut parts = vec![title];
        if self.slots.len() > 1 {
            parts.push(layout_label(
                &self.host,
                self.state.config.compare_layout,
                cx,
            ));
        }
        if !compact && let Some(slot) = self.slots.first() {
            let specs = slot.specs(self.state.config.show_diagnostics, &self.host, cx);
            if !specs.is_empty() {
                parts.push(specs);
            }
        }
        parts.join(" · ")
    }

    pub(crate) fn export_png(&mut self, cx: &mut Context<Self>) {
        let show_diagnostics = self.state.config.show_diagnostics;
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
        let config = self.state.config;
        let viewport = self.viewport;
        let wipe_pos = self.wipe_pos;
        let theme = self.host.services().theme(cx);
        let compare = self.slots.len() >= 2;
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let light_theme = config.is_light_plot(theme.is_dark, diff);
        let header_title = self.header_readout(false, cx);
        let base = tracks
            .first()
            .map_or_else(|| "spectrogram".to_owned(), |track| track.title.clone());
        let default_name = export::sanitize_export_filename(&base);
        let host = self.host.clone();

        #[cfg(any(test, feature = "test-support"))]
        {
            if let Some(sink) = crate::export_sink_for_test() {
                spawn_blocking(
                    &host,
                    cx,
                    move || -> Result<(), String> {
                        let image = export::render_export_png_image(
                            &tracks,
                            &config,
                            &viewport,
                            wipe_pos,
                            light_theme,
                            &header_title,
                        );
                        let bytes = export::encode_png_bytes(&image)?;
                        sink(default_name, bytes);
                        Ok(())
                    },
                    move |view, result, cx| view.export_finished(result, cx),
                );
                return;
            }
        }

        if !self.host.services().native_dialogs_enabled(cx) {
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
                    light_theme,
                    &header_title,
                );
                let bytes = export::encode_png_bytes(&image)?;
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

    fn config_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let view = cx.entity().downgrade();
        let theme = self.host.services().theme(cx);
        let tab = self.tab_id.as_ref();
        let config = &self.state.config;
        let mut rows: Vec<AnyElement> = Vec::new();

        let palettes = [
            SpectrogramPaletteChoice::Spek,
            SpectrogramPaletteChoice::Magma,
            SpectrogramPaletteChoice::Viridis,
            SpectrogramPaletteChoice::Inferno,
            SpectrogramPaletteChoice::Mono,
            SpectrogramPaletteChoice::DarkScope,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = palette_parts(value);
            choice(
                format!("spectrogram-{tab}-opt-palette-{slug}"),
                self.host.t(key, cx),
                value,
                config.palette,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-palette"),
            self.host.t(palette_parts(config.palette).0, cx),
            palettes,
            |this, value, cx| this.edit(cx, move |config| config.palette = value),
            self.host.t("spectrogram.config.palette", cx),
            theme,
            cx,
        ));

        let floors = [-90, -120, -140]
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrogram-{tab}-opt-floor-{value}"),
                    format!("{value} dB"),
                    value,
                    config.floor_db,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-floor"),
            format!("{} dB", config.floor_db),
            floors,
            |this, value, cx| this.edit(cx, move |config| config.floor_db = value),
            self.host.t("spectrogram.config.floorDb", cx),
            theme,
            cx,
        ));

        let ceilings = [0, -12]
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrogram-{tab}-opt-ceiling-{value}"),
                    format!("{value} dB"),
                    value,
                    config.ceiling_db,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-ceiling"),
            format!("{} dB", config.ceiling_db),
            ceilings,
            |this, value, cx| this.edit(cx, move |config| config.ceiling_db = value),
            self.host.t("spectrogram.config.ceilingDb", cx),
            theme,
            cx,
        ));

        let grid_label = self.host.t("spectrogram.config.showGrid", cx);
        let grid_view = view.clone();
        rows.push(switch_row(
            format!("spectrogram-{tab}-grid"),
            grid_label,
            config.show_grid,
            move |checked, _, cx| {
                let _ = grid_view.update(cx, |this, cx| {
                    this.edit(cx, move |config| config.show_grid = checked);
                });
            },
            theme,
            cx,
        ));

        let guides_label = self.host.t("spectrogram.config.showCutoffGuides", cx);
        let guides_view = view.clone();
        rows.push(switch_row(
            format!("spectrogram-{tab}-guides"),
            guides_label,
            config.show_cutoff_guides,
            move |checked, _, cx| {
                let _ = guides_view.update(cx, |this, cx| {
                    this.edit(cx, move |config| config.show_cutoff_guides = checked);
                });
            },
            theme,
            cx,
        ));

        let diagnostics_label = self.host.t("spectrogram.config.showDiagnostics", cx);
        let diagnostics_view = view.clone();
        rows.push(switch_row(
            format!("spectrogram-{tab}-diag"),
            diagnostics_label,
            config.show_diagnostics,
            move |checked, _, cx| {
                let _ = diagnostics_view.update(cx, |this, cx| {
                    this.edit(cx, move |config| config.show_diagnostics = checked);
                });
            },
            theme,
            cx,
        ));

        let scales = [
            SpectrogramFreqScale::Linear,
            SpectrogramFreqScale::Log,
            SpectrogramFreqScale::Mel,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = scale_parts(value);
            choice(
                format!("spectrogram-{tab}-opt-scale-{slug}"),
                self.host.t(key, cx),
                value,
                config.freq_scale,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-scale"),
            self.host.t(scale_parts(config.freq_scale).0, cx),
            scales,
            |this, value, cx| this.edit(cx, move |config| config.freq_scale = value),
            self.host.t("spectrogram.config.freqScale", cx),
            theme,
            cx,
        ));

        let fft_sizes = [1024usize, 2048, 4096, 8192]
            .into_iter()
            .map(|value| {
                choice(
                    format!("spectrogram-{tab}-opt-fft-{value}"),
                    value.to_string(),
                    value,
                    config.fft_size,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-fft"),
            config.fft_size.to_string(),
            fft_sizes,
            |this, value, cx| this.edit(cx, move |config| config.fft_size = value),
            self.host.t("spectrogram.config.fftSize", cx),
            theme,
            cx,
        ));

        let windows = [
            WindowKind::Hann,
            WindowKind::BlackmanHarris,
            WindowKind::Hamming,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = window_parts(value);
            choice(
                format!("spectrogram-{tab}-opt-window-{slug}"),
                self.host.t(key, cx),
                value,
                config.window,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-window"),
            self.host.t(window_parts(config.window).0, cx),
            windows,
            |this, value, cx| this.edit(cx, move |config| config.window = value),
            self.host.t("spectrogram.config.window", cx),
            theme,
            cx,
        ));

        let channels = [
            SpectrogramChannelMode::Combined,
            SpectrogramChannelMode::SplitChannels,
            SpectrogramChannelMode::Left,
            SpectrogramChannelMode::Right,
            SpectrogramChannelMode::Mid,
            SpectrogramChannelMode::Side,
        ]
        .into_iter()
        .map(|value| {
            let (key, slug) = channel_parts(value);
            choice(
                format!("spectrogram-{tab}-opt-channels-{slug}"),
                self.host.t(key, cx),
                value,
                config.channel_mode,
            )
        })
        .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-channels"),
            self.host.t(channel_parts(config.channel_mode).0, cx),
            channels,
            |this, value, cx| this.edit(cx, move |config| config.channel_mode = value),
            self.host.t("spectrogram.config.channelMode", cx),
            theme,
            cx,
        ));

        let max_freq_values = [false, true]
            .into_iter()
            .map(|value| {
                let (key, slug) = max_freq_parts(value);
                choice(
                    format!("spectrogram-{tab}-opt-max-freq-{slug}"),
                    self.host.t(key, cx),
                    value,
                    config.cap_24khz,
                )
            })
            .collect();
        rows.push(select_row(
            view.clone(),
            format!("spectrogram-{tab}-max-freq"),
            self.host.t(max_freq_parts(config.cap_24khz).0, cx),
            max_freq_values,
            |this, value, cx| this.edit(cx, move |config| config.cap_24khz = value),
            self.host.t("spectrogram.config.maxFreq", cx),
            theme,
            cx,
        ));

        if self.slots.len() >= 2 {
            let layouts = [
                CompareLayout::Stack,
                CompareLayout::SideBySide,
                CompareLayout::Wipe,
                CompareLayout::Diff,
            ]
            .into_iter()
            .map(|value| {
                let (key, slug) = layout_parts(value);
                choice(
                    format!("spectrogram-{tab}-opt-compare-layout-{slug}"),
                    self.host.t(key, cx),
                    value,
                    config.compare_layout,
                )
            })
            .collect();
            rows.push(select_row(
                view.clone(),
                format!("spectrogram-{tab}-compare-layout"),
                self.host.t(layout_parts(config.compare_layout).0, cx),
                layouts,
                |this, value, cx| this.edit(cx, move |config| config.compare_layout = value),
                self.host.t("spectrogram.config.compareLayout", cx),
                theme,
                cx,
            ));

            let aligns = [
                SpectrogramTimeAlign::Seconds,
                SpectrogramTimeAlign::Normalized,
            ]
            .into_iter()
            .map(|value| {
                let (key, slug) = align_parts(value);
                choice(
                    format!("spectrogram-{tab}-opt-time-align-{slug}"),
                    self.host.t(key, cx),
                    value,
                    config.time_align,
                )
            })
            .collect();
            rows.push(select_row(
                view.clone(),
                format!("spectrogram-{tab}-time-align"),
                self.host.t(align_parts(config.time_align).0, cx),
                aligns,
                |this, value, cx| this.edit(cx, move |config| config.time_align = value),
                self.host.t("spectrogram.config.timeAlign", cx),
                theme,
                cx,
            ));
        }

        if self.slots.len() >= 3 {
            let track_options =
                |current: usize, prefix: &str| -> Vec<(String, String, usize, bool)> {
                    (0..self.slots.len())
                        .map(|index| {
                            let label = self.slots.get(index).map_or_else(
                                || format!("#{index}"),
                                |slot| slot.display_title(&self.host, cx),
                            );
                            choice(
                                format!("spectrogram-{tab}-opt-{prefix}-{index}"),
                                label,
                                index,
                                current,
                            )
                        })
                        .collect()
                };
            let current_a = self
                .slots
                .get(config.compare_a)
                .map_or_else(|| "A".to_owned(), |slot| slot.display_title(&self.host, cx));
            rows.push(select_row(
                view.clone(),
                format!("spectrogram-{tab}-compare-a"),
                current_a,
                track_options(config.compare_a, "compare-a"),
                |this, value, cx| this.edit(cx, move |config| config.compare_a = value),
                self.host.t("spectrogram.config.compareA", cx),
                theme,
                cx,
            ));
            let current_b = self
                .slots
                .get(config.compare_b)
                .map_or_else(|| "B".to_owned(), |slot| slot.display_title(&self.host, cx));
            rows.push(select_row(
                view.clone(),
                format!("spectrogram-{tab}-compare-b"),
                current_b,
                track_options(config.compare_b, "compare-b"),
                |this, value, cx| this.edit(cx, move |config| config.compare_b = value),
                self.host.t("spectrogram.config.compareB", cx),
                theme,
                cx,
            ));
        }

        rows
    }

    pub(crate) fn config_popover(
        &self,
        cx: &mut Context<Self>,
        theme: &MonoTheme,
        view: &WeakEntity<Self>,
    ) -> AnyElement {
        let rows = self.config_rows(cx);
        let reset_view = view.clone();
        let close_view = view.clone();
        analyzer_config_popover(
            format!("spectrogram-{}-config", self.tab_id),
            self.host.t("spectrogram.config.title", cx),
            format!("spectrogram-{}-reset", self.tab_id),
            self.host.t("spectrogram.config.reset", cx),
            move |_, cx| {
                let _ = reset_view.update(cx, |this, cx| this.reset_defaults(cx));
            },
            move |_, cx| {
                let _ = close_view.update(cx, |this, cx| {
                    this.config_open = false;
                    cx.notify();
                });
            },
            rows,
            theme,
            cx,
        )
    }
}

fn select_row<T, F>(
    view: WeakEntity<SpectrogramView>,
    trigger_id: String,
    current_label: String,
    options: Vec<(String, String, T, bool)>,
    on_select: F,
    label: String,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement
where
    T: Copy + 'static,
    F: Fn(&mut SpectrogramView, T, &mut Context<SpectrogramView>) + 'static,
{
    let trigger = MonoButton::new(SharedString::from(trigger_id), current_label)
        .size(MonoButtonSize::Xs)
        .build(&theme, cx);
    let control = compact_select_end(trigger, options, theme, move |value, cx| {
        let _ = view.update(cx, |this, cx| on_select(this, value, cx));
    });
    config_row(label, control, &theme, cx)
}

fn switch_row<F>(
    id: String,
    label: String,
    checked: bool,
    on_change: F,
    theme: MonoTheme,
    cx: &App,
) -> AnyElement
where
    F: Fn(bool, &mut Window, &mut App) + 'static,
{
    let switch = MonoSwitch::new(SharedString::from(id), theme)
        .small()
        .checked(checked)
        .accessibility_label(SharedString::from(label.clone()))
        .on_click(move |checked: &bool, window, cx| on_change(*checked, window, cx));
    config_row(label, switch, &theme, cx)
}

fn choice<T: Copy + PartialEq>(
    id: String,
    label: String,
    value: T,
    current: T,
) -> (String, String, T, bool) {
    (id, label, value, value == current)
}

fn palette_parts(value: SpectrogramPaletteChoice) -> (&'static str, &'static str) {
    match value {
        SpectrogramPaletteChoice::Spek => ("spectrogram.config.palette.spek", "spek"),
        SpectrogramPaletteChoice::Magma => ("spectrogram.config.palette.magma", "magma"),
        SpectrogramPaletteChoice::Viridis => ("spectrogram.config.palette.viridis", "viridis"),
        SpectrogramPaletteChoice::Inferno => ("spectrogram.config.palette.inferno", "inferno"),
        SpectrogramPaletteChoice::Mono => ("spectrogram.config.palette.mono", "mono"),
        SpectrogramPaletteChoice::DarkScope => {
            ("spectrogram.config.palette.darkScope", "darkScope")
        }
    }
}

fn scale_parts(value: SpectrogramFreqScale) -> (&'static str, &'static str) {
    match value {
        SpectrogramFreqScale::Linear => ("spectrogram.config.freqScale.linear", "linear"),
        SpectrogramFreqScale::Log => ("spectrogram.config.freqScale.log", "log"),
        SpectrogramFreqScale::Mel => ("spectrogram.config.freqScale.mel", "mel"),
    }
}

fn window_parts(value: WindowKind) -> (&'static str, &'static str) {
    match value {
        WindowKind::Hann => ("spectrogram.config.window.hann", "hann"),
        WindowKind::BlackmanHarris => {
            ("spectrogram.config.window.blackmanHarris", "blackmanHarris")
        }
        WindowKind::Hamming => ("spectrogram.config.window.hamming", "hamming"),
    }
}

fn channel_parts(value: SpectrogramChannelMode) -> (&'static str, &'static str) {
    match value {
        SpectrogramChannelMode::Combined => ("spectrogram.config.channelMode.combined", "combined"),
        SpectrogramChannelMode::SplitChannels => (
            "spectrogram.config.channelMode.splitChannels",
            "splitChannels",
        ),
        SpectrogramChannelMode::Left => ("spectrogram.config.channelMode.left", "left"),
        SpectrogramChannelMode::Right => ("spectrogram.config.channelMode.right", "right"),
        SpectrogramChannelMode::Mid => ("spectrogram.config.channelMode.mid", "mid"),
        SpectrogramChannelMode::Side => ("spectrogram.config.channelMode.side", "side"),
    }
}

fn max_freq_parts(value: bool) -> (&'static str, &'static str) {
    if value {
        ("spectrogram.config.maxFreq.cap24k", "cap24k")
    } else {
        ("spectrogram.config.maxFreq.auto", "auto")
    }
}

fn layout_parts(value: CompareLayout) -> (&'static str, &'static str) {
    match value {
        CompareLayout::Stack => ("spectrogram.config.compareLayout.stack", "stack"),
        CompareLayout::SideBySide => ("spectrogram.config.compareLayout.sideBySide", "sideBySide"),
        CompareLayout::Wipe => ("spectrogram.config.compareLayout.wipe", "wipe"),
        CompareLayout::Diff => ("spectrogram.config.compareLayout.diff", "diff"),
    }
}

fn align_parts(value: SpectrogramTimeAlign) -> (&'static str, &'static str) {
    match value {
        SpectrogramTimeAlign::Seconds => ("spectrogram.config.timeAlign.seconds", "seconds"),
        SpectrogramTimeAlign::Normalized => {
            ("spectrogram.config.timeAlign.normalized", "normalized")
        }
    }
}

fn layout_label(host: &PluginHost, value: CompareLayout, cx: &App) -> String {
    host.t(layout_parts(value).0, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(tab_state: &state::SpectrogramTabState) -> rv_core::TabRecord {
        rv_core::TabRecord {
            id: "tab".to_owned(),
            plugin: ID.to_owned(),
            title: None,
            state: encode_state(tab_state),
        }
    }

    #[test]
    fn manifest_matches_the_spectrogram_contract() {
        let plugin = plugin();
        let manifest = plugin.manifest();
        assert_eq!(manifest.id, "spectrogram");
        assert_eq!(manifest.name_key, "spectrogram.name");
        assert_eq!(manifest.icon, IconName::ChartArea);
        assert_eq!(manifest.category, PluginCategory::Analyze);
        assert_eq!(manifest.new_tab_command, Some("open"));
        assert_eq!(manifest.default_zone, DockZoneId::Bottom);
        assert!(manifest.settings_pages.is_empty());
        assert_eq!(manifest.menu_items.len(), 1);
        assert_eq!(manifest.menu_items[0].id, "inspect");
        assert_eq!(manifest.menu_items[0].group, MenuGroup::View);
        assert_eq!(manifest.menu_items[0].order, 20);
        assert_eq!(manifest.commands.len(), 1);
        assert_eq!(manifest.commands[0].id, "open");
    }

    #[test]
    fn only_subject_changes_remount_the_tab() {
        let plugin = plugin();
        let base = state::SpectrogramTabState::default();
        let mut recolored = base.clone();
        recolored.config.palette = rv_core::SpectrogramPaletteChoice::Magma;
        assert!(!plugin.tab_subject_changed(&record(&base), &record(&recolored)));

        let mut selection = base.clone();
        selection.track_ids = vec![4, 9];
        assert!(plugin.tab_subject_changed(&record(&base), &record(&selection)));

        let mut following = base.clone();
        following.follow = true;
        assert!(plugin.tab_subject_changed(&record(&base), &record(&following)));
    }
}
