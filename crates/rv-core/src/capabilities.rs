//! Unified cross-platform and runtime capability snapshot (`AppCapabilities`).
//!
//! UI views and the settings search index consume an injected [`AppCapabilities`] value instead
//! of scattering `#[cfg(target_os)]` checks, allowing deterministic cross-platform UI verification
//! for macOS, Windows, and Linux on a single test machine.

use crate::audio::AudioOutputDeviceInfo;
use crate::health::{SupportedPlatform, current_platform};
use crate::transcode::TranscodeTargetFormat;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Window frame decoration ownership reported by the windowing backend / Wayland compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowDecorationsMode {
    /// OS / compositor draws the native titlebar caption buttons (macOS traffic lights, Windows DWM, X11/KDE SSD).
    #[default]
    Server,
    /// Client application must render caption controls (e.g. GNOME Wayland without xdg-decoration).
    Client,
}

/// Platform-native hardware/OS AAC encoder available on the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlatformAacEncoder {
    /// macOS CoreAudio `AudioToolbox` (`aac_at`).
    AppleAudioToolbox,
    /// Windows `Media Foundation` (`aac_mf`).
    WindowsMediaFoundation,
}

impl PlatformAacEncoder {
    /// Canonical FFmpeg / native codec identifier.
    pub const fn codec_id(self) -> &'static str {
        match self {
            Self::AppleAudioToolbox => "aac_at",
            Self::WindowsMediaFoundation => "aac_mf",
        }
    }
}

/// Runtime availability of a transcode target format on the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FormatCapabilityStatus {
    /// Ready to encode (via pure-Rust, platform-native, or detected FFmpeg sidecar).
    Available,
    /// Requires the external `ffmpeg` sidecar, which is currently missing.
    RequiresFfmpeg,
}

/// Discovered encoder, decoder, and sidecar capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCodecCapabilities {
    pub ffmpeg_present: bool,
    pub ffprobe_present: bool,
    pub pure_rust_flac_encoder: bool,
    pub pure_rust_pcm_encoder: bool,
    pub pure_rust_dsf_encoder: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_aac_encoder: Option<PlatformAacEncoder>,
    #[serde(default)]
    pub ffmpeg_encoders: BTreeSet<String>,
    #[serde(default)]
    pub ffmpeg_muxers: BTreeSet<String>,
}

impl Default for MediaCodecCapabilities {
    fn default() -> Self {
        Self::for_platform(current_platform(), false, false)
    }
}

impl MediaCodecCapabilities {
    /// Baseline capability set for `platform` before probing external `ffmpeg` encoders.
    pub fn for_platform(
        platform: SupportedPlatform,
        ffmpeg_present: bool,
        ffprobe_present: bool,
    ) -> Self {
        let platform_aac_encoder = match platform {
            SupportedPlatform::Darwin if ffmpeg_present => {
                Some(PlatformAacEncoder::AppleAudioToolbox)
            }
            SupportedPlatform::Win32 if ffmpeg_present => {
                Some(PlatformAacEncoder::WindowsMediaFoundation)
            }
            _ => None,
        };
        Self {
            ffmpeg_present,
            ffprobe_present,
            pure_rust_flac_encoder: true,
            pure_rust_pcm_encoder: true,
            pure_rust_dsf_encoder: true,
            platform_aac_encoder,
            ffmpeg_encoders: BTreeSet::new(),
            ffmpeg_muxers: BTreeSet::new(),
        }
    }

    /// Whether `format` can currently be encoded on this host.
    pub fn format_status(&self, format: TranscodeTargetFormat) -> FormatCapabilityStatus {
        let ok = match format {
            TranscodeTargetFormat::Flac => self.pure_rust_flac_encoder || self.ffmpeg_present,
            TranscodeTargetFormat::WavRf64
            | TranscodeTargetFormat::Aiff
            | TranscodeTargetFormat::Wave64 => self.pure_rust_pcm_encoder || self.ffmpeg_present,
            TranscodeTargetFormat::Dsf => self.pure_rust_dsf_encoder,
            TranscodeTargetFormat::Aac => {
                self.platform_aac_encoder.is_some() || self.ffmpeg_present
            }
            TranscodeTargetFormat::Alac
            | TranscodeTargetFormat::WavPack
            | TranscodeTargetFormat::Opus
            | TranscodeTargetFormat::Mp3 => self.ffmpeg_present,
        };
        if ok {
            FormatCapabilityStatus::Available
        } else {
            FormatCapabilityStatus::RequiresFfmpeg
        }
    }
}

/// Platform audio driver family and discovered output endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputCapabilities {
    pub supports_wasapi_transport_choice: bool,
    pub supports_native_dsd_platform: bool,
    #[serde(default)]
    pub devices: Vec<AudioOutputDeviceInfo>,
}

impl AudioOutputCapabilities {
    pub fn for_platform(platform: SupportedPlatform) -> Self {
        Self {
            supports_wasapi_transport_choice: platform == SupportedPlatform::Win32,
            supports_native_dsd_platform: platform == SupportedPlatform::Linux,
            devices: Vec::new(),
        }
    }
}

/// OS credential vault backend family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretBackendKind {
    MacOsKeychain,
    WindowsCredentialManager,
    LinuxSecretService,
}

impl SecretBackendKind {
    pub const fn for_platform(platform: SupportedPlatform) -> Self {
        match platform {
            SupportedPlatform::Darwin => Self::MacOsKeychain,
            SupportedPlatform::Win32 => Self::WindowsCredentialManager,
            SupportedPlatform::Linux => Self::LinuxSecretService,
        }
    }
}

/// Runtime availability of the OS secret store / encrypted SQLite vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretBackendCapabilities {
    pub backend: SecretBackendKind,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
}

impl SecretBackendCapabilities {
    pub fn for_platform(platform: SupportedPlatform, available: bool) -> Self {
        Self {
            backend: SecretBackendKind::for_platform(platform),
            available,
            status_detail: None,
        }
    }
}

/// Unified host capability snapshot driving all cross-platform UI and search-index pruning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppCapabilities {
    pub platform: SupportedPlatform,
    pub arch: String,
    pub window_decorations: WindowDecorationsMode,
    pub audio_output: AudioOutputCapabilities,
    pub media_codecs: MediaCodecCapabilities,
    pub secrets: SecretBackendCapabilities,
}

impl Default for AppCapabilities {
    fn default() -> Self {
        Self::host_default()
    }
}

impl AppCapabilities {
    /// Snapshot initialized from the compiled host platform before async sidecar/device probes finish.
    pub fn host_default() -> Self {
        let platform = current_platform();
        Self {
            platform,
            arch: std::env::consts::ARCH.to_owned(),
            window_decorations: WindowDecorationsMode::Server,
            audio_output: AudioOutputCapabilities::for_platform(platform),
            media_codecs: MediaCodecCapabilities::for_platform(platform, true, true),
            secrets: SecretBackendCapabilities::for_platform(platform, true),
        }
    }

    /// Deterministic macOS (`Darwin` + CoreAudio + AudioToolbox + Keychain) fixture for cross-platform UI tests.
    pub fn mock_darwin() -> Self {
        Self {
            platform: SupportedPlatform::Darwin,
            arch: "aarch64".to_owned(),
            window_decorations: WindowDecorationsMode::Server,
            audio_output: AudioOutputCapabilities::for_platform(SupportedPlatform::Darwin),
            media_codecs: MediaCodecCapabilities::for_platform(
                SupportedPlatform::Darwin,
                true,
                true,
            ),
            secrets: SecretBackendCapabilities::for_platform(SupportedPlatform::Darwin, true),
        }
    }

    /// Deterministic Windows (`Win32` + WASAPI + Media Foundation + Credential Manager) fixture for UI tests.
    pub fn mock_win32() -> Self {
        Self {
            platform: SupportedPlatform::Win32,
            arch: "x86_64".to_owned(),
            window_decorations: WindowDecorationsMode::Server,
            audio_output: AudioOutputCapabilities::for_platform(SupportedPlatform::Win32),
            media_codecs: MediaCodecCapabilities::for_platform(
                SupportedPlatform::Win32,
                true,
                true,
            ),
            secrets: SecretBackendCapabilities::for_platform(SupportedPlatform::Win32, true),
        }
    }

    /// Deterministic Linux Wayland (`Client` CSD, missing `ffmpeg`, unavailable keyring) fixture for UI pruning tests.
    pub fn mock_linux_wayland_minimal() -> Self {
        Self {
            platform: SupportedPlatform::Linux,
            arch: "x86_64".to_owned(),
            window_decorations: WindowDecorationsMode::Client,
            audio_output: AudioOutputCapabilities::for_platform(SupportedPlatform::Linux),
            media_codecs: MediaCodecCapabilities::for_platform(
                SupportedPlatform::Linux,
                false,
                false,
            ),
            secrets: SecretBackendCapabilities {
                backend: SecretBackendKind::LinuxSecretService,
                available: false,
                status_detail: Some("org.freedesktop.secrets unavailable".to_owned()),
            },
        }
    }

    /// Human-readable host OS + architecture summary for `About & Diagnostics` (e.g. `"macOS (aarch64)"`).
    pub fn human_host_label(&self) -> String {
        let os_name = match self.platform {
            SupportedPlatform::Darwin => "macOS",
            SupportedPlatform::Win32 => "Windows",
            SupportedPlatform::Linux => "Linux",
        };
        format!("{os_name} ({})", self.arch)
    }

    /// Whether the main window should mount the in-window `28px` `MonoAppMenuBar` (`Win32` and `Linux`).
    pub const fn uses_in_window_menu_bar(&self) -> bool {
        !matches!(self.platform, SupportedPlatform::Darwin)
    }

    /// Whether the main window must draw client-side caption buttons (Linux Wayland `Client` mode only).
    pub const fn uses_client_caption_controls(&self) -> bool {
        matches!(self.platform, SupportedPlatform::Linux)
            && matches!(self.window_decorations, WindowDecorationsMode::Client)
    }
}
