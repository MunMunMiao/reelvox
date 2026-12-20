//! Ordered UI v2 DSP workspace compilation, loudness precedence, lock-free gain-reduction
//! meter publishing, and 4-entry LRU impulse-response cache.
//!
//! All file I/O, `DecoderRegistry` decoding, `DspNodeChain` construction, and coefficient
//! compilation happen strictly off the audio render callback.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use rv_codec::{CodecOpenOptions, DecoderRegistry, LogicalTrackSource, SampleBuffer};
use rv_core::{
    AudioSampleFormat, CrossfeedPreset, DspChainNode, DspProcessorConfig, DspProcessorKind,
    DspWorkspaceSettings, LoudnessNormMode, MAX_CONVOLVER_IR_FRAMES, ResamplerPhaseMode,
};
use rv_dsp::{
    ConvolverIrData, DspChainOptions, DspError, DspNodeChain, DspNodeMeterReadout,
    IDENTITY_GAIN_EPSILON_DB, SampleSlice, TrackLoudnessContext, resolve_resampler_target_rate,
    samples_to_f64,
};

use super::lock_mutex;

/// Maximum number of cached decoded impulse responses kept in memory.
const IR_CACHE_CAPACITY: usize = 4;

/// Maximum number of concurrent `#07 GainLimiter` / `#08 DynamicCompressor` meter readouts
/// tracked lock-free across the RT callback / feeder boundary.
pub(in crate::player) const MAX_DSP_METER_SLOTS: usize = 16;

/// Shared workspace DSP settings published by `AudioPlayer::set_dsp_workspace`.
#[derive(Default)]
pub(super) struct SharedDspState {
    pub(super) version: AtomicU64,
    pub(super) settings: Mutex<DspWorkspaceSettings>,
}

impl SharedDspState {
    pub(super) fn publish(&self, next: DspWorkspaceSettings) -> bool {
        let mut guard = lock_mutex(&self.settings);
        if *guard == next {
            return false;
        }
        *guard = next;
        self.version.fetch_add(1, Ordering::Release);
        true
    }

    pub(super) fn snapshot(&self) -> (DspWorkspaceSettings, u64) {
        let guard = lock_mutex(&self.settings);
        let version = self.version.load(Ordering::Acquire);
        (guard.clone(), version)
    }

    pub(super) fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }
}

/// Lock-free atomic gain-reduction meter bridge between `DspNodeChain` (running in either
/// `DspStage` or `CodecPipelineSource`) and `AudioPlayer::dsp_gain_reduction_readouts`.
pub(super) struct SharedDspMeters {
    descriptors: Mutex<Vec<(String, DspProcessorKind)>>,
    values_bits: [AtomicU64; MAX_DSP_METER_SLOTS],
    active_slots: AtomicU8,
}

impl Default for SharedDspMeters {
    fn default() -> Self {
        Self {
            descriptors: Mutex::new(Vec::new()),
            values_bits: std::array::from_fn(|_| AtomicU64::new(0.0_f64.to_bits())),
            active_slots: AtomicU8::new(0),
        }
    }
}

impl SharedDspMeters {
    /// Updates meter slot descriptors off-RT when a new `DspNodeChain` is compiled.
    pub(in crate::player) fn configure_from_nodes(&self, settings: &DspWorkspaceSettings) {
        if !settings.enabled {
            self.clear();
            return;
        }
        let mut next = Vec::new();
        for node in settings.nodes.iter().filter(|n| n.enabled) {
            match &node.processor {
                DspProcessorConfig::GainLimiter(_) if next.len() < MAX_DSP_METER_SLOTS => {
                    next.push((node.id.clone(), DspProcessorKind::GainLimiter));
                }
                DspProcessorConfig::DynamicCompressor(_) if next.len() < MAX_DSP_METER_SLOTS => {
                    next.push((node.id.clone(), DspProcessorKind::DynamicCompressor));
                }
                _ => {}
            }
        }
        let count = next.len().min(MAX_DSP_METER_SLOTS) as u8;
        for slot in &self.values_bits {
            slot.store(0.0_f64.to_bits(), Ordering::Relaxed);
        }
        self.active_slots.store(count, Ordering::Release);
        *lock_mutex(&self.descriptors) = next;
    }

    pub(in crate::player) fn clear(&self) {
        self.active_slots.store(0, Ordering::Release);
        for slot in &self.values_bits {
            slot.store(0.0_f64.to_bits(), Ordering::Relaxed);
        }
        lock_mutex(&self.descriptors).clear();
    }

    /// Zero-allocation, lock-free meter update called from `DspStage` or `CodecPipelineSource`.
    #[inline]
    pub(in crate::player) fn publish_from_chain(&self, chain: &DspNodeChain) {
        chain.for_each_meter_readout(|slot, _id, _kind, gr_db| {
            if slot < MAX_DSP_METER_SLOTS {
                let clean = if gr_db.is_finite() && gr_db > 0.0 {
                    gr_db
                } else {
                    0.0
                };
                self.values_bits[slot].store(clean.to_bits(), Ordering::Relaxed);
            }
        });
    }

    /// Off-RT snapshot of current gain-reduction readouts (`dB >= 0.0`) for UI meters.
    pub(in crate::player) fn snapshot(&self) -> Vec<DspNodeMeterReadout> {
        let count = usize::from(self.active_slots.load(Ordering::Acquire)).min(MAX_DSP_METER_SLOTS);
        if count == 0 {
            return Vec::new();
        }
        let guard = lock_mutex(&self.descriptors);
        guard
            .iter()
            .take(count)
            .enumerate()
            .map(|(slot, (node_id, kind))| DspNodeMeterReadout {
                node_id: node_id.clone(),
                kind: *kind,
                gain_reduction_db: f64::from_bits(self.values_bits[slot].load(Ordering::Relaxed)),
            })
            .collect()
    }
}

/// Per-track loudness and ReplayGain metadata used to resolve [`LoudnessNormMode`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(in crate::player) struct TrackLoudnessMeta {
    pub(in crate::player) replay_gain_track_db: Option<f64>,
    pub(in crate::player) replay_gain_track_peak: Option<f64>,
    pub(in crate::player) replay_gain_album_db: Option<f64>,
    pub(in crate::player) replay_gain_album_peak: Option<f64>,
    pub(in crate::player) integrated_lufs: Option<f32>,
}

impl TrackLoudnessMeta {
    pub(in crate::player) fn to_loudness_context(self) -> TrackLoudnessContext {
        TrackLoudnessContext {
            track_gain_db: self.replay_gain_track_db,
            track_peak_linear: self.replay_gain_track_peak,
            album_gain_db: self.replay_gain_album_db,
            album_peak_linear: self.replay_gain_album_peak,
            integrated_lufs: self.integrated_lufs.map(f64::from),
            true_peak_dbtp: None,
        }
    }
}

/// Shared active-track loudness state for live feeder plan recompilation (e.g. when
/// `set_track_r128_lufs` completes asynchronously after playback started).
#[derive(Default)]
pub(super) struct SharedTrackLoudness {
    pub(super) version: AtomicU64,
    pub(super) meta: Mutex<TrackLoudnessMeta>,
}

impl SharedTrackLoudness {
    pub(super) fn publish(&self, next: TrackLoudnessMeta) {
        *lock_mutex(&self.meta) = next;
        self.version.fetch_add(1, Ordering::Release);
    }

    pub(super) fn snapshot(&self) -> (TrackLoudnessMeta, u64) {
        let guard = lock_mutex(&self.meta);
        let version = self.version.load(Ordering::Acquire);
        (*guard, version)
    }
}

/// Pre-compiled callback-level ordered DSP chain sent lock-free across an `rtrb` ring.
///
/// Retired `Box<DspNodeChain>` instances are handed back over `retired_dsp_chains` so the RT
/// callback never touches the allocator (neither `alloc` nor `dealloc`).
pub(in crate::player) struct CallbackDspPlan {
    pub(in crate::player) workspace_active: bool,
    pub(in crate::player) chain: Option<Box<DspNodeChain>>,
}

impl CallbackDspPlan {
    pub(in crate::player) const fn bypass() -> Self {
        Self {
            workspace_active: false,
            chain: None,
        }
    }
}

/// Returns `true` when `settings` has an enabled `#03 FirConvolver` (with non-empty `ir_path`),
/// `#04 Resampler`, or non-identity `#10 PitchTempo` node, requiring the entire ordered
/// `DspNodeChain` to run in `CodecPipelineSource` on the feeder thread so user node ordering and
/// variable block sizes / sample rates are preserved.
pub(in crate::player) fn workspace_requires_feeder_chain(settings: &DspWorkspaceSettings) -> bool {
    if !settings.enabled {
        return false;
    }
    settings
        .nodes
        .iter()
        .filter(|n| n.enabled)
        .any(|node| match &node.processor {
            DspProcessorConfig::FirConvolver(cfg) => {
                cfg.ir_path.as_deref().is_some_and(|p| !p.trim().is_empty())
            }
            DspProcessorConfig::Resampler(_) => true,
            DspProcessorConfig::PitchTempo(cfg) => {
                (cfg.speed_factor - 1.0).abs() > 1.0e-6
                    || cfg.pitch_semitones != 0
                    || cfg.fine_cents != 0
            }
            DspProcessorConfig::ParametricEq(_)
            | DspProcessorConfig::GraphicEq(_)
            | DspProcessorConfig::Crossfeed(_)
            | DspProcessorConfig::Loudness(_)
            | DspProcessorConfig::GainLimiter(_)
            | DspProcessorConfig::DynamicCompressor(_)
            | DspProcessorConfig::StereoMatrix(_) => false,
        })
}

/// Compiles a fixed-frame callback [`CallbackDspPlan`] off the real-time thread for
/// `(channels, sample_rate)`. When `workspace_requires_feeder_chain(settings)` is `true`, the
/// feeder runs the full ordered chain instead and this returns [`CallbackDspPlan::bypass`].
pub(in crate::player) fn compile_callback_dsp_plan(
    settings: &DspWorkspaceSettings,
    channels: usize,
    sample_rate: u32,
    loudness_meta: &TrackLoudnessMeta,
) -> Result<CallbackDspPlan, DspError> {
    if !settings.enabled
        || !settings.has_active_nodes()
        || workspace_requires_feeder_chain(settings)
    {
        return Ok(CallbackDspPlan::bypass());
    }
    let ch = channels.clamp(1, usize::from(u16::MAX)) as u16;
    let sr = sample_rate.max(1);
    let empty_irs = BTreeMap::new();
    let chain = DspNodeChain::new(
        &settings.nodes,
        sr,
        ch,
        &empty_irs,
        DspChainOptions {
            loudness_context: loudness_meta.to_loudness_context(),
            max_hardware_sample_rate: Some(sr),
            max_chunk_frames: 4_096,
        },
    )?;
    if chain.is_empty() || !chain.is_fixed_frame_inplace() {
        return Ok(CallbackDspPlan::bypass());
    }
    Ok(CallbackDspPlan {
        workspace_active: true,
        chain: Some(Box::new(chain)),
    })
}

/// Parses ReplayGain (`TRACK`/`ALBUM` gain + peak) and CD pre-emphasis tags from file metadata.
pub(super) fn parse_track_tags(tags: &BTreeMap<String, Vec<String>>) -> (TrackLoudnessMeta, bool) {
    let parse_db = |key: &str| -> Option<f64> {
        find_tag_case_insensitive(tags, key).and_then(|values| {
            values.iter().find_map(|raw| {
                let trimmed = raw.trim();
                let stripped = if trimmed.len() >= 2
                    && trimmed.as_bytes()[trimmed.len() - 2..].eq_ignore_ascii_case(b"db")
                {
                    trimmed[..trimmed.len() - 2].trim()
                } else {
                    trimmed
                };
                stripped.parse::<f64>().ok().filter(|v| v.is_finite())
            })
        })
    };
    let parse_peak = |key: &str| -> Option<f64> {
        find_tag_case_insensitive(tags, key).and_then(|values| {
            values.iter().find_map(|raw| {
                raw.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v > 0.0)
            })
        })
    };

    let meta = TrackLoudnessMeta {
        replay_gain_track_db: parse_db("REPLAYGAIN_TRACK_GAIN"),
        replay_gain_track_peak: parse_peak("REPLAYGAIN_TRACK_PEAK"),
        replay_gain_album_db: parse_db("REPLAYGAIN_ALBUM_GAIN"),
        replay_gain_album_peak: parse_peak("REPLAYGAIN_ALBUM_PEAK"),
        integrated_lufs: None,
    };

    let preemph = [
        "PRE_EMPHASIS",
        "PREEMPHASIS",
        "CD_PREEMPHASIS",
        "ITUNES_PREEMPHASIS",
    ]
    .into_iter()
    .any(|key| {
        find_tag_case_insensitive(tags, key).is_some_and(|values| {
            values.iter().any(|raw| {
                matches!(
                    raw.trim().to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                )
            })
        })
    });

    (meta, preemph)
}

fn find_tag_case_insensitive<'a>(
    tags: &'a BTreeMap<String, Vec<String>>,
    target: &str,
) -> Option<&'a Vec<String>> {
    tags.get(target).or_else(|| {
        tags.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(target))
            .map(|(_, v)| v)
    })
}

/// Resolves the loudness normalization gain (in dB) for a mode + track loudness metadata.
pub(in crate::player) fn compute_loudness_gain_db(
    mode: LoudnessNormMode,
    meta: &TrackLoudnessMeta,
    prevent_clipping: bool,
) -> Option<f64> {
    let clamp_peak = |gain_db: f64, peak: Option<f64>| -> f64 {
        if prevent_clipping && let Some(p) = peak.filter(|v| v.is_finite() && *v > 0.0) {
            gain_db.min(-20.0 * p.log10())
        } else {
            gain_db
        }
    };

    match mode {
        LoudnessNormMode::Off => None,
        LoudnessNormMode::Track => {
            if let Some(db) = meta.replay_gain_track_db.filter(|v| v.is_finite()) {
                Some(clamp_peak(db, meta.replay_gain_track_peak))
            } else if let Some(lufs) = meta.integrated_lufs.filter(|v| v.is_finite()) {
                let db = -18.0 - f64::from(lufs);
                Some(clamp_peak(db, meta.replay_gain_track_peak))
            } else {
                meta.replay_gain_album_db
                    .filter(|v| v.is_finite())
                    .map(|db| clamp_peak(db, meta.replay_gain_album_peak))
            }
        }
        LoudnessNormMode::Album => {
            if let Some(db) = meta.replay_gain_album_db.filter(|v| v.is_finite()) {
                Some(clamp_peak(db, meta.replay_gain_album_peak))
            } else if let Some(lufs) = meta.integrated_lufs.filter(|v| v.is_finite()) {
                let db = -18.0 - f64::from(lufs);
                Some(clamp_peak(db, meta.replay_gain_track_peak))
            } else {
                meta.replay_gain_track_db
                    .filter(|v| v.is_finite())
                    .map(|db| clamp_peak(db, meta.replay_gain_track_peak))
            }
        }
        LoudnessNormMode::EbuR128Target { target_lufs_tenths } => {
            let target_lufs = f64::from(target_lufs_tenths) / 10.0;
            if let Some(lufs) = meta.integrated_lufs.filter(|v| v.is_finite()) {
                let db = target_lufs - f64::from(lufs);
                Some(clamp_peak(db, meta.replay_gain_track_peak))
            } else if let Some(db) = meta.replay_gain_track_db.filter(|v| v.is_finite()) {
                let shifted = db + (target_lufs - (-18.0));
                Some(clamp_peak(shifted, meta.replay_gain_track_peak))
            } else if let Some(db) = meta.replay_gain_album_db.filter(|v| v.is_finite()) {
                let shifted = db + (target_lufs - (-18.0));
                Some(clamp_peak(shifted, meta.replay_gain_album_peak))
            } else {
                None
            }
        }
    }
}

/// Summary of active workspace DSP stages used to populate [`rv_core::SignalPathSnapshot`].
#[derive(Debug, Clone, Default)]
pub(in crate::player) struct WorkspaceSignalSummary {
    pub(in crate::player) eq_active_bands: u8,
    pub(in crate::player) crossfeed_active: Option<CrossfeedPreset>,
    pub(in crate::player) loudness_gain_centi_db: Option<i32>,
}

pub(in crate::player) fn summarize_workspace_for_signal_path(
    settings: &DspWorkspaceSettings,
    loudness_meta: &TrackLoudnessMeta,
) -> WorkspaceSignalSummary {
    if !settings.enabled {
        return WorkspaceSignalSummary::default();
    }
    let mut eq_bands = 0usize;
    let mut crossfeed_active = None;
    let mut loudness_gain_centi_db = None;

    for node in settings.nodes.iter().filter(|n| n.enabled) {
        match &node.processor {
            DspProcessorConfig::ParametricEq(peq) => {
                let use_curve_fallback = !matches!(
                    peq.curve,
                    rv_core::EqCurvePreset::Flat | rv_core::EqCurvePreset::Custom
                ) && (peq.bands.is_empty()
                    || peq
                        .bands
                        .iter()
                        .all(|b| b.gain_db.abs() <= IDENTITY_GAIN_EPSILON_DB));
                let count = if use_curve_fallback {
                    peq.curve
                        .gains_10_db()
                        .iter()
                        .filter(|&&g| g.is_finite() && g.abs() > IDENTITY_GAIN_EPSILON_DB)
                        .count()
                } else {
                    peq.bands
                        .iter()
                        .take(rv_dsp::MAX_PEQ_BANDS)
                        .filter(|b| {
                            b.enabled
                                && (!matches!(
                                    b.kind,
                                    rv_core::PeqFilterKind::Peaking
                                        | rv_core::PeqFilterKind::LowShelf
                                        | rv_core::PeqFilterKind::HighShelf
                                ) || (b.gain_db.is_finite()
                                    && b.gain_db.abs() > IDENTITY_GAIN_EPSILON_DB))
                        })
                        .count()
                };
                eq_bands = eq_bands.saturating_add(count);
            }
            DspProcessorConfig::GraphicEq(geq) => {
                let count = match geq.band_count {
                    rv_core::GraphicEqBandCount::Bands10 => {
                        let use_preset = !matches!(
                            geq.curve,
                            rv_core::EqCurvePreset::Flat | rv_core::EqCurvePreset::Custom
                        ) && geq
                            .gains_10_db
                            .iter()
                            .all(|g| g.abs() <= IDENTITY_GAIN_EPSILON_DB);
                        let gains = if use_preset {
                            geq.curve.gains_10_db()
                        } else {
                            geq.gains_10_db
                        };
                        gains
                            .iter()
                            .filter(|&&g| g.is_finite() && g.abs() > IDENTITY_GAIN_EPSILON_DB)
                            .count()
                    }
                    rv_core::GraphicEqBandCount::Bands31 => {
                        let use_preset = !matches!(
                            geq.curve,
                            rv_core::EqCurvePreset::Flat | rv_core::EqCurvePreset::Custom
                        ) && geq
                            .gains_31_db
                            .iter()
                            .all(|g| g.abs() <= IDENTITY_GAIN_EPSILON_DB);
                        if use_preset {
                            rv_dsp::preset_gains_31_stack(geq.curve)
                                .iter()
                                .filter(|&&g| g.is_finite() && g.abs() > IDENTITY_GAIN_EPSILON_DB)
                                .count()
                        } else {
                            geq.gains_31_db
                                .iter()
                                .filter(|&&g| g.is_finite() && g.abs() > IDENTITY_GAIN_EPSILON_DB)
                                .count()
                        }
                    }
                };
                eq_bands = eq_bands.saturating_add(count);
            }
            DspProcessorConfig::Crossfeed(cf) => {
                if cf.preset != CrossfeedPreset::Off {
                    crossfeed_active = Some(cf.preset);
                }
            }
            DspProcessorConfig::Loudness(loud) => {
                if let Some(db) =
                    compute_loudness_gain_db(loud.mode, loudness_meta, loud.prevent_clipping)
                {
                    loudness_gain_centi_db = Some((db * 100.0).round() as i32);
                } else if loud.mode != LoudnessNormMode::Off && loud.fallback_gain_db.is_finite() {
                    let total = loud.fallback_gain_db;
                    if total.abs() > IDENTITY_GAIN_EPSILON_DB {
                        loudness_gain_centi_db = Some((total * 100.0).round() as i32);
                    }
                }
            }
            _ => {}
        }
    }

    WorkspaceSignalSummary {
        eq_active_bands: eq_bands.min(usize::from(u8::MAX)) as u8,
        crossfeed_active,
        loudness_gain_centi_db,
    }
}

/// Resolves the output sample rate requested by any enabled `#04 Resampler` nodes in `settings`,
/// returning `(target_sample_rate, upsample_factor)` clamped against `device_max_rate`.
pub(in crate::player) fn resolve_workspace_resampler_rate(
    settings: &DspWorkspaceSettings,
    base_rate: u32,
    device_max_rate: Option<u32>,
) -> (u32, Option<u8>) {
    let base = base_rate.max(1);
    if !settings.enabled {
        return (base, None);
    }
    let mut current_rate = base;
    let mut saw_resampler = false;
    for node in settings.nodes.iter().filter(|n| n.enabled) {
        if let DspProcessorConfig::Resampler(cfg) = &node.processor {
            saw_resampler = true;
            current_rate = resolve_resampler_target_rate(current_rate, cfg.target, device_max_rate);
        }
    }
    if !saw_resampler || current_rate <= base {
        return (current_rate.max(1), None);
    }
    let factor = if current_rate >= base.saturating_mul(4) {
        Some(4)
    } else if current_rate >= base.saturating_mul(2) {
        Some(2)
    } else {
        Some(((current_rate + base / 2) / base).clamp(2, 8) as u8)
    };
    (current_rate, factor)
}

#[derive(Clone)]
struct CachedDecodedIr {
    key: (PathBuf, u64),
    channels: u16,
    sample_rate: u32,
    samples: Arc<Vec<f64>>,
}

/// 4-entry `(PathBuf, mtime/len stamp)` LRU impulse-response cache.
///
/// Decodes raw IR samples once off-RT; `DspNodeChain` aligns each IR to its stage sample rate.
#[derive(Default)]
pub(super) struct IrCache {
    entries: Vec<CachedDecodedIr>,
}

impl IrCache {
    /// Loads all impulse responses referenced by enabled `#03 FirConvolver` nodes in `nodes`.
    ///
    /// Unset or unreadable IR paths are logged and omitted from the map so `DspNodeChain`
    /// gracefully passes through that convolver node without failing playback.
    pub(super) fn load_ir_map_for_nodes(
        &mut self,
        nodes: &[DspChainNode],
        _resampler_phase: ResamplerPhaseMode,
        ffmpeg_path: Option<&Path>,
        ffprobe_path: Option<&Path>,
    ) -> (BTreeMap<String, ConvolverIrData>, Option<String>) {
        let mut map = BTreeMap::new();
        let mut first_ir_name = None;

        for node in nodes.iter().filter(|n| n.enabled) {
            let DspProcessorConfig::FirConvolver(cfg) = &node.processor else {
                continue;
            };
            let Some(raw_key) = cfg.ir_path.as_deref() else {
                continue;
            };
            let trimmed = raw_key.trim();
            if trimmed.is_empty() {
                continue;
            }
            if map.contains_key(trimmed) {
                continue;
            }
            let path = Path::new(trimmed);
            match self.load_raw_ir(path, ffmpeg_path, ffprobe_path) {
                Ok((samples, channels, sample_rate)) => {
                    if first_ir_name.is_none() {
                        first_ir_name = Some(
                            path.file_name()
                                .and_then(|n| n.to_str())
                                .filter(|n| !n.is_empty())
                                .unwrap_or(trimmed)
                                .to_owned(),
                        );
                    }
                    map.insert(
                        trimmed.to_owned(),
                        ConvolverIrData::new((*samples).clone(), channels, sample_rate),
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        ir_path = %trimmed,
                        error = %err,
                        "FIR convolver IR unreadable; passing through cleanly"
                    );
                }
            }
        }

        (map, first_ir_name)
    }

    fn load_raw_ir(
        &mut self,
        path: &Path,
        ffmpeg_path: Option<&Path>,
        ffprobe_path: Option<&Path>,
    ) -> Result<(Arc<Vec<f64>>, u16, u32), DspError> {
        let stamp = file_stamp(path)?;
        let key = (path.to_path_buf(), stamp);

        if let Some(pos) = self.entries.iter().position(|entry| entry.key == key) {
            let entry = self.entries.remove(pos);
            let res = (
                Arc::clone(&entry.samples),
                entry.channels,
                entry.sample_rate,
            );
            self.entries.insert(0, entry);
            return Ok(res);
        }

        let (samples, channels, sample_rate) = decode_ir_raw(path, ffmpeg_path, ffprobe_path)?;
        let samples = Arc::new(samples);
        if self.entries.len() >= IR_CACHE_CAPACITY {
            self.entries.pop();
        }
        self.entries.insert(
            0,
            CachedDecodedIr {
                key,
                channels,
                sample_rate,
                samples: Arc::clone(&samples),
            },
        );
        Ok((samples, channels, sample_rate))
    }
}

fn file_stamp(path: &Path) -> Result<u64, DspError> {
    let meta = std::fs::metadata(path)
        .map_err(|_| DspError::InvalidImpulseResponse("impulse response file is unreadable"))?;
    if !meta.is_file() {
        return Err(DspError::InvalidImpulseResponse(
            "impulse response path is not a regular file",
        ));
    }
    let len = meta.len();
    let mtime_nanos = meta
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map_or(0u128, |d| d.as_nanos());
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in len.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    for byte in mtime_nanos.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    Ok(hash)
}

fn decode_ir_raw(
    path: &Path,
    ffmpeg_path: Option<&Path>,
    ffprobe_path: Option<&Path>,
) -> Result<(Vec<f64>, u16, u32), DspError> {
    let options = CodecOpenOptions {
        ffmpeg_path: ffmpeg_path.map(Path::to_path_buf),
        ffprobe_path: ffprobe_path.map(Path::to_path_buf),
        ..CodecOpenOptions::default()
    };
    let opened = DecoderRegistry::open(&LogicalTrackSource::from_path(path), &options)
        .map_err(|_| DspError::InvalidImpulseResponse("failed to decode impulse response file"))?;
    let mut decoder = opened.decoder;
    let spec = decoder.spec().clone();
    if spec.sample_format == AudioSampleFormat::Dsd1 {
        return Err(DspError::InvalidImpulseResponse(
            "1-bit DSD files cannot be used as FIR impulse responses",
        ));
    }
    if !matches!(spec.channels, 1 | 2 | 4) {
        return Err(DspError::InvalidImpulseResponse(
            "IR channel count must be 1, 2, or 4",
        ));
    }
    if spec.sample_rate == 0 {
        return Err(DspError::InvalidSampleRate(0.0));
    }
    if let Some(known_frames) = decoder.total_frames()
        && known_frames > MAX_CONVOLVER_IR_FRAMES as u64
    {
        return Err(DspError::ImpulseResponseTooLong {
            frames: usize::try_from(known_frames).unwrap_or(usize::MAX),
            max: MAX_CONVOLVER_IR_FRAMES,
        });
    }

    let ir_ch = usize::from(spec.channels);
    let mut buf = SampleBuffer::with_format(spec.sample_format);
    let mut decoded = Vec::<f64>::new();
    let mut scratch = Vec::<f64>::new();
    let mut total_frames = 0usize;

    loop {
        buf.clear();
        let frames = decoder
            .read_chunk(&mut buf)
            .map_err(|_| DspError::InvalidImpulseResponse("error decoding impulse response"))?;
        if frames == 0 {
            break;
        }
        total_frames = total_frames.saturating_add(frames);
        if total_frames > MAX_CONVOLVER_IR_FRAMES {
            return Err(DspError::ImpulseResponseTooLong {
                frames: total_frames,
                max: MAX_CONVOLVER_IR_FRAMES,
            });
        }
        let samples = frames * ir_ch;
        if scratch.len() < samples {
            scratch.resize(samples, 0.0);
        }
        let converted = samples_to_f64(sample_slice(&buf), &mut scratch[..samples]);
        decoded.extend_from_slice(&scratch[..converted]);
    }

    if total_frames == 0 || decoded.is_empty() {
        return Err(DspError::InvalidImpulseResponse(
            "impulse response is empty",
        ));
    }

    Ok((decoded, spec.channels, spec.sample_rate))
}

fn sample_slice(buf: &SampleBuffer) -> SampleSlice<'_> {
    match buf {
        SampleBuffer::S16(v) => SampleSlice::S16(v),
        SampleBuffer::S24(v) => SampleSlice::S24(v),
        SampleBuffer::S32(v) => SampleSlice::S32(v),
        SampleBuffer::F32(v) => SampleSlice::F32(v),
        SampleBuffer::F64(v) => SampleSlice::F64(v),
        SampleBuffer::Dsd(_) => SampleSlice::F32(&[]),
    }
}
