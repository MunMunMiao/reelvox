//! Shared audio stream, seamless transition, decoder, pure-native output hardware controls,
//! and unified `信号链` (`SignalChainSnapshot`) contracts.

use crate::dsp::{CrossfeedPreset, DspProcessorKind, DspWorkspaceSettings, ResamplerPhaseMode};
use serde::{Deserialize, Serialize};

const fn default_true() -> bool {
    true
}

const fn default_crossfade_secs() -> f32 {
    4.0
}

/// Native sample representation produced by decoders without implicit lossy coercion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioSampleFormat {
    S16,
    S24,
    S32,
    F32,
    F64,
    Dsd1,
}

impl AudioSampleFormat {
    pub const fn bits(self) -> u8 {
        match self {
            Self::S16 => 16,
            Self::S24 => 24,
            Self::S32 | Self::F32 => 32,
            Self::F64 => 64,
            Self::Dsd1 => 1,
        }
    }

    pub const fn is_integer(self) -> bool {
        matches!(self, Self::S16 | Self::S24 | Self::S32)
    }

    pub const fn is_dsd(self) -> bool {
        matches!(self, Self::Dsd1)
    }
}

/// Standard 1-bit DSD modulation rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdRate {
    Dsd64,
    Dsd128,
    Dsd256,
    Dsd512,
}

impl DsdRate {
    pub const fn from_bit_rate(hz: u32) -> Option<Self> {
        match hz {
            2_822_400 => Some(Self::Dsd64),
            5_644_800 => Some(Self::Dsd128),
            11_289_600 => Some(Self::Dsd256),
            22_579_200 => Some(Self::Dsd512),
            _ => None,
        }
    }

    pub const fn bit_rate_hz(self) -> u32 {
        match self {
            Self::Dsd64 => 2_822_400,
            Self::Dsd128 => 5_644_800,
            Self::Dsd256 => 11_289_600,
            Self::Dsd512 => 22_579_200,
        }
    }

    pub const fn dop_carrier_hz(hz: u32) -> Option<u32> {
        match hz {
            2_822_400 | 3_072_000 | 5_644_800 | 6_144_000 | 11_289_600 | 12_288_000
            | 22_579_200 | 24_576_000 => Some(hz / 16),
            _ => None,
        }
    }
}

/// Identified MQA stream variant (read-only passthrough metadata).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MqaVariant {
    Mqa,
    MqaStudio,
}

/// Read-only MQA stream metadata detected from container tags and 24-bit LSB syncwords.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MqaStreamInfo {
    pub variant: MqaVariant,
    pub original_sample_rate: Option<u32>,
}

/// Static audio stream specification reported by a decoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioStreamSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: AudioSampleFormat,
    pub bits_per_sample: Option<u8>,
}

/// Automix transition style (`基础衔接 / 进阶分频 / 滤波接歌`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AutomixStyle {
    #[default]
    Basic,
    Multiband,
    FilterSweep,
}

/// Four-mode seamless track transition mode (`关闭 / 零间隙 / 淡入淡出 / 智能混音 Automix`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SeamlessMode {
    Off,
    #[default]
    Gapless,
    #[serde(rename_all = "camelCase")]
    Crossfade {
        #[serde(default = "default_crossfade_secs")]
        duration_secs: f32,
        #[serde(default = "default_true")]
        keep_album_gapless: bool,
    },
    #[serde(rename_all = "camelCase")]
    Automix {
        #[serde(default)]
        style: AutomixStyle,
    },
}

/// Multi-mode seamless playback & edge-silence trimming configuration (`Page 05 · 03`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeamlessPlaybackSettings {
    pub mode: SeamlessMode,
    pub trim_edge_silence: bool,
}

impl Default for SeamlessPlaybackSettings {
    fn default() -> Self {
        Self {
            mode: SeamlessMode::Gapless,
            trim_edge_silence: false,
        }
    }
}

/// Built-in decoder backend identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecoderBackendId {
    Symphonia,
    FfmpegSidecar,
    PureRustDsd,
    ScarletBook,
}

impl DecoderBackendId {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Symphonia => "Symphonia",
            Self::FfmpegSidecar => "FFmpeg",
            Self::PureRustDsd => "Pure Rust DSD",
            Self::ScarletBook => "ScarletBook SACD",
        }
    }
}

/// User preference for selecting a decoder engine within a PCM/lossy format family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DecoderEnginePreference {
    #[default]
    Auto,
    Symphonia,
    FfmpegSidecar,
}

/// User preference for selecting a DSD audio decoder engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdDecoderPreference {
    #[default]
    Auto,
    PureRustDsd,
    FfmpegSidecar,
}

/// Area import policy when scanning/decoding SACD `.iso` disc images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SacdAreaPreference {
    #[default]
    PreferStereo,
    PreferMultichannel,
    ImportBoth,
}

/// Per-format-family decoder engine preferences, fallback policy, and CD mastering restoration (`Page 05 · 03`).
///
/// All four format families default to `Auto`, and both `auto_hdcd_expand` and `auto_cd_deemphasis`
/// default to `true` (moved from DSP into the decoding contract).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoderPreferences {
    #[serde(default)]
    pub lossless_pcm: DecoderEnginePreference,
    #[serde(default)]
    pub uncompressed_pcm: DecoderEnginePreference,
    #[serde(default)]
    pub lossy_audio: DecoderEnginePreference,
    #[serde(default)]
    pub dsd_audio: DsdDecoderPreference,
    #[serde(default = "default_true")]
    pub auto_fallback: bool,
    #[serde(default)]
    pub sacd_area_preference: SacdAreaPreference,
    #[serde(default = "default_true")]
    pub auto_hdcd_expand: bool,
    #[serde(default = "default_true")]
    pub auto_cd_deemphasis: bool,
}

impl Default for DecoderPreferences {
    fn default() -> Self {
        Self {
            lossless_pcm: DecoderEnginePreference::Auto,
            uncompressed_pcm: DecoderEnginePreference::Auto,
            lossy_audio: DecoderEnginePreference::Auto,
            dsd_audio: DsdDecoderPreference::Auto,
            auto_fallback: true,
            sacd_area_preference: SacdAreaPreference::PreferStereo,
            auto_hdcd_expand: true,
            auto_cd_deemphasis: true,
        }
    }
}

/// Output device access mode (`共享混音 / 独占设备 / 独占源码直通`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputAccessMode {
    #[default]
    Shared,
    Exclusive,
    ExclusiveBitPerfect,
}

/// Hardware ring/DMA buffer duration (`自动 / 25..500 ms`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HardwareBufferDuration {
    #[default]
    Auto,
    Ms25,
    Ms50,
    Ms100,
    Ms200,
    Ms500,
}

impl HardwareBufferDuration {
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Ms25,
        Self::Ms50,
        Self::Ms100,
        Self::Ms200,
        Self::Ms500,
    ];

    pub const fn duration_ms(self) -> Option<u32> {
        match self {
            Self::Auto => None,
            Self::Ms25 => Some(25),
            Self::Ms50 => Some(50),
            Self::Ms100 => Some(100),
            Self::Ms200 => Some(200),
            Self::Ms500 => Some(500),
        }
    }
}

/// Policy for releasing exclusive device hog/lock while playback is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExclusiveReleasePolicy {
    Immediate,
    #[default]
    After2s,
    After10s,
    KeepHeld,
}

impl ExclusiveReleasePolicy {
    pub const ALL: [Self; 4] = [
        Self::Immediate,
        Self::After2s,
        Self::After10s,
        Self::KeepHeld,
    ];

    pub const fn delay_ms(self) -> Option<u64> {
        match self {
            Self::Immediate => Some(0),
            Self::After2s => Some(2_000),
            Self::After10s => Some(10_000),
            Self::KeepHeld => None,
        }
    }
}

/// Windows WASAPI exclusive buffer transport mode (rendered in UI only on `SupportedPlatform::Win32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WasapiExclusiveTransport {
    /// Prefer Event-Driven, automatically falling back to Push/Polling if rejected by driver.
    #[default]
    Auto,
    EventDriven,
    PushPolling,
}

/// Hardware sample-rate ceiling for S/PDIF Toslink/Coax receivers (`自动探测 / 48..768 kHz`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MaxHardwareSampleRate {
    #[default]
    AutoDetect,
    Hz48000,
    Hz96000,
    Hz192000,
    Hz384000,
    Hz768000,
}

impl MaxHardwareSampleRate {
    pub const ALL: [Self; 6] = [
        Self::AutoDetect,
        Self::Hz48000,
        Self::Hz96000,
        Self::Hz192000,
        Self::Hz384000,
        Self::Hz768000,
    ];

    pub const fn max_hz(self) -> Option<u32> {
        match self {
            Self::AutoDetect => None,
            Self::Hz48000 => Some(48_000),
            Self::Hz96000 => Some(96_000),
            Self::Hz192000 => Some(192_000),
            Self::Hz384000 => Some(384_000),
            Self::Hz768000 => Some(768_000),
        }
    }
}

/// Hardware integer bit-depth ceiling (`自动探测 / 16 / 24 / 32-bit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MaxHardwareBitDepth {
    #[default]
    AutoDetect,
    Bit16,
    Bit24,
    Bit32,
}

impl MaxHardwareBitDepth {
    pub const ALL: [Self; 4] = [Self::AutoDetect, Self::Bit16, Self::Bit24, Self::Bit32];

    pub const fn max_bits(self) -> Option<u8> {
        match self {
            Self::AutoDetect => None,
            Self::Bit16 => Some(16),
            Self::Bit24 => Some(24),
            Self::Bit32 => Some(32),
        }
    }
}

/// Volume attenuation stage (`64-bit 软件音量 / DAC 硬件音量 / 固定 0 dBFS 满幅直出`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VolumeControlMode {
    #[default]
    Software64Bit,
    HardwareDevice,
    FixedZeroDbfs,
}

/// DSD-to-PCM decimation level compensation (`0 dB / +3 dB / +6 dB` Scarlet Book default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdToPcmGainDb {
    ZeroDb,
    Plus3Db,
    #[default]
    Plus6Db,
}

impl DsdToPcmGainDb {
    pub const ALL: [Self; 3] = [Self::ZeroDb, Self::Plus3Db, Self::Plus6Db];

    pub const fn gain_db(self) -> i8 {
        match self {
            Self::ZeroDb => 0,
            Self::Plus3Db => 3,
            Self::Plus6Db => 6,
        }
    }
}

/// DSD hardware transport negotiation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DsdTransportMode {
    #[default]
    Auto,
    DopOnly,
    PcmConvert,
}

/// Policy for multichannel playback against stereo or multichannel devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MultichannelOutputPolicy {
    #[default]
    AutoDownmixToDevice,
    AlwaysStereoDownmix,
    MultichannelPassthrough,
}

/// Preferred encoder backend for FLAC transcoding (legacy wire compatibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlacEncoderPreference {
    #[default]
    Auto,
    PureRustFlacenc,
    Ffmpeg,
}

/// Preferred encoder backend for AAC transcoding (legacy wire compatibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AacEncoderPreference {
    #[default]
    Auto,
    PlatformNative,
    Ffmpeg,
}

/// Preferred encoder backend for uncompressed PCM (legacy wire compatibility).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PcmEncoderPreference {
    #[default]
    Auto,
    PureRustPcm,
    Ffmpeg,
}

/// Legacy global encoder preferences kept for deserialization compatibility;
/// UI v2 couples encoder choice directly inside each [`crate::TranscodePresetConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EncoderPreferences {
    pub flac_encoder: FlacEncoderPreference,
    pub aac_encoder: AacEncoderPreference,
    pub uncompressed_pcm_encoder: PcmEncoderPreference,
}

/// SACD disc area identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SacdAreaKind {
    Stereo,
    Multichannel,
}

/// Virtual subtrack locator inside SACD `.iso` images or multi-track `.dff` containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VirtualSubtrackLocator {
    Sacd { area: SacdAreaKind, track_no: u16 },
    DffTrack { track_no: u16 },
}

impl VirtualSubtrackLocator {
    pub fn format_track_key(&self, path: &str) -> String {
        match self {
            Self::Sacd {
                area: SacdAreaKind::Stereo,
                track_no,
            } => format!("sacd:{path}#stereo:{track_no}"),
            Self::Sacd {
                area: SacdAreaKind::Multichannel,
                track_no,
            } => format!("sacd:{path}#multi:{track_no}"),
            Self::DffTrack { track_no } => format!("dff:{path}#track:{track_no}"),
        }
    }

    pub fn from_track_key(track_key: &str) -> Option<(&str, Self)> {
        fn parse_track_no(raw: &str) -> Option<u16> {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let track_no = raw.parse::<u16>().ok()?;
            if track_no == 0 { None } else { Some(track_no) }
        }

        if let Some(rest) = track_key.strip_prefix("sacd:") {
            let (path, fragment) = rest.rsplit_once('#')?;
            if path.is_empty() {
                return None;
            }
            if let Some(num) = fragment.strip_prefix("stereo:") {
                let track_no = parse_track_no(num)?;
                return Some((
                    path,
                    Self::Sacd {
                        area: SacdAreaKind::Stereo,
                        track_no,
                    },
                ));
            }
            if let Some(num) = fragment.strip_prefix("multi:") {
                let track_no = parse_track_no(num)?;
                return Some((
                    path,
                    Self::Sacd {
                        area: SacdAreaKind::Multichannel,
                        track_no,
                    },
                ));
            }
            return None;
        }
        if let Some(rest) = track_key.strip_prefix("dff:") {
            let (path, fragment) = rest.rsplit_once('#')?;
            if path.is_empty() {
                return None;
            }
            if let Some(num) = fragment.strip_prefix("track:") {
                let track_no = parse_track_no(num)?;
                return Some((path, Self::DffTrack { track_no }));
            }
            return None;
        }
        None
    }
}

/// Quantization dither mode for integer hardware output buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DitherMode {
    Off,
    #[default]
    Tpdf,
    Shibata,
}

impl DitherMode {
    pub const fn short_label(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Tpdf => Some("TPDF"),
            Self::Shibata => Some("Shibata"),
        }
    }
}

/// Physical audio output device metadata & probed hardware capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_system_default: bool,
    pub default_sample_rate: Option<u32>,
    pub default_channels: Option<u16>,
    pub default_sample_format: Option<String>,
    #[serde(default)]
    pub supports_exclusive: bool,
    #[serde(default)]
    pub supports_dop: bool,
    #[serde(default)]
    pub supports_native_dsd: bool,
    #[serde(default)]
    pub supports_hardware_volume: bool,
    #[serde(default)]
    pub supported_exclusive_rates: Vec<u32>,
    #[serde(default)]
    pub supported_bit_depths: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_channels: Option<u16>,
    /// True on Linux when an ALSA `hw:` card is temporarily held by PipeWire/PulseAudio (`EBUSY`),
    /// so the device stays selectable in the dropdown instead of being falsely hidden.
    #[serde(default)]
    pub busy_by_sound_server: bool,
}

/// Channel conversion summary in the live signal path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPathChannelMix {
    pub from_channels: u16,
    pub to_channels: u16,
}

/// Resampling stage summary in the live signal path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPathResampler {
    pub from_hz: u32,
    pub to_hz: u32,
    pub phase: ResamplerPhaseMode,
}

/// Active hardware transport kind in the signal path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActiveTransportKind {
    #[default]
    Pcm,
    Dop,
    NativeDsd,
}

/// Reason why player volume slider is locked at `0 dBFS` (`1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BitPerfectLockReason {
    NativeDsd,
    DsdDop,
    MqaPassthrough,
    UserExclusiveBitPerfect,
    FixedZeroDbfs,
    HardwareVolumeUnsupported,
}

/// DSD-to-PCM FIR decimation stage summary in the live signal path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPathDsdToPcm {
    pub source_dsd_rate: DsdRate,
    pub target_pcm_hz: u32,
    pub gain_db: i8,
}

/// Quality tier badge displayed at the top of the unified `信号链` popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignalQualityTier {
    BitPerfect,
    #[default]
    Float64Processing,
}

/// Kind of stage in the flat unified `信号链` (`音源文件 → 音频解码 → [各启用 DSP] → [输出量化] → 音频输出`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum SignalChainStageKind {
    Source,
    Decoder,
    #[serde(rename_all = "camelCase")]
    Dsp {
        node_id: String,
        processor_kind: DspProcessorKind,
    },
    Quantizer,
    Output,
}

/// One flat node in the unified `信号链` visualization (`Page 03 · 01, 04` & `Page 04 · 09`).
///
/// Active DSP processors appear directly as first-class sibling stages (never nested inside a
/// separate `"DSP 链"` sub-box); when no DSP is active, zero DSP or empty placeholder nodes exist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalChainStage {
    pub kind: SignalChainStageKind,
    pub title: String,
    pub detail: String,
}

/// Unified flat `信号链` view-model rendered by the `24px` bottom status bar and its upward popover.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalChainSnapshot {
    pub quality: SignalQualityTier,
    pub footer_line: String,
    pub stages: Vec<SignalChainStage>,
    pub dsp_suppressed_by_bit_perfect: bool,
}

/// Live audio signal path snapshot from source decoder through DSP to output hardware.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPathSnapshot {
    pub bit_perfect_integer: bool,
    pub source_summary: String,
    pub decoder_backend: DecoderBackendId,
    pub fallback_engaged: bool,
    pub dts_in_wav_detected: bool,
    pub internal_precision: String,
    pub channel_mix: Option<SignalPathChannelMix>,
    pub resampler_active: Option<SignalPathResampler>,
    pub replay_gain_centi_db: Option<i32>,
    pub eq_active_bands: u8,
    pub volume_percent: u8,
    pub dither_applied: Option<DitherMode>,
    pub output_device_name: String,
    pub output_format_summary: String,
    #[serde(default)]
    pub output_access_mode: OutputAccessMode,
    #[serde(default)]
    pub active_transport: ActiveTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_perfect_lock_reason: Option<BitPerfectLockReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqa_info: Option<MqaStreamInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsd_to_pcm_active: Option<SignalPathDsdToPcm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_fallback_reason: Option<String>,
    #[serde(default)]
    pub dsp_suppressed_by_bit_perfect: bool,
    #[serde(default)]
    pub hdcd_expanded: bool,
    #[serde(default)]
    pub deemphasis_applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convolver_ir_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfeed_active: Option<CrossfeedPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness_gain_centi_db: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upsample_factor: Option<u8>,
    #[serde(default)]
    pub clipping_detected: bool,
}

impl SignalPathSnapshot {
    /// Projects this low-level telemetry snapshot + active [`DspWorkspaceSettings`] into the
    /// unified flat [`SignalChainSnapshot`] for the `24px` bottom status bar and `信号链` popover.
    pub fn build_signal_chain(&self, dsp: &DspWorkspaceSettings) -> SignalChainSnapshot {
        let mut stages = Vec::with_capacity(6);
        stages.push(SignalChainStage {
            kind: SignalChainStageKind::Source,
            title: self.source_summary.clone(),
            detail: self
                .mqa_info
                .map(|mqa| match mqa.variant {
                    MqaVariant::Mqa => "MQA".to_owned(),
                    MqaVariant::MqaStudio => "MQA Studio".to_owned(),
                })
                .unwrap_or_default(),
        });

        let mut decoder_detail = self.decoder_backend.display_name().to_owned();
        if self.hdcd_expanded {
            decoder_detail.push_str(" · HDCD 20-bit");
        }
        if self.deemphasis_applied {
            decoder_detail.push_str(" · CD 去加重");
        }
        stages.push(SignalChainStage {
            kind: SignalChainStageKind::Decoder,
            title: decoder_detail.clone(),
            detail: self.internal_precision.clone(),
        });

        let mut dsp_summaries = Vec::new();
        if !self.dsp_suppressed_by_bit_perfect && !self.bit_perfect_integer {
            for node in dsp.active_nodes() {
                let summary = node.processor.short_summary();
                dsp_summaries.push(summary.clone());
                stages.push(SignalChainStage {
                    kind: SignalChainStageKind::Dsp {
                        node_id: node.id.clone(),
                        processor_kind: node.kind(),
                    },
                    title: summary,
                    detail: "64-bit Float".to_owned(),
                });
            }
        }

        if !dsp_summaries.is_empty()
            && let Some(dither) = self.dither_applied.and_then(DitherMode::short_label)
        {
            stages.push(SignalChainStage {
                kind: SignalChainStageKind::Quantizer,
                title: format!("{dither} 量化抖动"),
                detail: self.output_format_summary.clone(),
            });
        }

        let output_title = if self.output_device_name.is_empty() {
            self.output_format_summary.clone()
        } else {
            format!(
                "{} · {}",
                self.output_format_summary, self.output_device_name
            )
        };
        stages.push(SignalChainStage {
            kind: SignalChainStageKind::Output,
            title: output_title,
            detail: self.output_device_name.clone(),
        });

        let footer_line = if dsp_summaries.is_empty() {
            format!(
                "{} → {} → {}",
                self.source_summary, decoder_detail, self.output_format_summary
            )
        } else {
            let dsp_joined = dsp_summaries.join(" · ");
            let tail = match self.dither_applied.and_then(DitherMode::short_label) {
                Some(dither) => format!("{dither} · {}", self.output_format_summary),
                None => self.output_format_summary.clone(),
            };
            format!("{} → {} → {}", self.source_summary, dsp_joined, tail)
        };

        let quality = if self.bit_perfect_integer {
            SignalQualityTier::BitPerfect
        } else {
            SignalQualityTier::Float64Processing
        };

        SignalChainSnapshot {
            quality,
            footer_line,
            stages,
            dsp_suppressed_by_bit_perfect: self.dsp_suppressed_by_bit_perfect,
        }
    }
}
