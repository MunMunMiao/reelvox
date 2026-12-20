//! Narrow 10-DSP workstation, signal-chain & on-demand audio forensics methods on [`crate::AppService`] (Decision #30).
//!
//! All `track_forensics` SQL lives in `rv-db::LibraryRepository` (Decision #28).
//! Audio forensics is strictly on-demand (never auto-queued during folder scans or path imports).

use std::collections::{BTreeMap, HashSet};

use rv_audio::recommended_anti_clip_preamp_db;
use rv_core::{
    BackendEvent, DspChainNode, DspPreset, DspProcessorConfig, DspWorkspaceSettings, MAX_PEQ_BANDS,
    PeqBandConfig, RpcErrorPayload, SettingsChangedPayload, SettingsPatch, SignalChainSnapshot,
    TrackForensicsReport, WorklistForensicsOverview,
};
use rv_dsp::DspNodeMeterReadout;
use uuid::Uuid;

use crate::error::{invalid_argument, not_found, rpc};
use crate::forensics_queue::ForensicsJobRecord;
use crate::service::AppService;

const STANDARD_PLAYBACK_RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
const MAX_DSP_CHAIN_NODES: usize = 64;
const MAX_DSP_PRESETS: usize = 64;

fn check_finite_range(value: f64, min: f64, max: f64, label: &str) -> Result<(), RpcErrorPayload> {
    if !value.is_finite() || !(min..=max).contains(&value) {
        Err(invalid_argument(format!(
            "{label}: must be finite and within {min}..={max}"
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn validate_peq_bands(
    bands: &[PeqBandConfig],
    label: &str,
) -> Result<(), RpcErrorPayload> {
    if bands.len() > MAX_PEQ_BANDS {
        return Err(invalid_argument(format!(
            "{label}: must contain at most {MAX_PEQ_BANDS} bands"
        )));
    }
    for (idx, band) in bands.iter().enumerate() {
        check_finite_range(
            band.freq_hz,
            10.0,
            96_000.0,
            &format!("{label}[{idx}].freqHz"),
        )?;
        check_finite_range(band.gain_db, -30.0, 30.0, &format!("{label}[{idx}].gainDb"))?;
        check_finite_range(band.q, 0.05, 50.0, &format!("{label}[{idx}].q"))?;
    }
    Ok(())
}

pub(crate) fn validate_dsp_node(node: &DspChainNode, label: &str) -> Result<(), RpcErrorPayload> {
    if node.id.trim().is_empty() {
        return Err(invalid_argument(format!("{label}.id: must be non-empty")));
    }
    // Validate JSON numeric finiteness and processor-specific ranges.
    let encoded = serde_json::to_value(&node.processor)
        .map_err(|err| invalid_argument(format!("{label}.processor: {err}")))?;
    if contains_null_or_nonfinite(&encoded) {
        return Err(invalid_argument(format!(
            "{label}.processor: contains non-finite numeric parameter"
        )));
    }
    if let DspProcessorConfig::Crossfeed(ref crossfeed) = node.processor {
        let cf_json = serde_json::to_value(crossfeed)
            .map_err(|err| invalid_argument(format!("{label}.crossfeed: {err}")))?;
        if let Some(cutoff_hz) = cf_json.get("cutoffHz").and_then(serde_json::Value::as_u64)
            && !(200..=2_000).contains(&cutoff_hz)
        {
            return Err(invalid_argument(format!(
                "{label}.crossfeed.cutoffHz: must be within 200..=2000"
            )));
        }
        if let Some(feed) = cf_json
            .get("feedTenthsDb")
            .and_then(serde_json::Value::as_u64)
            && !(10..=150).contains(&feed)
        {
            return Err(invalid_argument(format!(
                "{label}.crossfeed.feedTenthsDb: must be within 10..=150"
            )));
        }
        if let Some(feed_db) = cf_json.get("feedDb").and_then(serde_json::Value::as_f64) {
            check_finite_range(feed_db, 1.0, 15.0, &format!("{label}.crossfeed.feedDb"))?;
        }
    }
    validate_processor_json(&encoded, &format!("{label}.processor"))
}

fn contains_null_or_nonfinite(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(num) => num.as_f64().is_none_or(|f| !f.is_finite()),
        serde_json::Value::Array(items) => items.iter().any(contains_null_or_nonfinite),
        serde_json::Value::Object(map) => map.values().any(contains_null_or_nonfinite),
        _ => false,
    }
}

fn validate_processor_json(
    processor: &serde_json::Value,
    label: &str,
) -> Result<(), RpcErrorPayload> {
    let Some(obj) = processor.as_object() else {
        return Ok(());
    };
    if let Some(bands) = obj.get("bands").or_else(|| obj.get("peqBands"))
        && let Ok(parsed_bands) = serde_json::from_value::<Vec<PeqBandConfig>>(bands.clone())
    {
        validate_peq_bands(&parsed_bands, &format!("{label}.bands"))?;
    }
    if let Some(preamp) = obj.get("preampDb").and_then(serde_json::Value::as_f64) {
        check_finite_range(preamp, -120.0, 24.0, &format!("{label}.preampDb"))?;
    }
    if let Some(gain) = obj.get("gainDb").and_then(serde_json::Value::as_f64) {
        check_finite_range(gain, -120.0, 24.0, &format!("{label}.gainDb"))?;
    }
    if let Some(headroom) = obj.get("headroomDb").and_then(serde_json::Value::as_f64) {
        check_finite_range(headroom, -36.0, 0.0, &format!("{label}.headroomDb"))?;
    }
    if let Some(balance) = obj.get("stereoBalance").and_then(serde_json::Value::as_i64)
        && !(-100..=100).contains(&balance)
    {
        return Err(invalid_argument(format!(
            "{label}.stereoBalance: must be within -100..=100"
        )));
    }
    if let Some(mix) = obj.get("mixPercent").and_then(serde_json::Value::as_u64)
        && mix > 100
    {
        return Err(invalid_argument(format!(
            "{label}.mixPercent: must be within 0..=100"
        )));
    }
    if let Some(trim) = obj.get("gainTrimDb").and_then(serde_json::Value::as_f64) {
        check_finite_range(trim, -36.0, 24.0, &format!("{label}.gainTrimDb"))?;
    }
    if let Some(ratio) = obj.get("ratio").and_then(serde_json::Value::as_f64) {
        check_finite_range(ratio, 1.0, 100.0, &format!("{label}.ratio"))?;
    }
    if let Some(ceiling) = obj.get("ceilingDb").and_then(serde_json::Value::as_f64) {
        check_finite_range(ceiling, -36.0, 0.0, &format!("{label}.ceilingDb"))?;
    }
    Ok(())
}

pub(crate) fn validate_dsp_nodes(
    nodes: &[DspChainNode],
    label: &str,
) -> Result<(), RpcErrorPayload> {
    if nodes.len() > MAX_DSP_CHAIN_NODES {
        return Err(invalid_argument(format!(
            "{label}: must contain at most {MAX_DSP_CHAIN_NODES} nodes"
        )));
    }
    let mut seen_ids = HashSet::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        validate_dsp_node(node, &format!("{label}[{idx}]"))?;
        if !seen_ids.insert(node.id.as_str()) {
            return Err(invalid_argument(format!(
                "{label}[{idx}].id: duplicate node id '{}'",
                node.id
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_dsp_preset(preset: &DspPreset, label: &str) -> Result<(), RpcErrorPayload> {
    if preset.id.trim().is_empty() {
        return Err(invalid_argument(format!("{label}.id: must be non-empty")));
    }
    if preset.name.trim().is_empty() {
        return Err(invalid_argument(format!("{label}.name: must be non-empty")));
    }
    validate_dsp_nodes(&preset.nodes, &format!("{label}.nodes"))
}

pub(crate) fn validate_dsp_workspace(
    settings: &DspWorkspaceSettings,
) -> Result<(), RpcErrorPayload> {
    validate_dsp_nodes(&settings.nodes, "dsp.nodes")?;
    if settings.presets.len() > MAX_DSP_PRESETS {
        return Err(invalid_argument(format!(
            "dsp.presets: must contain at most {MAX_DSP_PRESETS} presets"
        )));
    }
    let mut seen_preset_ids = HashSet::with_capacity(settings.presets.len());
    for (idx, preset) in settings.presets.iter().enumerate() {
        validate_dsp_preset(preset, &format!("dsp.presets[{idx}]"))?;
        if !seen_preset_ids.insert(preset.id.as_str()) {
            return Err(invalid_argument(format!(
                "dsp.presets[{idx}].id: duplicate preset id '{}'",
                preset.id
            )));
        }
    }
    if let Some(selected_id) = settings.selected_preset_id.as_deref()
        && selected_id.trim().is_empty()
    {
        return Err(invalid_argument(
            "dsp.selectedPresetId: must be non-empty when present",
        ));
    }
    Ok(())
}

/// Computes the worst-case safe anti-clipping preamp across standard playback sample rates
/// (`44.1 kHz`, `48 kHz`, `96 kHz`, `192 kHz`), skipping bands with `freq_hz >= sr * 0.475`.
pub(crate) fn worst_case_anti_clip_preamp_db(bands: &[PeqBandConfig]) -> f64 {
    let mut worst = 0.0_f64;
    for sr in STANDARD_PLAYBACK_RATES {
        let applicable: Vec<PeqBandConfig> = bands
            .iter()
            .copied()
            .filter(|band| band.enabled && band.freq_hz < sr * 0.475)
            .collect();
        let candidate = recommended_anti_clip_preamp_db(&applicable, sr);
        if candidate < worst {
            worst = candidate;
        }
    }
    worst
}

fn sanitize_peq_anti_clip(nodes: &mut [DspChainNode]) {
    for node in nodes {
        let Ok(mut val) = serde_json::to_value(&node.processor) else {
            continue;
        };
        let Some(obj) = val.as_object_mut() else {
            continue;
        };
        let Some(bands_val) = obj.get("bands").or_else(|| obj.get("peqBands")).cloned() else {
            continue;
        };
        let Ok(bands) = serde_json::from_value::<Vec<PeqBandConfig>>(bands_val) else {
            continue;
        };
        let worst_preamp = worst_case_anti_clip_preamp_db(&bands);
        let auto_preamp = obj
            .get("autoPreamp")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let current_preamp = obj
            .get("preampDb")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0);
        if (auto_preamp || (worst_preamp < 0.0 && current_preamp > worst_preamp))
            && obj.contains_key("preampDb")
        {
            obj.insert("preampDb".to_owned(), serde_json::json!(worst_preamp));
            if let Ok(updated_proc) = serde_json::from_value::<DspProcessorConfig>(val) {
                node.processor = updated_proc;
            }
        }
    }
}

impl AppService {
    /// Enqueues an on-demand background audio forensics & loudness audit job.
    pub fn enqueue_forensics_audit(
        &self,
        track_ids: Vec<i64>,
        force_reanalyze: bool,
    ) -> Result<u64, RpcErrorPayload> {
        self.forensics_queue()
            .enqueue(track_ids, force_reanalyze, None)
    }

    /// Cooperatively cancels a queued or running forensics audit job. Returns `true` if cancelled.
    pub fn cancel_forensics_job(&self, job_id: u64) -> bool {
        self.forensics_queue().cancel(job_id)
    }

    /// Returns a point-in-time snapshot of all queued, running, and retained finished forensics jobs.
    pub fn forensics_jobs_snapshot(&self) -> Vec<ForensicsJobRecord> {
        self.forensics_queue().jobs_snapshot()
    }

    /// Removes finished (`Completed`, `Cancelled`, `Failed`) records from the forensics queue.
    pub fn forensics_clear_finished(&self) {
        self.forensics_queue().clear_finished();
    }

    /// Reads cached forensics reports for `track_ids` from `rv-db`.
    pub fn get_track_forensics_batch(
        &self,
        track_ids: &[i64],
    ) -> Result<BTreeMap<i64, TrackForensicsReport>, RpcErrorPayload> {
        rpc(self.repo().get_track_forensics_batch(track_ids))
    }

    /// Aggregates forensics counts and average Official DR14 for a worklist or the whole library.
    pub fn worklist_forensics_overview(
        &self,
        worklist_id: Option<i64>,
    ) -> Result<WorklistForensicsOverview, RpcErrorPayload> {
        rpc(self.repo().worklist_forensics_overview(worklist_id))
    }

    /// Returns the persisted 64-bit 10-DSP workstation settings.
    pub fn dsp_workspace_settings(&self) -> DspWorkspaceSettings {
        self.get_settings()
            .map(|settings| settings.playback.dsp)
            .unwrap_or_default()
    }

    /// Validates `settings` and pushes it directly to `AudioPlayer` for zero-alloc live preview
    /// during 60fps DSP parameter dragging without hitting SQLite.
    pub fn preview_dsp_workspace(
        &self,
        settings: &DspWorkspaceSettings,
    ) -> Result<(), RpcErrorPayload> {
        validate_dsp_workspace(settings)?;
        self.audio_player().set_dsp_workspace(settings.clone());
        Ok(())
    }

    /// Validates, persists `PlaybackSettings.dsp` to SQLite, syncs `AudioPlayer`, and emits
    /// `BackendEvent::SettingsChanged`.
    pub fn update_dsp_workspace(
        &self,
        next: DspWorkspaceSettings,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        validate_dsp_workspace(&next)?;
        let (updated, revision) = self.update_settings(|| {
            let mut playback = rpc(self.settings_service().get_playback())?;
            playback.dsp = next;
            rpc(self
                .settings_service()
                .set_with_raw_workspace(SettingsPatch {
                    playback: Some(Some(playback)),
                    ..SettingsPatch::default()
                }))
        })?;
        if !updated.changed_keys.is_empty() {
            self.emit(BackendEvent::SettingsChanged(SettingsChangedPayload {
                keys: updated.changed_keys,
                revision,
            }));
        }
        Ok(updated.settings.playback.dsp)
    }

    /// Sets the master DSP chain toggle (`enabled`) while preserving all chain nodes and presets.
    pub fn set_dsp_master_enabled(
        &self,
        enabled: bool,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let mut next = self.dsp_workspace_settings();
        next.enabled = enabled;
        self.update_dsp_workspace(next)
    }

    /// Toggles `DspWorkspaceSettings.enabled` and persists the updated workspace.
    pub fn toggle_dsp_master_enabled(&self) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let current = self.dsp_workspace_settings();
        self.set_dsp_master_enabled(!current.enabled)
    }

    /// Returns `true` when a preset is currently selected and the active chain `nodes` diverge from it.
    pub fn is_dsp_preset_dirty(&self) -> bool {
        let ws = self.dsp_workspace_settings();
        ws.selected_preset_id
            .as_deref()
            .and_then(|id| ws.presets.iter().find(|p| p.id == id))
            .is_some_and(|preset| preset.nodes != ws.nodes)
    }

    /// Loads `preset_id` from `DspWorkspaceSettings.presets` into the active `nodes` chain.
    pub fn load_dsp_preset(
        &self,
        preset_id: &str,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let mut next = self.dsp_workspace_settings();
        let Some(preset) = next.presets.iter().find(|p| p.id == preset_id).cloned() else {
            return Err(not_found(
                format!("DSP preset '{preset_id}' not found"),
                None,
            ));
        };
        next.nodes = preset.nodes;
        next.selected_preset_id = Some(preset.id);
        self.update_dsp_workspace(next)
    }

    /// Saves the current `nodes` chain as a new named [`DspPreset`] and selects it.
    pub fn create_dsp_preset(
        &self,
        name: &str,
    ) -> Result<(DspWorkspaceSettings, DspPreset), RpcErrorPayload> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(invalid_argument("name: must be non-empty"));
        }
        let mut next = self.dsp_workspace_settings();
        if next.presets.len() >= MAX_DSP_PRESETS {
            return Err(invalid_argument(format!(
                "dsp.presets: must contain at most {MAX_DSP_PRESETS} presets"
            )));
        }
        let preset = DspPreset {
            id: Uuid::new_v4().to_string(),
            name: trimmed.to_owned(),
            nodes: next.nodes.clone(),
        };
        next.selected_preset_id = Some(preset.id.clone());
        next.presets.push(preset.clone());
        let saved = self.update_dsp_workspace(next)?;
        Ok((saved, preset))
    }

    /// Overwrites the currently selected [`DspPreset`] with the live `nodes` chain, clearing dirty state.
    pub fn save_selected_dsp_preset(&self) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let mut next = self.dsp_workspace_settings();
        let Some(selected_id) = next.selected_preset_id.clone() else {
            return Err(invalid_argument("No DSP preset is currently selected"));
        };
        let active_nodes = next.nodes.clone();
        let Some(preset) = next.presets.iter_mut().find(|p| p.id == selected_id) else {
            return Err(not_found(
                format!("DSP preset '{selected_id}' not found"),
                None,
            ));
        };
        preset.nodes = active_nodes;
        self.update_dsp_workspace(next)
    }

    /// Reverts the live `nodes` chain back to the currently selected [`DspPreset`].
    pub fn revert_selected_dsp_preset(&self) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let current = self.dsp_workspace_settings();
        let Some(selected_id) = current.selected_preset_id.as_deref() else {
            return Err(invalid_argument("No DSP preset is currently selected"));
        };
        self.load_dsp_preset(selected_id)
    }

    /// Renames an existing [`DspPreset`] by `preset_id`.
    pub fn rename_dsp_preset(
        &self,
        preset_id: &str,
        name: &str,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(invalid_argument("name: must be non-empty"));
        }
        let mut next = self.dsp_workspace_settings();
        let Some(preset) = next.presets.iter_mut().find(|p| p.id == preset_id) else {
            return Err(not_found(
                format!("DSP preset '{preset_id}' not found"),
                None,
            ));
        };
        preset.name = trimmed.to_owned();
        self.update_dsp_workspace(next)
    }

    /// Deletes [`DspPreset`] `preset_id`, clearing `selected_preset_id` if it was selected.
    pub fn delete_dsp_preset(
        &self,
        preset_id: &str,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        let mut next = self.dsp_workspace_settings();
        let before = next.presets.len();
        next.presets.retain(|p| p.id != preset_id);
        if next.presets.len() == before {
            return Err(not_found(
                format!("DSP preset '{preset_id}' not found"),
                None,
            ));
        }
        if next.selected_preset_id.as_deref() == Some(preset_id) {
            next.selected_preset_id = None;
        }
        self.update_dsp_workspace(next)
    }

    /// Real-time compressor/limiter gain-reduction readouts from the audio engine.
    pub fn dsp_gain_reduction_readouts(&self) -> Vec<DspNodeMeterReadout> {
        self.audio_player().dsp_gain_reduction_readouts()
    }

    /// Structured end-to-end audio signal chain snapshot combining `SignalPathSnapshot` and active DSP nodes,
    /// or `None` when no track is loaded.
    pub fn signal_chain_snapshot(&self) -> Option<SignalChainSnapshot> {
        let dsp = self.dsp_workspace_settings();
        self.audio_player()
            .state()
            .signal_path
            .map(|sp| sp.build_signal_chain(&dsp))
    }

    /// Clears the latched DSP clipping indicator on `AudioPlayer`.
    pub fn reset_dsp_clipping(&self) {
        self.audio_player().reset_dsp_clipping_indicator();
    }

    /// Validates, applies anti-clipping PEQ preamp safety, upserts `preset` into `DspWorkspaceSettings.presets`,
    /// and optionally activates it on the live DSP chain.
    pub fn apply_ai_dsp_preset(
        &self,
        mut preset: DspPreset,
        activate: bool,
    ) -> Result<DspWorkspaceSettings, RpcErrorPayload> {
        if preset.id.trim().is_empty() {
            preset.id = Uuid::new_v4().to_string();
        }
        sanitize_peq_anti_clip(&mut preset.nodes);
        validate_dsp_preset(&preset, "preset")?;

        let mut next = self.dsp_workspace_settings();
        if let Some(existing) = next.presets.iter_mut().find(|p| p.id == preset.id) {
            *existing = preset.clone();
        } else {
            if next.presets.len() >= MAX_DSP_PRESETS {
                next.presets.remove(0);
            }
            next.presets.push(preset.clone());
        }
        if activate {
            next.nodes = preset.nodes;
            next.selected_preset_id = Some(preset.id);
            next.enabled = true;
        }
        self.update_dsp_workspace(next)
    }
}
