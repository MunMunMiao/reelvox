//! Shared live model (`Entity<DspSharedModel>`) bound simultaneously to `dsp.studio` and `dsp.window`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Context, Entity, Global, Subscription, WeakEntity};
use rv_app::AppService;
use rv_core::{
    DspChainNode, DspPreset, DspProcessorConfig, DspProcessorKind, DspWorkspaceSettings,
    EqCurvePreset, GraphicEqBandCount, LoudnessNormMode, MAX_PEQ_BANDS, MaxHardwareSampleRate,
    OutputAccessMode, ResamplerRateTarget, SignalPathSnapshot,
};
use rv_dsp::recommended_anti_clip_preamp_db;
use rv_plugin_api::{HostEvent, PluginHost};
use uuid::Uuid;

const DEFAULT_PREAMP_SAMPLE_RATE_HZ: f64 = 48_000.0;
const MAX_DSP_CHAIN_NODES: usize = 32;

#[derive(Default)]
struct DspSharedRegistry {
    by_app: HashMap<usize, WeakEntity<DspSharedModel>>,
}

impl Global for DspSharedRegistry {}

/// Preset name prompt mode active inside the DSP toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetDialogMode {
    /// Saving the first preset when `presets.is_empty()`.
    SaveFirst,
    /// Saving current chain as a brand-new preset (`另存为新预设…`).
    SaveAsNew,
    /// Renaming an existing selected preset (`重命名`).
    Rename { preset_id: String },
}

/// Live shared DSP state entity observed by both `dsp.studio` (canvas block) and `dsp.window`
/// (independent tool window) so parameter edits synchronize across surfaces on the same frame.
pub struct DspSharedModel {
    pub(crate) app: Arc<AppService>,
    pub(crate) workspace: DspWorkspaceSettings,
    pub(crate) output_access_mode: OutputAccessMode,
    pub(crate) device_max_sample_rate_hz: Option<u32>,
    pub(crate) signal_path: Option<SignalPathSnapshot>,
    pub(crate) selected_node_id: Option<String>,
    pub(crate) selected_band: usize,
    pub(crate) dragging_peq: bool,
    pub(crate) preset_dialog: Option<PresetDialogMode>,
    pub(crate) preset_draft_seed: String,
    pub(crate) preset_dialog_seq: u64,
    pub(crate) ir_picker_seed: Option<PathBuf>,
    pub(crate) commit_seq: u64,
    _event_sub: Subscription,
}

rv_core::impl_debug_non_exhaustive!(
    DspSharedModel,
    selected_node_id,
    selected_band,
    preset_dialog,
    commit_seq
);

impl DspSharedModel {
    /// Obtains (or creates) the shared [`Entity<DspSharedModel>`] for `app`.
    pub fn obtain(app: Arc<AppService>, host: &PluginHost, cx: &mut App) -> Entity<Self> {
        let key = Arc::as_ptr(&app) as usize;
        if cx.has_global::<DspSharedRegistry>()
            && let Some(existing) = cx
                .global::<DspSharedRegistry>()
                .by_app
                .get(&key)
                .and_then(WeakEntity::upgrade)
        {
            return existing;
        }
        let events = host.services().events(cx);
        let entity = cx.new(|cx| Self::new(app, events, cx));
        if !cx.has_global::<DspSharedRegistry>() {
            cx.set_global(DspSharedRegistry::default());
        }
        cx.global_mut::<DspSharedRegistry>()
            .by_app
            .insert(key, entity.downgrade());
        entity
    }

    fn new(
        app: Arc<AppService>,
        events: Entity<rv_plugin_api::HostEventBus>,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = app.get_settings().unwrap_or_default();
        let workspace = settings.playback.dsp;
        let output_access_mode = settings.playback.output_access_mode;
        let device_max_sample_rate_hz = compute_max_sample_rate_hz(
            &app,
            settings.playback.output_device_id.as_deref(),
            settings.playback.max_hardware_sample_rate,
        );
        let signal_path = app.transport().state().signal_path;
        let selected_node_id = workspace.nodes.first().map(|node| node.id.clone());

        let event_sub =
            cx.subscribe(
                &events,
                |this: &mut Self, _, event: &HostEvent, cx| match event {
                    HostEvent::DspSettingsChanged => {
                        if !this.dragging_peq
                            && let Ok(settings) = this.app.get_settings()
                        {
                            this.workspace = settings.playback.dsp;
                            this.output_access_mode = settings.playback.output_access_mode;
                            this.device_max_sample_rate_hz = compute_max_sample_rate_hz(
                                &this.app,
                                settings.playback.output_device_id.as_deref(),
                                settings.playback.max_hardware_sample_rate,
                            );
                            this.reconcile_selection();
                            cx.notify();
                        }
                    }
                    HostEvent::PlayerChanged(_) => {
                        this.signal_path = this.app.transport().state().signal_path;
                        if let Ok(settings) = this.app.get_settings() {
                            this.output_access_mode = settings.playback.output_access_mode;
                            this.device_max_sample_rate_hz = compute_max_sample_rate_hz(
                                &this.app,
                                settings.playback.output_device_id.as_deref(),
                                settings.playback.max_hardware_sample_rate,
                            );
                        }
                        cx.notify();
                    }
                    _ => {}
                },
            );

        Self {
            app,
            workspace,
            output_access_mode,
            device_max_sample_rate_hz,
            signal_path,
            selected_node_id,
            selected_band: 0,
            dragging_peq: false,
            preset_dialog: None,
            preset_draft_seed: String::new(),
            preset_dialog_seq: 0,
            ir_picker_seed: None,
            commit_seq: 0,
            _event_sub: event_sub,
        }
    }

    /// Returns a cloned snapshot of the current DSP workspace settings.
    pub fn workspace_snapshot(&self) -> DspWorkspaceSettings {
        self.workspace.clone()
    }

    /// Returns the currently selected [`DspChainNode`], if any.
    pub fn selected_node(&self) -> Option<&DspChainNode> {
        let id = self.selected_node_id.as_deref()?;
        self.workspace.nodes.iter().find(|n| n.id == id)
    }

    /// Returns the currently selected [`DspPreset`], if any.
    pub fn selected_preset(&self) -> Option<&DspPreset> {
        let id = self.workspace.selected_preset_id.as_deref()?;
        self.workspace.presets.iter().find(|p| p.id == id)
    }

    /// Whether the active chain diverges from the currently selected preset.
    pub fn is_preset_dirty(&self) -> bool {
        self.selected_preset()
            .is_some_and(|preset| preset.nodes != self.workspace.nodes)
    }

    /// Whether Bit-Perfect exclusive output has automatically bypassed DSP.
    pub fn bit_perfect_suppressed(&self) -> bool {
        self.output_access_mode == OutputAccessMode::ExclusiveBitPerfect
            || self
                .signal_path
                .as_ref()
                .is_some_and(|sp| sp.dsp_suppressed_by_bit_perfect)
    }

    /// Live gain-reduction readout in dB (`>= 0.0` magnitude of reduction) for `node_id`.
    pub fn gain_reduction_db(&self, node_id: &str) -> f64 {
        self.app
            .dsp_gain_reduction_readouts()
            .into_iter()
            .find(|r| r.node_id == node_id)
            .map(|r| r.gain_reduction_db.abs())
            .unwrap_or(0.0)
    }

    pub fn set_master_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.workspace.enabled = enabled;
        if let Ok(saved) = self.app.set_dsp_master_enabled(enabled) {
            self.workspace = saved;
        }
        self.commit_seq = self.commit_seq.wrapping_add(1);
        cx.notify();
    }

    /// Effective maximum hardware output sample rate in Hz, if known from active device or ceiling.
    pub fn effective_max_sample_rate_hz(&self) -> Option<u32> {
        self.device_max_sample_rate_hz
    }

    /// Reference source sample rate in Hz used when validating integer `2× / 4×` multipliers.
    pub fn source_sample_rate_hz(&self) -> u32 {
        self.signal_path
            .as_ref()
            .and_then(|sp| sp.resampler_active.map(|r| r.from_hz))
            .filter(|&hz| hz > 0)
            .unwrap_or(44_100)
    }

    pub fn select_node(&mut self, node_id: Option<String>, cx: &mut Context<Self>) {
        if self.selected_node_id != node_id {
            self.selected_node_id = node_id;
            self.selected_band = 0;
            self.clamp_selected_band();
            cx.notify();
        }
    }

    /// Selects `node_id` if a matching processor exists in the active chain.
    pub fn select_node_if_exists(&mut self, node_id: &str, cx: &mut Context<Self>) -> bool {
        if self.workspace.nodes.iter().any(|n| n.id == node_id) {
            self.select_node(Some(node_id.to_owned()), cx);
            true
        } else {
            false
        }
    }

    /// Updates a single Graphic EQ band gain (`-12.0..=+12.0 dB`) with optional persistence.
    pub fn set_geq_band_gain(
        &mut self,
        band_idx: usize,
        gain_db: f64,
        commit: bool,
        cx: &mut Context<Self>,
    ) {
        let clamped = (gain_db.clamp(-12.0, 12.0) * 10.0).round() / 10.0;
        self.mutate_selected_processor(commit, cx, |proc| {
            if let DspProcessorConfig::GraphicEq(geq) = proc {
                match geq.band_count {
                    GraphicEqBandCount::Bands10 => {
                        if let Some(slot) = geq.gains_10_db.get_mut(band_idx) {
                            *slot = clamped;
                        }
                    }
                    GraphicEqBandCount::Bands31 => {
                        if geq.gains_31_db.len() != 31 {
                            geq.gains_31_db = geq.curve.gains_31_db();
                        }
                        if let Some(slot) = geq.gains_31_db.get_mut(band_idx) {
                            *slot = clamped;
                        }
                    }
                }
                geq.curve = EqCurvePreset::Custom;
            }
        });
    }

    pub fn add_processor(&mut self, kind: DspProcessorKind, cx: &mut Context<Self>) {
        if self.workspace.nodes.len() >= MAX_DSP_CHAIN_NODES {
            return;
        }
        let id = Uuid::new_v4().to_string();
        let node = DspChainNode::new(id.clone(), kind);
        self.workspace.nodes.push(node);
        self.selected_node_id = Some(id);
        self.selected_band = 0;
        self.persist_workspace(true, cx);
    }

    pub fn toggle_node_enabled(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if let Some(node) = self.workspace.nodes.iter_mut().find(|n| n.id == node_id) {
            node.enabled = !node.enabled;
            self.persist_workspace(true, cx);
        }
    }

    pub fn move_node(&mut self, node_id: &str, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.nodes.iter().position(|n| n.id == node_id) else {
            return;
        };
        let next_index = index as isize + delta;
        if next_index < 0 || next_index as usize >= self.workspace.nodes.len() {
            return;
        }
        self.workspace.nodes.swap(index, next_index as usize);
        self.persist_workspace(true, cx);
    }

    pub fn remove_node(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let Some(index) = self.workspace.nodes.iter().position(|n| n.id == node_id) else {
            return;
        };
        self.workspace.nodes.remove(index);
        if self.selected_node_id.as_deref() == Some(node_id) {
            self.selected_node_id = if self.workspace.nodes.is_empty() {
                None
            } else {
                let clamped = index.min(self.workspace.nodes.len() - 1);
                Some(self.workspace.nodes[clamped].id.clone())
            };
            self.selected_band = 0;
        }
        self.persist_workspace(true, cx);
    }

    pub fn clear_chain(&mut self, cx: &mut Context<Self>) {
        self.workspace.nodes.clear();
        self.selected_node_id = None;
        self.selected_band = 0;
        self.persist_workspace(true, cx);
    }

    pub fn reset_clipping(&mut self, cx: &mut Context<Self>) {
        self.app.reset_dsp_clipping();
        self.signal_path = self.app.transport().state().signal_path;
        cx.notify();
    }

    pub fn load_preset(&mut self, preset_id: &str, cx: &mut Context<Self>) {
        if let Ok(saved) = self.app.load_dsp_preset(preset_id) {
            self.workspace = saved;
            self.selected_node_id = self.workspace.nodes.first().map(|n| n.id.clone());
            self.selected_band = 0;
            self.preset_dialog = None;
            self.commit_seq = self.commit_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn save_selected_preset(&mut self, cx: &mut Context<Self>) {
        if let Ok(saved) = self.app.save_selected_dsp_preset() {
            self.workspace = saved;
            self.commit_seq = self.commit_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn revert_selected_preset(&mut self, cx: &mut Context<Self>) {
        if let Ok(saved) = self.app.revert_selected_dsp_preset() {
            self.workspace = saved;
            self.reconcile_selection();
            self.commit_seq = self.commit_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn delete_selected_preset(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.workspace.selected_preset_id.clone() else {
            return;
        };
        if let Ok(saved) = self.app.delete_dsp_preset(&id) {
            self.workspace = saved;
            self.preset_dialog = None;
            self.commit_seq = self.commit_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn open_preset_dialog(&mut self, mode: PresetDialogMode, cx: &mut Context<Self>) {
        self.preset_draft_seed = match &mode {
            PresetDialogMode::Rename { preset_id } => self
                .workspace
                .presets
                .iter()
                .find(|p| &p.id == preset_id)
                .map(|p| p.name.clone())
                .unwrap_or_default(),
            PresetDialogMode::SaveFirst | PresetDialogMode::SaveAsNew => String::new(),
        };
        self.preset_dialog = Some(mode);
        self.preset_dialog_seq = self.preset_dialog_seq.wrapping_add(1);
        cx.notify();
    }

    pub fn cancel_preset_dialog(&mut self, cx: &mut Context<Self>) {
        if self.preset_dialog.take().is_some() {
            cx.notify();
        }
    }

    pub fn submit_preset_dialog(&mut self, raw_name: &str, cx: &mut Context<Self>) {
        let name = raw_name.trim();
        if name.is_empty() {
            return;
        }
        let Some(mode) = self.preset_dialog.clone() else {
            return;
        };
        let result = match mode {
            PresetDialogMode::SaveFirst | PresetDialogMode::SaveAsNew => {
                self.app.create_dsp_preset(name).map(|(saved, _)| saved)
            }
            PresetDialogMode::Rename { preset_id } => self.app.rename_dsp_preset(&preset_id, name),
        };
        if let Ok(saved) = result {
            self.workspace = saved;
            self.preset_dialog = None;
            self.commit_seq = self.commit_seq.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn mutate_selected_processor(
        &mut self,
        commit: bool,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut DspProcessorConfig),
    ) {
        let Some(selected_id) = self.selected_node_id.clone() else {
            return;
        };
        let Some(node) = self
            .workspace
            .nodes
            .iter_mut()
            .find(|n| n.id == selected_id)
        else {
            return;
        };
        f(&mut node.processor);
        if let DspProcessorConfig::ParametricEq(peq) = &mut node.processor
            && peq.auto_preamp
        {
            peq.preamp_db =
                recommended_anti_clip_preamp_db(&peq.bands, DEFAULT_PREAMP_SAMPLE_RATE_HZ);
        }
        self.clamp_selected_band();
        self.persist_workspace(commit, cx);
    }

    pub fn clamp_selected_band(&mut self) {
        if let Some(DspProcessorConfig::ParametricEq(peq)) =
            self.selected_node().map(|n| &n.processor)
        {
            if peq.bands.is_empty() {
                self.selected_band = 0;
            } else if self.selected_band >= peq.bands.len() {
                self.selected_band = peq.bands.len() - 1;
            }
        } else {
            self.selected_band = 0;
        }
    }

    fn reconcile_selection(&mut self) {
        if let Some(id) = self.selected_node_id.as_deref()
            && !self.workspace.nodes.iter().any(|n| n.id == id)
        {
            self.selected_node_id = self.workspace.nodes.first().map(|n| n.id.clone());
        }
        self.clamp_selected_band();
    }

    pub(crate) fn persist_workspace(&mut self, commit: bool, cx: &mut Context<Self>) {
        if commit {
            if let Ok(saved) = self.app.update_dsp_workspace(self.workspace.clone()) {
                self.workspace = saved;
            }
            self.commit_seq = self.commit_seq.wrapping_add(1);
        } else {
            let _ = self.app.preview_dsp_workspace(&self.workspace);
        }
        cx.notify();
    }
}

fn compute_max_sample_rate_hz(
    app: &AppService,
    output_device_id: Option<&str>,
    ceiling: MaxHardwareSampleRate,
) -> Option<u32> {
    let devices = app.list_audio_output_devices();
    let active = output_device_id
        .and_then(|id| devices.iter().find(|d| d.id == id))
        .or_else(|| devices.iter().find(|d| d.is_system_default))
        .or_else(|| devices.first());
    let dev_max = active.and_then(|d| {
        d.supported_exclusive_rates
            .iter()
            .copied()
            .max()
            .or(d.default_sample_rate)
    });
    match (ceiling.max_hz(), dev_max) {
        (Some(c), Some(d)) => Some(c.min(d)),
        (Some(c), None) => Some(c),
        (None, Some(d)) => Some(d),
        (None, None) => None,
    }
}

/// Catalog localization key for each of the 10 [`DspProcessorKind`]s.
pub(crate) fn processor_title_key(kind: DspProcessorKind) -> &'static str {
    match kind {
        DspProcessorKind::ParametricEq => "dsp.kind.parametricEq",
        DspProcessorKind::GraphicEq => "dsp.kind.graphicEq",
        DspProcessorKind::FirConvolver => "dsp.kind.firConvolver",
        DspProcessorKind::Resampler => "dsp.kind.resampler",
        DspProcessorKind::Crossfeed => "dsp.kind.crossfeed",
        DspProcessorKind::Loudness => "dsp.kind.loudness",
        DspProcessorKind::GainLimiter => "dsp.kind.gainLimiter",
        DspProcessorKind::DynamicCompressor => "dsp.kind.dynamicCompressor",
        DspProcessorKind::StereoMatrix => "dsp.kind.stereoMatrix",
        DspProcessorKind::PitchTempo => "dsp.kind.pitchTempo",
    }
}

/// Compact runtime summary rendered under each node's title in the left chain list.
pub(crate) fn processor_row_summary(
    proc: &DspProcessorConfig,
    host: &PluginHost,
    cx: &App,
) -> String {
    match proc {
        DspProcessorConfig::ParametricEq(cfg) => {
            let count = cfg
                .bands
                .iter()
                .take(MAX_PEQ_BANDS)
                .filter(|b| b.enabled)
                .count();
            format!("{count} bands · {:+.1} dB", cfg.preamp_db)
        }
        DspProcessorConfig::GraphicEq(cfg) => {
            let label = match cfg.band_count {
                GraphicEqBandCount::Bands10 => host.t("dsp.geq.bands10", cx),
                GraphicEqBandCount::Bands31 => host.t("dsp.geq.bands31", cx),
            };
            format!("{label} · {:+.1} dB", cfg.preamp_db)
        }
        DspProcessorConfig::FirConvolver(cfg) => cfg
            .ir_path
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(|name| format!("{name} · {}%", cfg.mix_percent))
            .unwrap_or_else(|| host.t("dsp.ir.none", cx).to_owned()),
        DspProcessorConfig::Resampler(cfg) => match cfg.target {
            ResamplerRateTarget::MaxHardwareInteger => {
                host.t("dsp.resampler.target.maxHw", cx).to_owned()
            }
            ResamplerRateTarget::Integer2x => "2x".to_owned(),
            ResamplerRateTarget::Integer4x => "4x".to_owned(),
            ResamplerRateTarget::Fixed { sample_rate_hz } => {
                format!("{:.1} kHz", f64::from(sample_rate_hz) / 1_000.0)
            }
        },
        DspProcessorConfig::Crossfeed(cfg) => {
            format!(
                "{} Hz · {:.1} dB",
                cfg.cutoff_hz,
                f64::from(cfg.feed_tenths_db) / 10.0
            )
        }
        DspProcessorConfig::Loudness(cfg) => match cfg.mode {
            LoudnessNormMode::Track | LoudnessNormMode::Off => {
                host.t("dsp.loudness.track", cx).to_owned()
            }
            LoudnessNormMode::Album => host.t("dsp.loudness.album", cx).to_owned(),
            LoudnessNormMode::EbuR128Target { target_lufs_tenths } => {
                format!("R128 {:.1} LUFS", f64::from(target_lufs_tenths) / 10.0)
            }
        },
        DspProcessorConfig::GainLimiter(cfg) => {
            format!(
                "{:+.1} dB · {:.1} dBTP",
                cfg.input_gain_db, cfg.ceiling_dbtp
            )
        }
        DspProcessorConfig::DynamicCompressor(cfg) => {
            format!("{:.0} dB · {:.1}:1", cfg.threshold_db, cfg.ratio)
        }
        DspProcessorConfig::StereoMatrix(cfg) => {
            format!("Bal {:+}% · W {}%", cfg.balance_percent, cfg.width_percent)
        }
        DspProcessorConfig::PitchTempo(cfg) => {
            format!("{:.2}x · {:+} st", cfg.speed_factor, cfg.pitch_semitones)
        }
    }
}
