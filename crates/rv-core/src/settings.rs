//! Persisted application settings and partial patches (100% SQLite-backed).

use crate::audio::{
    DecoderPreferences, DitherMode, DsdToPcmGainDb, DsdTransportMode, EncoderPreferences,
    ExclusiveReleasePolicy, HardwareBufferDuration, MaxHardwareBitDepth, MaxHardwareSampleRate,
    MultichannelOutputPolicy, OutputAccessMode, SacdAreaPreference, SeamlessMode,
    SeamlessPlaybackSettings, VolumeControlMode, WasapiExclusiveTransport,
};
use crate::columns::CORE_COLUMN_IDS;
use crate::dsp::{DspWorkspaceSettings, ResamplerPhaseMode};
use crate::ids::{
    ColorThemeId, ColumnId, LogLevel, PlaybackMode, SettingsKey, ThemePreference, UiFontSize,
};
use crate::locale::Locale;
use crate::net::NetworkProxySettings;
use crate::transcode::TranscodePresetConfig;
use crate::workspace::WorkspaceState;
use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

fn deserialize_columns<'de, D>(deserializer: D) -> Result<Vec<ColumnId>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<String>::deserialize(deserializer)?;
    let had_legacy_health = raw.iter().any(|key| key == "health");
    let mut columns = Vec::with_capacity(raw.len());
    for key in raw {
        if key == "health" {
            continue;
        }
        let column = ColumnId::deserialize(
            IntoDeserializer::<serde::de::value::Error>::into_deserializer(key),
        )
        .map_err(serde::de::Error::custom)?;
        columns.push(column);
    }
    if columns.is_empty() && had_legacy_health {
        columns = CORE_COLUMN_IDS.to_vec();
    }
    Ok(columns)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySettings {
    #[serde(deserialize_with = "deserialize_columns")]
    pub columns: Vec<ColumnId>,
    pub column_widths: BTreeMap<String, i64>,
    #[serde(default)]
    pub auto_size_columns: bool,
    #[serde(default)]
    pub column_weights: BTreeMap<String, i64>,
    #[serde(default)]
    pub sacd_area_preference: SacdAreaPreference,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        Self {
            columns: CORE_COLUMN_IDS.to_vec(),
            column_widths: BTreeMap::new(),
            auto_size_columns: true,
            column_weights: BTreeMap::new(),
            sacd_area_preference: SacdAreaPreference::default(),
        }
    }
}

/// Lyrics read/write preferences (`偏好设置 > 歌词 > 读写设置`, `Page 05 · 07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LyricsReadSource {
    #[default]
    EmbeddedFirstThenLrc,
    LrcFirstThenEmbedded,
    EmbeddedOnly,
    ExternalLrcOnly,
}

/// Destination policy when saving lyrics from the continuous lyrics editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LyricsSaveTarget {
    #[default]
    EmbeddedAndLrc,
    EmbeddedOnly,
    ExternalLrcOnly,
}

/// External `.lrc` text encoding (`UTF-8 无 BOM` vs `UTF-8 BOM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LrcFileEncoding {
    #[default]
    Utf8NoBom,
    Utf8WithBom,
}

/// Fractional-second precision when formatting LRC timestamps (`[mm:ss.xx]` vs `[mm:ss.xxx]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LrcTimestampPrecision {
    #[default]
    TwoDigits,
    ThreeDigits,
}

/// Persisted settings for the `歌词` plugin (`AppSettings.lyrics`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LyricsSettings {
    pub read_source: LyricsReadSource,
    pub save_target: LyricsSaveTarget,
    pub lrc_encoding: LrcFileEncoding,
    pub timestamp_precision: LrcTimestampPrecision,
}

pub const DEFAULT_DAC_RATE_SWITCH_DELAY_MS: u16 = 150;
pub const MAX_DAC_RATE_SWITCH_DELAY_MS: u16 = 500;
pub const DEFAULT_PLAYBACK_CACHE_LIMIT_BYTES: i64 = 512 * 1024 * 1024;
pub const DEFAULT_COVER_CACHE_LIMIT_BYTES: i64 = 256 * 1024 * 1024;

const fn default_true() -> bool {
    true
}

const fn default_dac_rate_switch_delay_ms() -> u16 {
    DEFAULT_DAC_RATE_SWITCH_DELAY_MS
}

const fn default_cover_cache_limit_bytes() -> Option<i64> {
    Some(DEFAULT_COVER_CACHE_LIMIT_BYTES)
}

fn default_transcode_presets() -> Vec<TranscodePresetConfig> {
    TranscodePresetConfig::builtin_defaults()
}

fn deserialize_dac_rate_switch_delay_ms<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(u16::deserialize(deserializer)?.min(MAX_DAC_RATE_SWITCH_DELAY_MS))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSettings {
    /// Realtime player volume persisted across sessions (never edited inside `偏好设置`).
    pub volume: f64,
    #[serde(deserialize_with = "Option::deserialize")]
    pub cache_limit_bytes: Option<i64>,
    pub cover_cache_limit_bytes: Option<i64>,
    pub mode: PlaybackMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device_id: Option<String>,
    pub pause_on_device_disconnect: bool,
    pub seamless: SeamlessPlaybackSettings,
    pub resampler_phase: ResamplerPhaseMode,
    pub dither_mode: DitherMode,
    pub decoder_preferences: DecoderPreferences,
    pub output_access_mode: OutputAccessMode,
    pub hardware_buffer_duration: HardwareBufferDuration,
    pub exclusive_release_policy: ExclusiveReleasePolicy,
    pub wasapi_exclusive_transport: WasapiExclusiveTransport,
    pub max_hardware_sample_rate: MaxHardwareSampleRate,
    pub max_hardware_bit_depth: MaxHardwareBitDepth,
    pub volume_control_mode: VolumeControlMode,
    pub dsd_transport_mode: DsdTransportMode,
    pub dsd_to_pcm_gain_db: DsdToPcmGainDb,
    pub dac_rate_switch_delay_ms: u16,
    pub multichannel_policy: MultichannelOutputPolicy,
    pub mqa_passthrough: bool,
    pub encoder_preferences: EncoderPreferences,
    pub dsp: DspWorkspaceSettings,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            volume: 1.0,
            cache_limit_bytes: Some(DEFAULT_PLAYBACK_CACHE_LIMIT_BYTES),
            cover_cache_limit_bytes: Some(DEFAULT_COVER_CACHE_LIMIT_BYTES),
            mode: PlaybackMode::Sequential,
            output_device_id: None,
            pause_on_device_disconnect: true,
            seamless: SeamlessPlaybackSettings::default(),
            resampler_phase: ResamplerPhaseMode::LinearPhase,
            dither_mode: DitherMode::Tpdf,
            decoder_preferences: DecoderPreferences::default(),
            output_access_mode: OutputAccessMode::Shared,
            hardware_buffer_duration: HardwareBufferDuration::Auto,
            exclusive_release_policy: ExclusiveReleasePolicy::After2s,
            wasapi_exclusive_transport: WasapiExclusiveTransport::Auto,
            max_hardware_sample_rate: MaxHardwareSampleRate::AutoDetect,
            max_hardware_bit_depth: MaxHardwareBitDepth::AutoDetect,
            volume_control_mode: VolumeControlMode::Software64Bit,
            dsd_transport_mode: DsdTransportMode::Auto,
            dsd_to_pcm_gain_db: DsdToPcmGainDb::Plus6Db,
            dac_rate_switch_delay_ms: DEFAULT_DAC_RATE_SWITCH_DELAY_MS,
            multichannel_policy: MultichannelOutputPolicy::AutoDownmixToDevice,
            mqa_passthrough: true,
            encoder_preferences: EncoderPreferences::default(),
            dsp: DspWorkspaceSettings::default(),
        }
    }
}

impl<'de> Deserialize<'de> for PlaybackSettings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            volume: f64,
            #[serde(deserialize_with = "Option::deserialize")]
            cache_limit_bytes: Option<i64>,
            #[serde(default = "default_cover_cache_limit_bytes")]
            cover_cache_limit_bytes: Option<i64>,
            #[serde(default)]
            mode: PlaybackMode,
            #[serde(default)]
            output_device_id: Option<String>,
            #[serde(default = "default_true")]
            pause_on_device_disconnect: bool,
            #[serde(default)]
            seamless: Option<SeamlessPlaybackSettings>,
            #[serde(default)]
            gapless_enabled: Option<bool>,
            #[serde(default)]
            resampler_phase: ResamplerPhaseMode,
            #[serde(default)]
            dither_mode: DitherMode,
            #[serde(default)]
            decoder_preferences: DecoderPreferences,
            #[serde(default)]
            output_access_mode: OutputAccessMode,
            #[serde(default)]
            hardware_buffer_duration: HardwareBufferDuration,
            #[serde(default)]
            exclusive_release_policy: ExclusiveReleasePolicy,
            #[serde(default)]
            wasapi_exclusive_transport: WasapiExclusiveTransport,
            #[serde(default)]
            max_hardware_sample_rate: MaxHardwareSampleRate,
            #[serde(default)]
            max_hardware_bit_depth: MaxHardwareBitDepth,
            #[serde(default)]
            volume_control_mode: VolumeControlMode,
            #[serde(default)]
            dsd_transport_mode: DsdTransportMode,
            #[serde(default)]
            dsd_to_pcm_gain_db: DsdToPcmGainDb,
            #[serde(
                default = "default_dac_rate_switch_delay_ms",
                deserialize_with = "deserialize_dac_rate_switch_delay_ms"
            )]
            dac_rate_switch_delay_ms: u16,
            #[serde(default)]
            multichannel_policy: MultichannelOutputPolicy,
            #[serde(default = "default_true")]
            mqa_passthrough: bool,
            #[serde(default)]
            encoder_preferences: EncoderPreferences,
            #[serde(default)]
            dsp: DspWorkspaceSettings,
        }

        let wire = Wire::deserialize(deserializer)?;
        let seamless = match wire.seamless {
            Some(s) => s,
            None => SeamlessPlaybackSettings {
                mode: if wire.gapless_enabled.unwrap_or(true) {
                    SeamlessMode::Gapless
                } else {
                    SeamlessMode::Off
                },
                trim_edge_silence: false,
            },
        };
        Ok(Self {
            volume: wire.volume,
            cache_limit_bytes: wire.cache_limit_bytes,
            cover_cache_limit_bytes: wire.cover_cache_limit_bytes,
            mode: wire.mode,
            output_device_id: wire.output_device_id,
            pause_on_device_disconnect: wire.pause_on_device_disconnect,
            seamless,
            resampler_phase: wire.resampler_phase,
            dither_mode: wire.dither_mode,
            decoder_preferences: wire.decoder_preferences,
            output_access_mode: wire.output_access_mode,
            hardware_buffer_duration: wire.hardware_buffer_duration,
            exclusive_release_policy: wire.exclusive_release_policy,
            wasapi_exclusive_transport: wire.wasapi_exclusive_transport,
            max_hardware_sample_rate: wire.max_hardware_sample_rate,
            max_hardware_bit_depth: wire.max_hardware_bit_depth,
            volume_control_mode: wire.volume_control_mode,
            dsd_transport_mode: wire.dsd_transport_mode,
            dsd_to_pcm_gain_db: wire.dsd_to_pcm_gain_db,
            dac_rate_switch_delay_ms: wire.dac_rate_switch_delay_ms,
            multichannel_policy: wire.multichannel_policy,
            mqa_passthrough: wire.mqa_passthrough,
            encoder_preferences: wire.encoder_preferences,
            dsp: wire.dsp,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticSettings {
    pub log_level: LogLevel,
}

impl Default for DiagnosticSettings {
    fn default() -> Self {
        Self {
            log_level: LogLevel::Info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub locale: Locale,
    pub theme: ThemePreference,
    pub color_theme: ColorThemeId,
    #[serde(default)]
    pub ui_font_size: UiFontSize,
    pub library: LibrarySettings,
    pub playback: PlaybackSettings,
    #[serde(default)]
    pub proxy: NetworkProxySettings,
    #[serde(default)]
    pub lyrics: LyricsSettings,
    #[serde(default = "default_transcode_presets")]
    pub transcode_presets: Vec<TranscodePresetConfig>,
    pub diagnostics: DiagnosticSettings,
    #[serde(default)]
    pub workspace: WorkspaceState,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            locale: Locale::EnUs,
            theme: ThemePreference::System,
            color_theme: ColorThemeId::ArchivalStone,
            ui_font_size: UiFontSize::Default,
            library: LibrarySettings::default(),
            playback: PlaybackSettings::default(),
            proxy: NetworkProxySettings::default(),
            lyrics: LyricsSettings::default(),
            transcode_presets: TranscodePresetConfig::builtin_defaults(),
            diagnostics: DiagnosticSettings::default(),
            workspace: WorkspaceState::default(),
        }
    }
}

/// Settings as committed by one write, with the settings revision that write produced.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    #[serde(flatten)]
    pub settings: AppSettings,
    #[serde(default)]
    pub revision: u64,
}

pub fn default_settings() -> AppSettings {
    AppSettings::default()
}

pub(crate) fn deserialize_optional_field<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

macro_rules! define_settings_patch {
    ($($field:ident : $ty:ty),* $(,)?) => {
        /// Patch accepted by `settings.set`. `None` means absent, `Some(None)` means JSON null.
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
        #[serde(rename_all = "camelCase", default)]
        pub struct SettingsPatch {
            $(
                #[serde(
                    default,
                    skip_serializing_if = "Option::is_none",
                    deserialize_with = "deserialize_optional_field"
                )]
                pub $field: Option<Option<$ty>>,
            )*
        }
    };
}

define_settings_patch! {
    locale: Locale,
    theme: ThemePreference,
    color_theme: ColorThemeId,
    ui_font_size: UiFontSize,
    library: LibrarySettings,
    playback: PlaybackSettings,
    proxy: NetworkProxySettings,
    lyrics: LyricsSettings,
    transcode_presets: Vec<TranscodePresetConfig>,
    diagnostics: DiagnosticSettings,
    workspace: WorkspaceState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsResetParams {
    pub keys: Vec<SettingsKey>,
}
