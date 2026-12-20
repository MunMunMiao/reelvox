//! Block sources read by the feeder: `rv-codec` decoders, `f64` conversion,
//! `DsdFirDecimator`, `DopPacker`, raw bit-perfect `u32` packing, `ChannelMixer`, edge-silence
//! trimming, ordered feeder-level `DspNodeChain`, temporary playback-speed WSOLA, and
//! `MasteringResampler` (`rubato` `f64`).

use std::collections::VecDeque;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rv_codec::{
    AudioDecoder, CodecErrorCode, CodecOpenOptions, DecodeCancelToken, DecoderRegistry,
    SampleBuffer,
};
use rv_core::{
    AudioSampleFormat, AudioStreamSpec, DecoderBackendId, DecoderEnginePreference,
    DecoderPreferences, DsdDecoderPreference, DsdRate, MqaStreamInfo, MultichannelOutputPolicy,
    PitchTempoConfig, ResamplerPhaseMode, SignalPathChannelMix, SignalPathDsdToPcm,
    SignalPathResampler,
};
use rv_dsp::{
    ChannelMixer, DSD_SILENCE_BYTE, DopContainerFormat, DopPacker, DsdFirDecimator, DspNodeChain,
    HdcdDeemphasisStage, MasteringResampler, PitchTempoProcessor, SampleSlice, db_to_linear_f64,
    samples_to_f64,
};

use super::dsp_chain::SharedDspMeters;
use super::stream::CachedSampleDecoder;
use super::{AudioTrackSource, lock_mutex};
use crate::cache::{DecodedPcm, PcmCacheFill, PlaybackCache};

/// Resampler block size in frames (~21 ms at 48 kHz) balancing memory locality and startup latency.
const RESAMPLER_CHUNK_FRAMES: usize = 1024;

/// Digital silence threshold (`~ -72 dBFS`) for optional leading/trailing edge silence trimming.
const EDGE_SILENCE_THRESHOLD: f64 = 2.5e-4;
/// Maximum leading silence trimmed (`3.0` seconds) so artistic quiet intros are preserved.
const MAX_LEADING_SILENCE_SECS: u32 = 3;
/// Maximum trailing silence held for EOF trimming (`2.0` seconds).
const MAX_TRAILING_SILENCE_SECS: u32 = 2;

/// Block-capable `f64` interleaved audio source pulled by the feeder thread.
pub(super) trait BlockSource: Send {
    fn channels(&self) -> NonZeroU16;
    fn sample_rate(&self) -> NonZeroU32;
    fn read_block(&mut self, dst: &mut [f64]) -> usize;

    /// Returns `true` when this source produces a separate dry `PreDsp` `f32` tap stream
    /// (e.g. when a feeder-level `DspNodeChain` is active).
    fn has_pre_dsp_tap(&self) -> bool {
        false
    }

    /// Reads interleaved `f64` post-feeder-DSP samples into `dst` and matching `f32` pre-DSP
    /// samples into `dst_pre_dsp` (`dst_pre_dsp.len() >= dst.len()`).
    fn read_block_with_pre_dsp(&mut self, dst: &mut [f64], dst_pre_dsp: &mut [f32]) -> usize {
        let written = self.read_block(dst);
        for (d, &s) in dst_pre_dsp.iter_mut().zip(&dst[..written]) {
            *d = s as f32;
        }
        written
    }
}

/// Result of one [`RawBlockSource::read_raw_block`] call.
pub(in crate::player) struct RawReadResult {
    pub(in crate::player) words_written: usize,
    pub(in crate::player) tap_samples_written: usize,
}

/// Block-capable raw `u32` hardware word + parallel read-only `f32` tap source for bit-perfect
/// `NativeDsd`, `Dop`, and `IntegerPcm` playback.
pub(in crate::player) trait RawBlockSource: Send {
    fn channels(&self) -> NonZeroU16;
    fn sample_rate(&self) -> NonZeroU32;
    fn tap_channels(&self) -> NonZeroU16;
    fn tap_sample_rate(&self) -> NonZeroU32;
    fn read_raw_block(&mut self, dst_words: &mut [u32], dst_tap: &mut [f32]) -> RawReadResult;
}

/// Raw hardware packing mode for [`build_raw_pipeline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::player) enum RawPipelineMode {
    NativeDsd,
    Dop { msb_aligned_in_32: bool },
    IntegerPcm,
}

/// Opened `rv-codec` stream before selecting either `Float64Pcm` or `BitPerfectRaw`.
pub(super) struct OpenedCodecStream {
    pub(super) decoder: Box<dyn AudioDecoder>,
    pub(super) spec: AudioStreamSpec,
    pub(super) backend_id: DecoderBackendId,
    pub(super) mqa_info: Option<MqaStreamInfo>,
    pub(super) fallback_engaged: bool,
    pub(super) dts_in_wav_detected: bool,
    pub(super) cache_fill: Option<PcmCacheFill>,
    pub(super) seekable: bool,
    pub(super) cancel: Option<DecodeCancelToken>,
    pub(super) stream_error: Option<Arc<Mutex<Option<String>>>>,
}

/// Opened `Float64Pcm` feeder pipeline plus metadata used for telemetry and `SignalPathSnapshot`.
pub(super) struct OpenedPipeline {
    pub(super) source: Box<dyn BlockSource>,
    pub(super) spec: AudioStreamSpec,
    pub(super) backend_id: DecoderBackendId,
    pub(super) mqa_info: Option<MqaStreamInfo>,
    pub(super) dsd_to_pcm_active: Option<SignalPathDsdToPcm>,
    pub(super) fallback_engaged: bool,
    pub(super) dts_in_wav_detected: bool,
    pub(super) channel_mix: Option<SignalPathChannelMix>,
    pub(super) resampler_active: Option<SignalPathResampler>,
    pub(super) hdcd_expanded: Arc<AtomicBool>,
    pub(super) deemphasis_applied: bool,
    pub(super) convolver_ir_name: Option<String>,
    pub(super) effective_tempo: f64,
    pub(super) seekable: bool,
}

/// Feeder-level decode/DSP configuration: decoder-driven HDCD & CD de-emphasis, DSD->PCM gain,
/// edge silence trimming, optional full ordered `DspNodeChain` (when `#03 FirConvolver`,
/// `#04 Resampler`, or `#10 PitchTempo` is present), and temporary playback-speed WSOLA.
pub(super) struct FeederDspConfig {
    pub(super) auto_hdcd_expand: bool,
    pub(super) auto_cd_deemphasis: bool,
    pub(super) has_preemph_tag: bool,
    pub(super) dsd_to_pcm_gain_db: i8,
    pub(super) trim_edge_silence: bool,
    pub(super) playback_speed: f64,
    pub(super) workspace_chain: Option<(DspNodeChain, Option<String>, Arc<SharedDspMeters>)>,
}

impl Default for FeederDspConfig {
    fn default() -> Self {
        Self {
            auto_hdcd_expand: false,
            auto_cd_deemphasis: false,
            has_preemph_tag: false,
            dsd_to_pcm_gain_db: 6,
            trim_edge_silence: false,
            playback_speed: 1.0,
            workspace_chain: None,
        }
    }
}

/// Opened `BitPerfectRaw` feeder pipeline plus metadata used for telemetry and `SignalPathSnapshot`.
pub(in crate::player) struct OpenedRawPipeline {
    pub(in crate::player) source: Box<dyn RawBlockSource>,
    pub(in crate::player) spec: AudioStreamSpec,
    pub(in crate::player) backend_id: DecoderBackendId,
    pub(in crate::player) mqa_info: Option<MqaStreamInfo>,
    pub(in crate::player) fallback_engaged: bool,
    pub(in crate::player) dts_in_wav_detected: bool,
    pub(in crate::player) seekable: bool,
}

pub(super) struct CodecStreamOpenParams<'a> {
    pub(super) source: &'a AudioTrackSource,
    pub(super) seek_seconds: f64,
    pub(super) preferences: DecoderPreferences,
    pub(super) ffmpeg_path: Option<&'a Path>,
    pub(super) ffprobe_path: Option<&'a Path>,
    pub(super) playback_cache: Option<&'a PlaybackCache>,
    pub(super) cancel: Option<DecodeCancelToken>,
    pub(super) stream_error: Option<Arc<Mutex<Option<String>>>>,
}

#[cfg(test)]
pub(super) struct PipelineOpenParams<'a> {
    pub(super) source: &'a AudioTrackSource,
    pub(super) seek_seconds: f64,
    pub(super) device_format: Option<(NonZeroU16, NonZeroU32)>,
    pub(super) resampler_phase: ResamplerPhaseMode,
    pub(super) preferences: DecoderPreferences,
    pub(super) ffmpeg_path: Option<&'a Path>,
    pub(super) ffprobe_path: Option<&'a Path>,
    pub(super) playback_cache: Option<&'a PlaybackCache>,
    pub(super) cancel: Option<DecodeCancelToken>,
    pub(super) stream_error: Option<Arc<Mutex<Option<String>>>>,
}

#[cfg(test)]
pub(super) fn open_pipeline(params: PipelineOpenParams<'_>) -> Result<OpenedPipeline, String> {
    let stream = open_codec_stream(CodecStreamOpenParams {
        source: params.source,
        seek_seconds: params.seek_seconds,
        preferences: params.preferences,
        ffmpeg_path: params.ffmpeg_path,
        ffprobe_path: params.ffprobe_path,
        playback_cache: params.playback_cache,
        cancel: params.cancel,
        stream_error: params.stream_error,
    })?;
    build_pcm_pipeline(
        stream,
        params.device_format,
        params.resampler_phase,
        MultichannelOutputPolicy::default(),
        Some(FeederDspConfig {
            auto_hdcd_expand: params.preferences.auto_hdcd_expand,
            auto_cd_deemphasis: params.preferences.auto_cd_deemphasis,
            ..FeederDspConfig::default()
        }),
    )
}

pub(super) fn open_codec_stream(
    params: CodecStreamOpenParams<'_>,
) -> Result<OpenedCodecStream, String> {
    let source = params.source;
    let logical = source.to_logical_source();
    let seek_seconds = params.seek_seconds.max(0.0);

    let (mut decoder, fallback_engaged, dts_in_wav_detected, from_cache, cache_fill) =
        if would_prefer_sidecar(source, params.preferences)
            && let Some(cache) = params.playback_cache
            && let Some((spec, chunks)) = cache.lookup_hit(
                source.track_id,
                &source.file_path,
                source.cue_start_ms,
                source.cue_end_ms,
                DecoderBackendId::FfmpegSidecar,
                params.cancel.as_ref(),
            )
        {
            let dec: Box<dyn AudioDecoder> = Box::new(CachedSampleDecoder::new(
                spec,
                DecoderBackendId::FfmpegSidecar,
                chunks,
            ));
            (dec, false, false, true, None)
        } else {
            let options = CodecOpenOptions {
                preferences: params.preferences,
                known_spec: None,
                ffmpeg_path: params.ffmpeg_path.map(Path::to_path_buf),
                ffprobe_path: params.ffprobe_path.map(Path::to_path_buf),
                cancel: params.cancel.clone(),
            };
            let opened = DecoderRegistry::open(&logical, &options).map_err(|err| err.message)?;
            let backend_id = opened.decoder.backend_id();
            let mut fill = None;
            let mut cache_hit_dec = None;
            if backend_id == DecoderBackendId::FfmpegSidecar
                && seek_seconds == 0.0
                && let Some(cache) = params.playback_cache
            {
                match cache.decoded_pcm(
                    source.track_id,
                    &source.file_path,
                    source.cue_start_ms,
                    source.cue_end_ms,
                    DecoderBackendId::FfmpegSidecar,
                    opened.decoder.spec(),
                    params.cancel.as_ref(),
                ) {
                    DecodedPcm::Hit { spec, chunks } => {
                        cache_hit_dec = Some(Box::new(CachedSampleDecoder::new(
                            spec,
                            DecoderBackendId::FfmpegSidecar,
                            chunks,
                        )) as Box<dyn AudioDecoder>);
                    }
                    DecodedPcm::Miss(maybe_fill) => {
                        fill = maybe_fill;
                    }
                }
            }
            if let Some(cached) = cache_hit_dec {
                (
                    cached,
                    opened.fallback_engaged,
                    opened.dts_in_wav_detected,
                    true,
                    None,
                )
            } else {
                (
                    opened.decoder,
                    opened.fallback_engaged,
                    opened.dts_in_wav_detected,
                    false,
                    fill,
                )
            }
        };

    let spec = decoder.spec().clone();
    let mqa_info = decoder.mqa_info();
    if seek_seconds > 0.0 {
        let target_frame = (seek_seconds * f64::from(spec.sample_rate.max(1)))
            .round()
            .max(0.0) as u64;
        decoder
            .seek_to_frame(target_frame)
            .map_err(|err| format!("seek to {seek_seconds:.3}s failed: {err}"))?;
    }

    let backend_id = decoder.backend_id();
    let seekable = matches!(
        backend_id,
        DecoderBackendId::Symphonia | DecoderBackendId::PureRustDsd | DecoderBackendId::ScarletBook
    ) || from_cache;

    Ok(OpenedCodecStream {
        decoder,
        spec,
        backend_id,
        mqa_info,
        fallback_engaged,
        dts_in_wav_detected,
        cache_fill,
        seekable,
        cancel: params.cancel,
        stream_error: params.stream_error,
    })
}

pub(super) fn build_pcm_pipeline(
    opened: OpenedCodecStream,
    device_format: Option<(NonZeroU16, NonZeroU32)>,
    resampler_phase: ResamplerPhaseMode,
    multichannel_policy: MultichannelOutputPolicy,
    feeder_dsp: Option<FeederDspConfig>,
) -> Result<OpenedPipeline, String> {
    let cfg = feeder_dsp.unwrap_or_default();
    let spec = opened.spec;
    let in_ch = spec.channels.max(1);
    let in_sr = spec.sample_rate.max(1);
    let out_ch = device_format.map_or(in_ch, |(ch, _)| ch.get());
    let dsd_gain_db = cfg.dsd_to_pcm_gain_db;

    let (dsd_decimator, dsd_to_pcm_active, pcm_in_sr) = if spec.sample_format
        == AudioSampleFormat::Dsd1
    {
        let target_hz = choose_dsd_pcm_rate(in_sr, device_format.map(|(_, sr)| sr.get()));
        let dec = DsdFirDecimator::new(in_ch, in_sr, target_hz, dsd_gain_db)
            .map_err(|err| err.to_string())?;
        let dsd_info = DsdRate::from_bit_rate(in_sr).map(|source_dsd_rate| SignalPathDsdToPcm {
            source_dsd_rate,
            target_pcm_hz: target_hz,
            gain_db: dsd_gain_db,
        });
        (Some(dec), dsd_info, target_hz)
    } else {
        (None, None, in_sr)
    };

    let out_sr = device_format.map_or(pcm_in_sr, |(_, sr)| sr.get());
    let mixer = ChannelMixer::with_policy(in_ch, out_ch, multichannel_policy)
        .map_err(|err| err.to_string())?;
    let active_out_ch = mixer.active_output_channels();

    let hdcd_expanded = Arc::new(AtomicBool::new(false));
    let hdcd_deemph = if cfg.auto_hdcd_expand || cfg.auto_cd_deemphasis {
        Some(HdcdDeemphasisStage::new(
            pcm_in_sr,
            in_ch,
            cfg.auto_hdcd_expand,
            cfg.auto_cd_deemphasis,
            cfg.has_preemph_tag,
        ))
    } else {
        None
    };
    let deemphasis_applied = hdcd_deemph
        .as_ref()
        .is_some_and(HdcdDeemphasisStage::deemphasis_active);

    let (feeder_dsp_chain, convolver_ir_name, dsp_meters, post_chain_sr, chain_tempo) =
        match cfg.workspace_chain {
            Some((chain, ir_name, meters)) => {
                let sr = chain.output_sample_rate().max(1);
                let tempo = chain.effective_tempo_factor();
                (Some(chain), ir_name, Some(meters), sr, tempo)
            }
            None => (None, None, None, pcm_in_sr, 1.0),
        };

    let resampler = MasteringResampler::new(
        post_chain_sr,
        out_sr,
        out_ch,
        resampler_phase,
        RESAMPLER_CHUNK_FRAMES,
    )
    .map_err(|err| err.to_string())?;

    let speed_clamped = if cfg.playback_speed.is_finite() {
        cfg.playback_speed.clamp(0.50, 2.00)
    } else {
        1.0
    };
    let (speed_wsola, speed_tempo) = if (speed_clamped - 1.0).abs() > 1.0e-4 {
        let proc = PitchTempoProcessor::new(
            out_ch,
            out_sr,
            PitchTempoConfig {
                speed_factor: speed_clamped,
                pitch_semitones: 0,
                fine_cents: 0,
                vinyl_linked: false,
            },
            RESAMPLER_CHUNK_FRAMES,
        )
        .map_err(|err| err.to_string())?;
        (Some(proc), speed_clamped)
    } else {
        (None, 1.0)
    };
    let effective_tempo = (chain_tempo * speed_tempo).clamp(0.25, 4.0);

    let channel_mix = (!mixer.is_identity()).then_some(SignalPathChannelMix {
        from_channels: in_ch,
        to_channels: active_out_ch,
    });
    let resampler_active = (pcm_in_sr != out_sr).then_some(SignalPathResampler {
        from_hz: pcm_in_sr,
        to_hz: out_sr,
        phase: resampler_phase,
    });

    let out_channels = NonZeroU16::new(out_ch).unwrap_or(NonZeroU16::MIN);
    let out_sample_rate = NonZeroU32::new(out_sr).unwrap_or(NonZeroU32::MIN);

    let silence_trimmer = cfg
        .trim_edge_silence
        .then(|| EdgeSilenceTrimmer::new(out_ch, pcm_in_sr));

    let pipeline = CodecPipelineSource {
        sample_buf: SampleBuffer::with_format(spec.sample_format),
        decoder: opened.decoder,
        in_channels: in_ch,
        out_channels,
        pcm_in_sr,
        out_sample_rate,
        dsd_decimator,
        hdcd_deemph,
        hdcd_expanded: Arc::clone(&hdcd_expanded),
        silence_trimmer,
        trim_scratch: Vec::new(),
        feeder_dsp_chain,
        dsp_meters,
        dsp_chain_scratch: Vec::new(),
        resample_scratch: Vec::new(),
        f64_scratch: Vec::new(),
        mix_scratch: Vec::new(),
        pending_out: Vec::new(),
        pending_pre_dsp: Vec::new(),
        dry_fifo: VecDeque::new(),
        dry_pop_scratch: Vec::new(),
        out_pos: 0,
        mixer,
        resampler,
        speed_wsola,
        effective_tempo,
        eof: false,
        cache_fill: opened.cache_fill,
        cancel: opened.cancel,
        stream_error: opened.stream_error,
    };

    Ok(OpenedPipeline {
        source: Box::new(pipeline),
        spec,
        backend_id: opened.backend_id,
        mqa_info: opened.mqa_info,
        dsd_to_pcm_active,
        fallback_engaged: opened.fallback_engaged,
        dts_in_wav_detected: opened.dts_in_wav_detected,
        channel_mix,
        resampler_active,
        hdcd_expanded,
        deemphasis_applied,
        convolver_ir_name,
        effective_tempo,
        seekable: opened.seekable,
    })
}

pub(in crate::player) fn build_raw_pipeline(
    opened: OpenedCodecStream,
    mode: RawPipelineMode,
    dsd_to_pcm_gain_db: i8,
) -> Result<OpenedRawPipeline, String> {
    let spec = opened.spec;
    let in_ch = spec.channels.max(1);
    let ch_nz = NonZeroU16::new(in_ch).unwrap_or(NonZeroU16::MIN);

    let (hw_rate, tap_rate, packer, tap_decimator) = match mode {
        RawPipelineMode::NativeDsd => {
            if spec.sample_format != AudioSampleFormat::Dsd1 {
                return Err("Native DSD raw pipeline requires 1-bit DSD source".to_owned());
            }
            let hw_sr = (spec.sample_rate / 32).max(1);
            let tap_hz = choose_dsd_pcm_rate(spec.sample_rate, None);
            let dec = DsdFirDecimator::new(in_ch, spec.sample_rate, tap_hz, dsd_to_pcm_gain_db)
                .map_err(|err| err.to_string())?;
            (
                NonZeroU32::new(hw_sr).unwrap_or(NonZeroU32::MIN),
                NonZeroU32::new(tap_hz).unwrap_or(NonZeroU32::MIN),
                None,
                Some(dec),
            )
        }
        RawPipelineMode::Dop { msb_aligned_in_32 } => {
            if spec.sample_format != AudioSampleFormat::Dsd1 {
                return Err("DoP raw pipeline requires 1-bit DSD source".to_owned());
            }
            let hw_sr = DsdRate::dop_carrier_hz(spec.sample_rate)
                .unwrap_or_else(|| (spec.sample_rate / 16).max(1));
            let fmt = if msb_aligned_in_32 {
                DopContainerFormat::S24MsbInU32
            } else {
                DopContainerFormat::S24LsbInU32
            };
            let tap_hz = choose_dsd_pcm_rate(spec.sample_rate, None);
            let dec = DsdFirDecimator::new(in_ch, spec.sample_rate, tap_hz, dsd_to_pcm_gain_db)
                .map_err(|err| err.to_string())?;
            (
                NonZeroU32::new(hw_sr).unwrap_or(NonZeroU32::MIN),
                NonZeroU32::new(tap_hz).unwrap_or(NonZeroU32::MIN),
                Some(DopPacker::new(in_ch, fmt)),
                Some(dec),
            )
        }
        RawPipelineMode::IntegerPcm => {
            if !spec.sample_format.is_integer() {
                return Err("Bit-perfect integer pipeline requires integer PCM source".to_owned());
            }
            let sr = NonZeroU32::new(spec.sample_rate.max(1)).unwrap_or(NonZeroU32::MIN);
            (sr, sr, None, None)
        }
    };

    let source = RawPipelineSource {
        decoder: opened.decoder,
        in_channels: ch_nz,
        hw_sample_rate: hw_rate,
        tap_sample_rate: tap_rate,
        mode,
        sample_buf: SampleBuffer::with_format(spec.sample_format),
        dop_packer: packer,
        dsd_carry: Vec::new(),
        tap_decimator,
        tap_f64_scratch: Vec::new(),
        pending_words: Vec::new(),
        pending_word_pos: 0,
        pending_tap: Vec::new(),
        pending_tap_pos: 0,
        eof: false,
        cache_fill: opened.cache_fill,
        cancel: opened.cancel,
        stream_error: opened.stream_error,
    };

    Ok(OpenedRawPipeline {
        source: Box::new(source),
        spec,
        backend_id: opened.backend_id,
        mqa_info: opened.mqa_info,
        fallback_engaged: opened.fallback_engaged,
        dts_in_wav_detected: opened.dts_in_wav_detected,
        seekable: opened.seekable,
    })
}

pub(super) fn choose_dsd_pcm_rate(dsd_rate_hz: u32, preferred_target_hz: Option<u32>) -> u32 {
    const SUPPORTED_RATIOS: [u32; 5] = [8, 16, 32, 64, 128];
    if let Some(pref) = preferred_target_hz
        && pref > 0
        && dsd_rate_hz.is_multiple_of(pref)
        && SUPPORTED_RATIOS.contains(&(dsd_rate_hz / pref))
    {
        return pref;
    }
    let candidates: &[u32] = if dsd_rate_hz.is_multiple_of(44_100) {
        &[88_200, 176_400, 352_800, 44_100]
    } else if dsd_rate_hz.is_multiple_of(48_000) {
        &[96_000, 192_000, 384_000, 48_000]
    } else {
        &[]
    };
    for &cand in candidates {
        if dsd_rate_hz.is_multiple_of(cand) && SUPPORTED_RATIOS.contains(&(dsd_rate_hz / cand)) {
            return cand;
        }
    }
    for ratio in [32, 64, 16, 128, 8] {
        if dsd_rate_hz.is_multiple_of(ratio) {
            return (dsd_rate_hz / ratio).max(1);
        }
    }
    88_200
}

/// Zero-latency-on-active-audio leading & trailing digital silence (`< -72 dBFS`) trimmer.
///
/// - Leading silence up to `MAX_LEADING_SILENCE_SECS` is dropped as soon as the first audible
///   frame arrives; if the entire track is silent up to EOF, buffered frames are emitted so pure
///   silent test fixtures retain non-zero duration.
/// - Consecutive silent frames after active audio are held in `trailing_run`; if another audible
///   frame follows, `trailing_run` was mid-track silence and is flushed immediately ahead of it.
///   If EOF arrives instead, `trailing_run` is discarded.
struct EdgeSilenceTrimmer {
    channels: usize,
    max_leading_samples: usize,
    max_trailing_samples: usize,
    seen_non_silent: bool,
    leading_exceeded: bool,
    leading_buf: Vec<f64>,
    trailing_run: VecDeque<f64>,
}

impl EdgeSilenceTrimmer {
    fn new(channels: u16, sample_rate: u32) -> Self {
        let ch = usize::from(channels.max(1));
        let sr = sample_rate.max(1) as usize;
        Self {
            channels: ch,
            max_leading_samples: sr
                .saturating_mul(MAX_LEADING_SILENCE_SECS as usize)
                .saturating_mul(ch),
            max_trailing_samples: sr
                .saturating_mul(MAX_TRAILING_SILENCE_SECS as usize)
                .saturating_mul(ch),
            seen_non_silent: false,
            leading_exceeded: false,
            leading_buf: Vec::new(),
            trailing_run: VecDeque::new(),
        }
    }

    #[inline]
    fn frame_is_silent(frame: &[f64]) -> bool {
        frame
            .iter()
            .all(|&s| !s.is_finite() || s.abs() < EDGE_SILENCE_THRESHOLD)
    }

    fn process(&mut self, input: &[f64], is_eof: bool, out: &mut Vec<f64>) {
        out.clear();
        let ch = self.channels;
        for frame in input.chunks_exact(ch) {
            let silent = Self::frame_is_silent(frame);
            if !self.seen_non_silent && !self.leading_exceeded {
                if silent {
                    if self.leading_buf.len() + ch <= self.max_leading_samples {
                        self.leading_buf.extend_from_slice(frame);
                    } else {
                        self.leading_exceeded = true;
                        self.leading_buf.clear();
                        out.extend_from_slice(frame);
                    }
                } else {
                    self.seen_non_silent = true;
                    self.leading_buf.clear();
                    out.extend_from_slice(frame);
                }
                continue;
            }

            if !silent {
                self.seen_non_silent = true;
                if !self.trailing_run.is_empty() {
                    let (a, b) = self.trailing_run.as_slices();
                    out.extend_from_slice(a);
                    out.extend_from_slice(b);
                    self.trailing_run.clear();
                }
                out.extend_from_slice(frame);
            } else {
                self.trailing_run.extend(frame.iter().copied());
                if self.trailing_run.len() > self.max_trailing_samples {
                    let excess = self.trailing_run.len() - self.max_trailing_samples;
                    for s in self.trailing_run.drain(..excess) {
                        out.push(s);
                    }
                }
            }
        }

        if is_eof {
            if !self.seen_non_silent && !self.leading_buf.is_empty() {
                out.extend_from_slice(&self.leading_buf);
                self.leading_buf.clear();
            }
            // Any frames remaining in `trailing_run` at EOF are true trailing silence -> discard!
            self.trailing_run.clear();
        }
    }
}

pub(super) struct CodecPipelineSource {
    decoder: Box<dyn AudioDecoder>,
    in_channels: u16,
    out_channels: NonZeroU16,
    pcm_in_sr: u32,
    out_sample_rate: NonZeroU32,
    sample_buf: SampleBuffer,
    dsd_decimator: Option<DsdFirDecimator>,
    hdcd_deemph: Option<HdcdDeemphasisStage>,
    hdcd_expanded: Arc<AtomicBool>,
    silence_trimmer: Option<EdgeSilenceTrimmer>,
    trim_scratch: Vec<f64>,
    feeder_dsp_chain: Option<DspNodeChain>,
    dsp_meters: Option<Arc<SharedDspMeters>>,
    dsp_chain_scratch: Vec<f64>,
    resample_scratch: Vec<f64>,
    f64_scratch: Vec<f64>,
    mix_scratch: Vec<f64>,
    pending_out: Vec<f64>,
    pending_pre_dsp: Vec<f32>,
    dry_fifo: VecDeque<f32>,
    dry_pop_scratch: Vec<f32>,
    out_pos: usize,
    mixer: ChannelMixer,
    resampler: MasteringResampler,
    speed_wsola: Option<PitchTempoProcessor>,
    effective_tempo: f64,
    eof: bool,
    cache_fill: Option<PcmCacheFill>,
    cancel: Option<DecodeCancelToken>,
    stream_error: Option<Arc<Mutex<Option<String>>>>,
}

impl BlockSource for CodecPipelineSource {
    fn channels(&self) -> NonZeroU16 {
        self.out_channels
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.out_sample_rate
    }

    fn has_pre_dsp_tap(&self) -> bool {
        self.feeder_dsp_chain.is_some()
    }

    fn read_block(&mut self, dst: &mut [f64]) -> usize {
        self.pull_blocks(dst, None)
    }

    fn read_block_with_pre_dsp(&mut self, dst: &mut [f64], dst_pre_dsp: &mut [f32]) -> usize {
        self.pull_blocks(dst, Some(dst_pre_dsp))
    }
}

impl CodecPipelineSource {
    fn record_error(&self, message: String) {
        if let Some(slot) = &self.stream_error {
            let mut guard = lock_mutex(slot);
            if guard.is_none() {
                *guard = Some(message);
            }
        }
    }

    fn align_dry_tap_to_output(&mut self, out_samples: usize, is_eof: bool) {
        self.pending_pre_dsp.clear();
        if self.feeder_dsp_chain.is_none() || out_samples == 0 {
            return;
        }
        let out_ch = usize::from(self.out_channels.get());
        let out_frames = out_samples / out_ch;
        if out_frames == 0 {
            return;
        }
        let out_sr = f64::from(self.out_sample_rate.get().max(1));
        let in_sr = f64::from(self.pcm_in_sr.max(1));
        let avail_dry_frames = self.dry_fifo.len() / out_ch;
        let consume_frames = if is_eof {
            avail_dry_frames
        } else {
            let ideal = ((out_frames as f64) * in_sr * self.effective_tempo / out_sr).round();
            (ideal.max(1.0) as usize).min(avail_dry_frames)
        };

        self.pending_pre_dsp.reserve(out_samples);
        if consume_frames == 0 {
            self.pending_pre_dsp.resize(out_samples, 0.0);
            return;
        }

        let consume_samples = consume_frames * out_ch;
        self.dry_pop_scratch.clear();
        self.dry_pop_scratch.reserve(consume_samples);
        for s in self.dry_fifo.drain(..consume_samples) {
            self.dry_pop_scratch.push(s);
        }

        if consume_frames == out_frames {
            self.pending_pre_dsp
                .extend_from_slice(&self.dry_pop_scratch);
            return;
        }

        let ratio = (consume_frames.saturating_sub(1)) as f64 / (out_frames.max(2) - 1) as f64;
        for f in 0..out_frames {
            let pos = (f as f64) * ratio;
            let idx0 = (pos.floor() as usize).min(consume_frames - 1);
            let idx1 = (idx0 + 1).min(consume_frames - 1);
            let frac = (pos - idx0 as f64) as f32;
            let base0 = idx0 * out_ch;
            let base1 = idx1 * out_ch;
            for c in 0..out_ch {
                let s0 = self.dry_pop_scratch[base0 + c];
                let s1 = self.dry_pop_scratch[base1 + c];
                self.pending_pre_dsp.push(s0 + (s1 - s0) * frac);
            }
        }
    }

    fn run_post_mix_stages(&mut self, dry_input: &[f64], is_eof: bool) -> bool {
        let out_ch = usize::from(self.out_channels.get());
        let stage_input: &[f64] = if let Some(trimmer) = self.silence_trimmer.as_mut() {
            trimmer.process(dry_input, is_eof, &mut self.trim_scratch);
            &self.trim_scratch
        } else {
            dry_input
        };

        if self.feeder_dsp_chain.is_some() && !stage_input.is_empty() {
            self.dry_fifo.extend(stage_input.iter().map(|&s| s as f32));
            let max_dry_cap = (self.out_sample_rate.get().max(48_000) as usize)
                .saturating_mul(2)
                .saturating_mul(out_ch);
            if self.dry_fifo.len() > max_dry_cap {
                let excess = self.dry_fifo.len() - max_dry_cap;
                self.dry_fifo.drain(..excess);
            }
        }

        if stage_input.is_empty() && !is_eof {
            self.pending_out.clear();
            self.pending_pre_dsp.clear();
            self.out_pos = 0;
            return true;
        }

        let resampler_input: &[f64] = if let Some(chain) = self.feeder_dsp_chain.as_mut() {
            if let Err(err) =
                chain.process_interleaved(stage_input, is_eof, &mut self.dsp_chain_scratch)
            {
                self.record_error(err.to_string());
                return false;
            }
            if let Some(meters) = &self.dsp_meters {
                meters.publish_from_chain(chain);
            }
            &self.dsp_chain_scratch
        } else {
            stage_input
        };

        self.pending_out.clear();
        self.out_pos = 0;

        if self.speed_wsola.is_some() {
            if let Err(err) = self.resampler.process_interleaved(
                resampler_input,
                is_eof,
                &mut self.resample_scratch,
            ) {
                self.record_error(err.to_string());
                return false;
            }
            if let Some(wsola) = self.speed_wsola.as_mut() {
                wsola.process_interleaved(&self.resample_scratch, is_eof, &mut self.pending_out);
            }
        } else if let Err(err) =
            self.resampler
                .process_interleaved(resampler_input, is_eof, &mut self.pending_out)
        {
            self.record_error(err.to_string());
            return false;
        }

        let out_len = (self.pending_out.len() / out_ch) * out_ch;
        self.pending_out.truncate(out_len);
        self.align_dry_tap_to_output(out_len, is_eof);
        true
    }

    fn pull_blocks(&mut self, dst: &mut [f64], mut dst_pre_dsp: Option<&mut [f32]>) -> usize {
        let out_ch = usize::from(self.out_channels.get());
        let cap = match dst_pre_dsp.as_deref() {
            Some(pre) => dst.len().min(pre.len()),
            None => dst.len(),
        };
        let aligned_cap = (cap / out_ch) * out_ch;
        let mut written = 0usize;

        while written < aligned_cap {
            if self
                .cancel
                .as_ref()
                .is_some_and(DecodeCancelToken::is_cancelled)
            {
                self.cache_fill.take();
                break;
            }
            if self.out_pos < self.pending_out.len() {
                let avail = self.pending_out.len() - self.out_pos;
                let need = aligned_cap - written;
                let take = (avail.min(need) / out_ch) * out_ch;
                if take > 0 {
                    let src_range = self.out_pos..self.out_pos + take;
                    dst[written..written + take]
                        .copy_from_slice(&self.pending_out[src_range.clone()]);
                    if let Some(pre) = dst_pre_dsp.as_deref_mut() {
                        if self.pending_pre_dsp.len() >= self.out_pos + take {
                            pre[written..written + take]
                                .copy_from_slice(&self.pending_pre_dsp[src_range]);
                        } else {
                            for (d, &s) in pre[written..written + take]
                                .iter_mut()
                                .zip(&self.pending_out[self.out_pos..self.out_pos + take])
                            {
                                *d = s as f32;
                            }
                        }
                    }
                    self.out_pos += take;
                    written += take;
                    continue;
                }
                break;
            }
            if self.eof {
                break;
            }

            self.sample_buf.clear();
            match self.decoder.read_chunk(&mut self.sample_buf) {
                Ok(0) => {
                    self.eof = true;
                    if let Some(fill) = self.cache_fill.take()
                        && !self
                            .cancel
                            .as_ref()
                            .is_some_and(DecodeCancelToken::is_cancelled)
                    {
                        fill.finish();
                    }
                    if !self.run_post_mix_stages(&[], true) {
                        break;
                    }
                }
                Ok(frames) => {
                    if let Some(fill) = &self.cache_fill {
                        fill.push(Arc::new(self.sample_buf.clone()));
                    }
                    let in_ch = usize::from(self.in_channels.max(1));
                    let converted = if let (Some(decimator), SampleBuffer::Dsd(dsd_bytes)) =
                        (self.dsd_decimator.as_mut(), &self.sample_buf)
                    {
                        let ratio =
                            (decimator.dsd_bit_rate() / decimator.target_sample_rate()).max(1);
                        let max_in_frames = (dsd_bytes.len() / in_ch).saturating_mul(8);
                        let max_out_frames = max_in_frames / ratio as usize + 8;
                        let needed = max_out_frames.saturating_mul(in_ch);
                        if self.f64_scratch.len() < needed {
                            self.f64_scratch.resize(needed, 0.0);
                        }
                        let out_frames =
                            decimator.process_dsd_bytes(dsd_bytes, &mut self.f64_scratch);
                        let count = out_frames.saturating_mul(in_ch);
                        if let Some(hdcd) = self.hdcd_deemph.as_mut()
                            && hdcd.deemphasis_active()
                        {
                            hdcd.process_f64_deemph_only(&mut self.f64_scratch[..count]);
                        }
                        count
                    } else if let (Some(hdcd), SampleBuffer::S16(s16_in)) =
                        (self.hdcd_deemph.as_mut(), &self.sample_buf)
                    {
                        let in_samples = frames * in_ch;
                        if self.f64_scratch.len() < in_samples {
                            self.f64_scratch.resize(in_samples, 0.0);
                        }
                        let active =
                            hdcd.process_s16_to_f64(s16_in, &mut self.f64_scratch[..in_samples]);
                        if active {
                            self.hdcd_expanded.store(true, Ordering::Release);
                        }
                        in_samples
                    } else {
                        let in_samples = frames * in_ch;
                        if self.f64_scratch.len() < in_samples {
                            self.f64_scratch.resize(in_samples, 0.0);
                        }
                        let count = samples_to_f64(
                            as_sample_slice(&self.sample_buf),
                            &mut self.f64_scratch[..in_samples],
                        );
                        if let Some(hdcd) = self.hdcd_deemph.as_mut()
                            && hdcd.deemphasis_active()
                        {
                            hdcd.process_f64_deemph_only(&mut self.f64_scratch[..count]);
                        }
                        count
                    };
                    let mixed_len = if self.mixer.is_identity() {
                        if self.mix_scratch.len() < converted {
                            self.mix_scratch.resize(converted, 0.0);
                        }
                        self.mix_scratch[..converted]
                            .copy_from_slice(&self.f64_scratch[..converted]);
                        converted
                    } else {
                        let mixed_samples = (converted / in_ch) * out_ch;
                        if self.mix_scratch.len() < mixed_samples {
                            self.mix_scratch.resize(mixed_samples, 0.0);
                        }
                        let mixed_frames = self.mixer.process_interleaved(
                            &self.f64_scratch[..converted],
                            &mut self.mix_scratch[..mixed_samples],
                        );
                        mixed_frames * out_ch
                    };

                    // Take a temporary borrow via index length to avoid self-borrow conflicts.
                    let mix_buf = std::mem::take(&mut self.mix_scratch);
                    let ok = self.run_post_mix_stages(&mix_buf[..mixed_len], false);
                    self.mix_scratch = mix_buf;
                    if !ok {
                        self.eof = true;
                        self.cache_fill.take();
                        break;
                    }
                }
                Err(err) => {
                    self.eof = true;
                    self.cache_fill.take();
                    if err.code != CodecErrorCode::Cancelled {
                        self.record_error(err.message);
                    }
                    break;
                }
            }
        }
        written
    }
}

struct RawPipelineSource {
    decoder: Box<dyn AudioDecoder>,
    in_channels: NonZeroU16,
    hw_sample_rate: NonZeroU32,
    tap_sample_rate: NonZeroU32,
    mode: RawPipelineMode,
    sample_buf: SampleBuffer,
    dop_packer: Option<DopPacker>,
    dsd_carry: Vec<u8>,
    tap_decimator: Option<DsdFirDecimator>,
    tap_f64_scratch: Vec<f64>,
    pending_words: Vec<u32>,
    pending_word_pos: usize,
    pending_tap: Vec<f32>,
    pending_tap_pos: usize,
    eof: bool,
    cache_fill: Option<PcmCacheFill>,
    cancel: Option<DecodeCancelToken>,
    stream_error: Option<Arc<Mutex<Option<String>>>>,
}

impl RawPipelineSource {
    fn record_error(&self, message: String) {
        if let Some(slot) = &self.stream_error {
            let mut guard = lock_mutex(slot);
            if guard.is_none() {
                *guard = Some(message);
            }
        }
    }

    fn process_dsd_from_sample_buf(&mut self, flush_eof: bool) {
        let ch = usize::from(self.in_channels.get());
        let new_bytes_start = self.dsd_carry.len();
        if let SampleBuffer::Dsd(bytes) = &self.sample_buf {
            self.dsd_carry.extend_from_slice(bytes);
        }
        let new_bytes_len = self.dsd_carry.len() - new_bytes_start;

        if let Some(dec) = self.tap_decimator.as_mut()
            && new_bytes_len > 0
        {
            let ratio = (dec.dsd_bit_rate() / dec.target_sample_rate()).max(1);
            let max_in_frames = (new_bytes_len / ch).saturating_mul(8);
            let max_out_frames = max_in_frames / ratio as usize + 8;
            let needed = max_out_frames.saturating_mul(ch);
            if self.tap_f64_scratch.len() < needed {
                self.tap_f64_scratch.resize(needed, 0.0);
            }
            let out_frames = dec.process_dsd_bytes(
                &self.dsd_carry[new_bytes_start..],
                &mut self.tap_f64_scratch,
            );
            let total = out_frames.saturating_mul(ch);
            self.pending_tap
                .extend(self.tap_f64_scratch[..total].iter().map(|&s| s as f32));
        }

        match self.mode {
            RawPipelineMode::Dop { .. } => {
                let pair_bytes = ch.saturating_mul(2);
                let usable = if flush_eof {
                    self.dsd_carry.len()
                } else {
                    (self.dsd_carry.len() / pair_bytes) * pair_bytes
                };
                if usable > 0
                    && let Some(packer) = &mut self.dop_packer
                {
                    let byte_frames = usable / ch;
                    let dop_frames = byte_frames.div_ceil(2);
                    let start = self.pending_words.len();
                    self.pending_words.resize(start + dop_frames * ch, 0);
                    let packed = packer.pack_dsd_bytes(
                        &self.dsd_carry[..usable],
                        &mut self.pending_words[start..],
                    );
                    self.pending_words.truncate(start + packed * ch);
                    self.dsd_carry.drain(..usable);
                }
            }
            RawPipelineMode::NativeDsd => {
                let group_bytes = ch.saturating_mul(4);
                let full_groups = self.dsd_carry.len() / group_bytes;
                let full_bytes = full_groups * group_bytes;
                for frame4 in self.dsd_carry[..full_bytes].chunks_exact(group_bytes) {
                    for c in 0..ch {
                        let b0 = frame4[c];
                        let b1 = frame4[ch + c];
                        let b2 = frame4[2 * ch + c];
                        let b3 = frame4[3 * ch + c];
                        self.pending_words
                            .push(u32::from_be_bytes([b0, b1, b2, b3]));
                    }
                }
                self.dsd_carry.drain(..full_bytes);
                if flush_eof && !self.dsd_carry.is_empty() {
                    let rem_frames = self.dsd_carry.len() / ch;
                    for c in 0..ch {
                        let b0 = if rem_frames > 0 {
                            self.dsd_carry[c]
                        } else {
                            DSD_SILENCE_BYTE
                        };
                        let b1 = if rem_frames > 1 {
                            self.dsd_carry[ch + c]
                        } else {
                            DSD_SILENCE_BYTE
                        };
                        let b2 = if rem_frames > 2 {
                            self.dsd_carry[2 * ch + c]
                        } else {
                            DSD_SILENCE_BYTE
                        };
                        let b3 = DSD_SILENCE_BYTE;
                        self.pending_words
                            .push(u32::from_be_bytes([b0, b1, b2, b3]));
                    }
                    self.dsd_carry.clear();
                }
            }
            RawPipelineMode::IntegerPcm => {}
        }
    }

    fn process_pcm_chunk(&mut self, frames: usize) {
        let ch = usize::from(self.in_channels.get());
        let expected_samples = frames.saturating_mul(ch);
        match &self.sample_buf {
            SampleBuffer::S16(v) => {
                self.pending_words.reserve(expected_samples);
                self.pending_tap.reserve(expected_samples);
                const SCALE: f32 = 1.0 / 32_768.0;
                for &s in v {
                    self.pending_words.push((i32::from(s) << 16) as u32);
                    self.pending_tap.push(f32::from(s) * SCALE);
                }
            }
            SampleBuffer::S24(v) => {
                self.pending_words.reserve(expected_samples);
                self.pending_tap.reserve(expected_samples);
                const SCALE: f64 = 1.0 / 8_388_608.0;
                for &s in v {
                    self.pending_words.push((s << 8) as u32);
                    self.pending_tap.push((f64::from(s) * SCALE) as f32);
                }
            }
            SampleBuffer::S32(v) => {
                self.pending_words.reserve(expected_samples);
                self.pending_tap.reserve(expected_samples);
                const SCALE: f64 = 1.0 / 2_147_483_648.0;
                for &s in v {
                    self.pending_words.push(s as u32);
                    self.pending_tap.push((f64::from(s) * SCALE) as f32);
                }
            }
            _ => {}
        }
    }
}

impl RawBlockSource for RawPipelineSource {
    fn channels(&self) -> NonZeroU16 {
        self.in_channels
    }

    fn sample_rate(&self) -> NonZeroU32 {
        self.hw_sample_rate
    }

    fn tap_channels(&self) -> NonZeroU16 {
        self.in_channels
    }

    fn tap_sample_rate(&self) -> NonZeroU32 {
        self.tap_sample_rate
    }

    fn read_raw_block(&mut self, dst_words: &mut [u32], dst_tap: &mut [f32]) -> RawReadResult {
        let ch = usize::from(self.in_channels.get());
        let words_cap = (dst_words.len() / ch) * ch;
        let tap_cap = (dst_tap.len() / ch) * ch;
        let mut words_written = 0usize;
        let mut tap_written = 0usize;

        loop {
            if self
                .cancel
                .as_ref()
                .is_some_and(DecodeCancelToken::is_cancelled)
            {
                self.cache_fill.take();
                break;
            }

            if self.pending_tap_pos < self.pending_tap.len() && tap_written < tap_cap {
                let avail = self.pending_tap.len() - self.pending_tap_pos;
                let need = tap_cap - tap_written;
                let take = (avail.min(need) / ch) * ch;
                if take > 0 {
                    dst_tap[tap_written..tap_written + take].copy_from_slice(
                        &self.pending_tap[self.pending_tap_pos..self.pending_tap_pos + take],
                    );
                    self.pending_tap_pos += take;
                    tap_written += take;
                }
            }

            if self.pending_word_pos < self.pending_words.len() {
                if words_written >= words_cap {
                    break;
                }
                let avail = self.pending_words.len() - self.pending_word_pos;
                let need = words_cap - words_written;
                let take = (avail.min(need) / ch) * ch;
                if take > 0 {
                    dst_words[words_written..words_written + take].copy_from_slice(
                        &self.pending_words[self.pending_word_pos..self.pending_word_pos + take],
                    );
                    self.pending_word_pos += take;
                    words_written += take;
                    continue;
                }
                break;
            }

            if self.eof {
                break;
            }

            self.pending_words.clear();
            self.pending_word_pos = 0;
            if self.pending_tap_pos >= self.pending_tap.len() {
                self.pending_tap.clear();
                self.pending_tap_pos = 0;
            } else if self.pending_tap_pos > 0 {
                self.pending_tap.drain(..self.pending_tap_pos);
                self.pending_tap_pos = 0;
            }

            self.sample_buf.clear();
            match self.decoder.read_chunk(&mut self.sample_buf) {
                Ok(0) => {
                    self.eof = true;
                    if let Some(fill) = self.cache_fill.take()
                        && !self
                            .cancel
                            .as_ref()
                            .is_some_and(DecodeCancelToken::is_cancelled)
                    {
                        fill.finish();
                    }
                    if matches!(
                        self.mode,
                        RawPipelineMode::NativeDsd | RawPipelineMode::Dop { .. }
                    ) {
                        self.sample_buf.clear();
                        self.process_dsd_from_sample_buf(true);
                    }
                }
                Ok(frames) => {
                    if let Some(fill) = &self.cache_fill {
                        fill.push(Arc::new(self.sample_buf.clone()));
                    }
                    let is_dsd = matches!(self.sample_buf, SampleBuffer::Dsd(_));
                    if is_dsd {
                        self.process_dsd_from_sample_buf(false);
                    } else {
                        self.process_pcm_chunk(frames);
                    }
                }
                Err(err) => {
                    self.eof = true;
                    self.cache_fill.take();
                    if err.code != CodecErrorCode::Cancelled {
                        self.record_error(err.message);
                    }
                    break;
                }
            }
        }

        RawReadResult {
            words_written,
            tap_samples_written: tap_written,
        }
    }
}

fn as_sample_slice(buf: &SampleBuffer) -> SampleSlice<'_> {
    match buf {
        SampleBuffer::S16(v) => SampleSlice::S16(v),
        SampleBuffer::S24(v) => SampleSlice::S24(v),
        SampleBuffer::S32(v) => SampleSlice::S32(v),
        SampleBuffer::F32(v) => SampleSlice::F32(v),
        SampleBuffer::F64(v) => SampleSlice::F64(v),
        SampleBuffer::Dsd(_) => SampleSlice::F32(&[]),
    }
}

fn would_prefer_sidecar(source: &AudioTrackSource, prefs: DecoderPreferences) -> bool {
    let codec = source.codec.trim().to_ascii_lowercase();
    let ext = source
        .file_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let container = source.container.trim().to_ascii_lowercase();

    match codec.as_str() {
        "opus" | "ape" | "tak" | "tta" | "shorten" | "shn" | "mpc" | "wma" | "wmav1" | "wmav2"
        | "wmapro" | "wmalossless" | "dts" | "dca" | "ac3" | "eac3" => return true,
        "dsf" => return prefs.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
        "dff" | "dsdiff" | "sacd" => return false,
        "flac" | "alac" => return prefs.lossless_pcm == DecoderEnginePreference::FfmpegSidecar,
        "pcm" | "wav" | "rf64" | "bwf" | "w64" | "aiff" | "caf" => {
            return prefs.uncompressed_pcm == DecoderEnginePreference::FfmpegSidecar;
        }
        "mp3" | "aac" | "vorbis" => {
            return prefs.lossy_audio == DecoderEnginePreference::FfmpegSidecar;
        }
        _ => {}
    }

    match ext
        .as_deref()
        .or((!container.is_empty()).then_some(container.as_str()))
    {
        Some("flac" | "alac") => prefs.lossless_pcm == DecoderEnginePreference::FfmpegSidecar,
        Some(
            "wav" | "wave" | "rf64" | "bwf" | "bw64" | "w64" | "aiff" | "aif" | "aifc" | "caf",
        ) => prefs.uncompressed_pcm == DecoderEnginePreference::FfmpegSidecar,
        Some("mp3" | "aac" | "m4a" | "m4b" | "mp4" | "ogg" | "oga" | "vorbis" | "mka" | "mkv") => {
            prefs.lossy_audio == DecoderEnginePreference::FfmpegSidecar
        }
        Some("dsf") => prefs.dsd_audio == DsdDecoderPreference::FfmpegSidecar,
        Some("dff" | "dsdiff" | "iso") => false,
        Some(
            "opus" | "ape" | "tak" | "tta" | "shn" | "shorten" | "mpc" | "wma" | "asf" | "dts"
            | "ac3" | "eac3",
        ) => true,
        _ => false,
    }
}

pub(super) fn native_preamp(source: &AudioTrackSource) -> Option<f64> {
    source.replay_gain_db.map(db_to_linear_f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_codec::CodecError;

    struct Synthetic6ChDecoder {
        total_frames: usize,
        cursor: usize,
        spec: AudioStreamSpec,
    }

    impl AudioDecoder for Synthetic6ChDecoder {
        fn spec(&self) -> &AudioStreamSpec {
            &self.spec
        }

        fn backend_id(&self) -> DecoderBackendId {
            DecoderBackendId::Symphonia
        }

        fn total_frames(&self) -> Option<u64> {
            Some(self.total_frames as u64)
        }

        fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
            out.clear();
            let remaining = self.total_frames.saturating_sub(self.cursor);
            let take = remaining.min(100);
            if take == 0 {
                return Ok(0);
            }
            *out = SampleBuffer::F32(Vec::with_capacity(take * 6));
            if let SampleBuffer::F32(v) = out {
                for i in 0..take {
                    let val = 0.5_f32 + ((self.cursor + i) as f32) * 0.001;
                    // Put signal on Front-Left and Front-Right; silence on C/LFE/SL/SR.
                    v.extend_from_slice(&[val, -val, 0.0, 0.0, 0.0, 0.0]);
                }
            }
            self.cursor += take;
            Ok(take)
        }

        fn seek_to_frame(&mut self, target_frame: u64) -> Result<u64, CodecError> {
            self.cursor = (target_frame as usize).min(self.total_frames);
            Ok(self.cursor as u64)
        }
    }

    #[test]
    fn always_stereo_downmix_on_6ch_device_preserves_all_frames_and_channel_alignment() {
        let total_frames = 300;
        let spec = AudioStreamSpec {
            sample_rate: 48_000,
            channels: 6,
            sample_format: AudioSampleFormat::F32,
            bits_per_sample: Some(32),
        };
        let opened = OpenedCodecStream {
            decoder: Box::new(Synthetic6ChDecoder {
                total_frames,
                cursor: 0,
                spec,
            }),
            spec: AudioStreamSpec {
                sample_rate: 48_000,
                channels: 6,
                sample_format: AudioSampleFormat::F32,
                bits_per_sample: Some(32),
            },
            backend_id: DecoderBackendId::Symphonia,
            mqa_info: None,
            fallback_engaged: false,
            dts_in_wav_detected: false,
            cache_fill: None,
            seekable: false,
            cancel: Some(DecodeCancelToken::new()),
            stream_error: Some(Arc::new(Mutex::new(None))),
        };

        let mut pipe = build_pcm_pipeline(
            opened,
            Some((
                NonZeroU16::new(6).unwrap(),
                NonZeroU32::new(48_000).unwrap(),
            )),
            ResamplerPhaseMode::LinearPhase,
            MultichannelOutputPolicy::AlwaysStereoDownmix,
            None,
        )
        .expect("pipeline builds");

        let mut out = vec![0.0_f64; 6000];
        let mut got_samples = 0_usize;
        loop {
            let n = pipe.source.read_block(&mut out[got_samples..]);
            if n == 0 {
                break;
            }
            got_samples += n;
        }
        assert_eq!(got_samples % 6, 0);
        let got_frames = got_samples / 6;
        assert_eq!(
            got_frames, total_frames,
            "AlwaysStereoDownmix must emit all 300 6ch frames without truncation"
        );
        // Check frame alignment: ch0 and ch1 have BS.775 power-normalized L/R values,
        // ch2..5 are zeroed.
        for f in 0..got_frames {
            let base = f * 6;
            let expected = (0.5_f64 + (f as f64) * 0.001) * std::f64::consts::FRAC_1_SQRT_2;
            assert!(
                (out[base] - expected).abs() < 1e-6,
                "frame {f} ch0 expected {expected}, got {}",
                out[base]
            );
            assert!(
                (out[base + 1] + expected).abs() < 1e-6,
                "frame {f} ch1 expected {}, got {}",
                -expected,
                out[base + 1]
            );
            assert_eq!(&out[base + 2..base + 6], &[0.0, 0.0, 0.0, 0.0]);
        }
    }

    struct OddChunkDsdDecoder {
        chunks: Vec<Vec<u8>>,
        idx: usize,
        spec: AudioStreamSpec,
    }

    impl AudioDecoder for OddChunkDsdDecoder {
        fn spec(&self) -> &AudioStreamSpec {
            &self.spec
        }

        fn backend_id(&self) -> DecoderBackendId {
            DecoderBackendId::PureRustDsd
        }

        fn total_frames(&self) -> Option<u64> {
            None
        }

        fn read_chunk(&mut self, out: &mut SampleBuffer) -> Result<usize, CodecError> {
            out.clear();
            let Some(chunk) = self.chunks.get(self.idx) else {
                return Ok(0);
            };
            self.idx += 1;
            let frames = (chunk.len() / usize::from(self.spec.channels)) * 8;
            *out = SampleBuffer::Dsd(chunk.clone());
            Ok(frames)
        }

        fn seek_to_frame(&mut self, _target_frame: u64) -> Result<u64, CodecError> {
            Ok(0)
        }
    }

    #[test]
    fn raw_dop_pipeline_handles_odd_length_dsd_chunks_and_eof_padding() {
        let spec = AudioStreamSpec {
            sample_rate: 2_822_400,
            channels: 2,
            sample_format: AudioSampleFormat::Dsd1,
            bits_per_sample: Some(1),
        };
        // 3 chunks of 2 bytes each (1 stereo byte-frame = half a DoP frame, `len % (2*ch) != 0`),
        // total 6 bytes = 3 byte-frames -> 1 full DoP frame + 1 0x69-padded EOF DoP frame.
        let opened = OpenedCodecStream {
            decoder: Box::new(OddChunkDsdDecoder {
                chunks: vec![vec![0xAA, 0x55], vec![0x11, 0x22], vec![0xCC, 0x33]],
                idx: 0,
                spec: spec.clone(),
            }),
            spec,
            backend_id: DecoderBackendId::PureRustDsd,
            mqa_info: None,
            fallback_engaged: false,
            dts_in_wav_detected: false,
            cache_fill: None,
            seekable: false,
            cancel: Some(DecodeCancelToken::new()),
            stream_error: Some(Arc::new(Mutex::new(None))),
        };
        let mut pipe = build_raw_pipeline(
            opened,
            RawPipelineMode::Dop {
                msb_aligned_in_32: true,
            },
            6,
        )
        .expect("raw dop pipeline");
        let mut words = [0_u32; 16];
        let mut tap = [0_f32; 16];
        let mut collected = Vec::new();
        loop {
            let res = pipe.source.read_raw_block(&mut words, &mut tap);
            if res.words_written == 0 {
                break;
            }
            collected.extend_from_slice(&words[..res.words_written]);
        }
        assert_eq!(
            collected,
            vec![0x05AA_1100, 0x0555_2200, 0xFACC_6900, 0xFA33_6900]
        );
    }

    #[test]
    fn edge_silence_trimmer_removes_leading_and_trailing_silence_while_preserving_mid_track_silence()
     {
        let mut trimmer = EdgeSilenceTrimmer::new(2, 100);
        let mut input = Vec::new();
        // 10 frames leading silence
        input.extend(std::iter::repeat_n(0.0, 20));
        // 5 frames signal
        input.extend(std::iter::repeat_n(0.5, 10));
        // 4 frames mid-track silence (must be preserved!)
        input.extend(std::iter::repeat_n(0.0, 8));
        // 5 frames signal
        input.extend(std::iter::repeat_n(0.25, 10));
        // 12 frames trailing silence (must be trimmed at EOF!)
        input.extend(std::iter::repeat_n(0.0, 24));

        let mut out = Vec::new();
        trimmer.process(&input, true, &mut out);
        assert_eq!(out.len(), (5 + 4 + 5) * 2);
        assert!((out[0] - 0.5).abs() < 1e-12);
        assert!((out[out.len() - 1] - 0.25).abs() < 1e-12);
    }
}
