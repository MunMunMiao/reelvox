//! Transcode presets, format-coupled encoder preferences, DSP preset binding,
//! and the 13-variable output path template engine.

use crate::audio::DitherMode;
use crate::edit::TranscodeTargetBitDepth;
use crate::wire::{define_str_enum, impl_display_as_str};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

define_str_enum! {
    /// Target audio container / codec format for a user transcode preset.
    #[derive(Default)]
    pub enum TranscodeTargetFormat {
        #[default]
        Flac => "flac",
        Alac => "alac",
        WavPack => "wavpack",
        WavRf64 => "wav-rf64",
        Aiff => "aiff",
        Wave64 => "wave64",
        Dsf => "dsf",
        Aac => "aac",
        Opus => "opus",
        Mp3 => "mp3",
    }
}

impl_display_as_str!(TranscodeTargetFormat);

impl TranscodeTargetFormat {
    /// Canonical output file extension (without leading dot).
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Flac => "flac",
            Self::Alac | Self::Aac => "m4a",
            Self::WavPack => "wv",
            Self::WavRf64 => "wav",
            Self::Aiff => "aiff",
            Self::Wave64 => "w64",
            Self::Dsf => "dsf",
            Self::Opus => "opus",
            Self::Mp3 => "mp3",
        }
    }

    /// Short uppercase format token substituted for `{format}`.
    pub const fn upper_token(self) -> &'static str {
        match self {
            Self::Flac => "FLAC",
            Self::Alac => "ALAC",
            Self::WavPack => "WV",
            Self::WavRf64 => "WAV",
            Self::Aiff => "AIFF",
            Self::Wave64 => "W64",
            Self::Dsf => "DSF",
            Self::Aac => "AAC",
            Self::Opus => "OPUS",
            Self::Mp3 => "MP3",
        }
    }

    /// Whether this format uses lossy bitrate/quality controls instead of PCM bit-depth controls.
    pub const fn is_lossy(self) -> bool {
        matches!(self, Self::Aac | Self::Opus | Self::Mp3)
    }

    /// Whether `Float32` target bit depth is valid for this format (pruned for integer-only FLAC/ALAC).
    pub const fn supports_float32(self) -> bool {
        matches!(
            self,
            Self::WavRf64 | Self::Aiff | Self::Wave64 | Self::WavPack
        )
    }

    /// Whether PCM sample-rate, bit-depth, dither, and 64-bit PCM DSP presets apply to this format.
    pub const fn supports_pcm_processing(self) -> bool {
        !matches!(self, Self::Dsf)
    }

    /// Whether this format has a built-in pure-Rust encoder in `rv-codec`.
    pub const fn has_pure_rust_encoder(self) -> bool {
        matches!(
            self,
            Self::Flac | Self::WavRf64 | Self::Aiff | Self::Wave64 | Self::Dsf
        )
    }
}

/// Format-coupled encoder backend selection for a transcode preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscodeEncoderChoice {
    #[default]
    Auto,
    PureRust,
    PlatformNative,
    Ffmpeg,
}

/// Bitrate allocation mode for lossy codecs (`AAC`, `Opus`, `MP3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscodeBitrateMode {
    #[default]
    Vbr,
    Cbr,
}

/// Offline DSP processing selection bound to a transcode preset (completely decoupled from live playback DSP).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum TranscodeDspSelection {
    /// Do not run any DSP chain during transcode (`不使用`, default).
    #[default]
    Disabled,
    /// Run a specific saved DSP preset by ID.
    #[serde(rename_all = "camelCase")]
    Preset { preset_id: String },
}

/// Output directory policy for a transcode preset.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum TranscodeOutputDirPolicy {
    /// Place output relative to each source track's parent directory.
    #[default]
    SameAsSource,
    /// Place output inside an OS-picker-selected root directory.
    #[serde(rename_all = "camelCase")]
    CustomDir { path: String },
}

/// Destination filename collision policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscodeConflictPolicy {
    /// Append ` (1)`, ` (2)`, … when destination exists.
    #[default]
    AppendNumber,
    /// Skip tracks whose destination file already exists.
    SkipExisting,
    /// Overwrite existing destination file (still refuses to overwrite the source file itself!).
    Overwrite,
}

pub const DEFAULT_TRANSCODE_NAMING_TEMPLATE: &str = "{track}. {title}";

/// Built-in quick naming templates offered in the `输出与命名规则` tab dropdown.
pub const TRANSCODE_QUICK_TEMPLATES: &[(&str, &str)] = &[
    ("standard_track_title", "{track}. {title}"),
    (
        "artist_album_track_title",
        "{album_artist}/{album}/{track}. {title}",
    ),
    (
        "artist_year_album_disc_track",
        "{album_artist}/[{year}] {album}/{disc}-{track}. {title}",
    ),
    ("flat_artist_title", "{artist} - {title}"),
    ("keep_source_filename", "{filename}"),
];

/// Canonical 13 placeholder variables documented in the `变量与说明` helper popover.
pub const TRANSCODE_NAMING_VARIABLES: &[&str] = &[
    "track",
    "track_raw",
    "disc",
    "title",
    "artist",
    "album_artist",
    "album",
    "year",
    "genre",
    "filename",
    "format",
    "sample_rate",
    "bit_depth",
];

const fn default_true() -> bool {
    true
}

fn default_naming_template() -> String {
    DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned()
}

const fn default_compression_level() -> u8 {
    5
}

const fn default_bitrate_kbps() -> u16 {
    256
}

/// User-configurable transcode preset persisted in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodePresetConfig {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub show_in_context_menu: bool,
    #[serde(default)]
    pub format: TranscodeTargetFormat,
    #[serde(default)]
    pub encoder: TranscodeEncoderChoice,
    #[serde(default = "default_compression_level")]
    pub compression_level: u8,
    #[serde(default)]
    pub bitrate_mode: TranscodeBitrateMode,
    #[serde(default = "default_bitrate_kbps")]
    pub bitrate_kbps: u16,
    #[serde(default)]
    pub vbr_quality: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_bit_depth: Option<TranscodeTargetBitDepth>,
    #[serde(default)]
    pub dither_mode: DitherMode,
    #[serde(default)]
    pub dsp_selection: TranscodeDspSelection,
    #[serde(default)]
    pub output_dir: TranscodeOutputDirPolicy,
    #[serde(default = "default_naming_template")]
    pub naming_template: String,
    #[serde(default)]
    pub conflict_policy: TranscodeConflictPolicy,
    #[serde(default = "default_true")]
    pub copy_tags: bool,
    #[serde(default = "default_true")]
    pub embed_cover: bool,
}

impl TranscodePresetConfig {
    /// Built-in factory presets seeded when no custom transcode presets have been configured yet.
    pub fn builtin_defaults() -> Vec<Self> {
        vec![
            Self {
                id: "flac-archival".to_owned(),
                name: "FLAC 无损归档".to_owned(),
                show_in_context_menu: true,
                format: TranscodeTargetFormat::Flac,
                encoder: TranscodeEncoderChoice::Auto,
                compression_level: 5,
                bitrate_mode: TranscodeBitrateMode::Vbr,
                bitrate_kbps: 256,
                vbr_quality: 0,
                target_sample_rate_hz: None,
                target_bit_depth: None,
                dither_mode: DitherMode::Tpdf,
                dsp_selection: TranscodeDspSelection::Disabled,
                output_dir: TranscodeOutputDirPolicy::SameAsSource,
                naming_template: DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned(),
                conflict_policy: TranscodeConflictPolicy::AppendNumber,
                copy_tags: true,
                embed_cover: true,
            },
            Self {
                id: "aac-256".to_owned(),
                name: "AAC 256 kbps 便携".to_owned(),
                show_in_context_menu: true,
                format: TranscodeTargetFormat::Aac,
                encoder: TranscodeEncoderChoice::Auto,
                compression_level: 5,
                bitrate_mode: TranscodeBitrateMode::Cbr,
                bitrate_kbps: 256,
                vbr_quality: 2,
                target_sample_rate_hz: Some(48_000),
                target_bit_depth: None,
                dither_mode: DitherMode::Tpdf,
                dsp_selection: TranscodeDspSelection::Disabled,
                output_dir: TranscodeOutputDirPolicy::SameAsSource,
                naming_template: DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned(),
                conflict_policy: TranscodeConflictPolicy::AppendNumber,
                copy_tags: true,
                embed_cover: true,
            },
            Self {
                id: "mp3-320".to_owned(),
                name: "MP3 320 kbps 兼容".to_owned(),
                show_in_context_menu: true,
                format: TranscodeTargetFormat::Mp3,
                encoder: TranscodeEncoderChoice::Ffmpeg,
                compression_level: 5,
                bitrate_mode: TranscodeBitrateMode::Cbr,
                bitrate_kbps: 320,
                vbr_quality: 0,
                target_sample_rate_hz: Some(44_100),
                target_bit_depth: None,
                dither_mode: DitherMode::Tpdf,
                dsp_selection: TranscodeDspSelection::Disabled,
                output_dir: TranscodeOutputDirPolicy::SameAsSource,
                naming_template: DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned(),
                conflict_policy: TranscodeConflictPolicy::AppendNumber,
                copy_tags: true,
                embed_cover: true,
            },
            Self {
                id: "opus-160".to_owned(),
                name: "Opus 160 kbps 高效".to_owned(),
                show_in_context_menu: false,
                format: TranscodeTargetFormat::Opus,
                encoder: TranscodeEncoderChoice::Ffmpeg,
                compression_level: 5,
                bitrate_mode: TranscodeBitrateMode::Vbr,
                bitrate_kbps: 160,
                vbr_quality: 0,
                target_sample_rate_hz: Some(48_000),
                target_bit_depth: None,
                dither_mode: DitherMode::Tpdf,
                dsp_selection: TranscodeDspSelection::Disabled,
                output_dir: TranscodeOutputDirPolicy::SameAsSource,
                naming_template: DEFAULT_TRANSCODE_NAMING_TEMPLATE.to_owned(),
                conflict_policy: TranscodeConflictPolicy::AppendNumber,
                copy_tags: true,
                embed_cover: true,
            },
        ]
    }
}

/// Track metadata context supplied to the 13-variable transcode path template renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeNamingContext<'a> {
    pub track_no: Option<u32>,
    pub disc_no: Option<u32>,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album_artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub year_or_date: Option<&'a str>,
    pub genre: Option<&'a str>,
    pub source_filename_stem: &'a str,
    pub format: TranscodeTargetFormat,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    pub unknown_artist_fallback: &'a str,
    pub unknown_album_fallback: &'a str,
}

impl<'a> TranscodeNamingContext<'a> {
    /// Sample fixture used by the live preview bar in `偏好设置 > 批量转码 > 转码预设`.
    pub fn sample_preview(format: TranscodeTargetFormat) -> Self {
        Self {
            track_no: Some(1),
            disc_no: Some(1),
            title: Some("Aria"),
            artist: Some("Glenn Gould"),
            album_artist: Some("J.S. Bach / Glenn Gould"),
            album: Some("Goldberg Variations (1981)"),
            year_or_date: Some("1982-09-01"),
            genre: Some("Classical"),
            source_filename_stem: "01 - Aria",
            format,
            sample_rate_hz: Some(96_000),
            bit_depth: Some(24),
            unknown_artist_fallback: "Unknown Artist",
            unknown_album_fallback: "Unknown Album",
        }
    }
}

/// Replaces cross-platform illegal path characters (`/ \ : * ? " < > |` and control chars)
/// inside a single metadata value so tag values like `"AC/DC"` never create accidental subdirectories.
pub fn sanitize_path_value(raw: &str) -> String {
    sanitize_path_chars(raw).trim().to_owned()
}

fn sanitize_path_chars(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out
}

fn extract_four_digit_year(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    for window in bytes.windows(4) {
        if window.iter().all(u8::is_ascii_digit)
            && let Ok(s) = std::str::from_utf8(window)
        {
            return Some(s.to_owned());
        }
    }
    None
}

fn clean_orphan_separators(segment: &str) -> String {
    let mut s = segment.trim().to_owned();
    // Clean empty brackets left by optional variables like `[{year}]` or `({genre})`.
    for empty_group in ["[]", "()", "【】", "（）"] {
        s = s.replace(empty_group, "");
    }
    // Collapse leading/trailing orphan punctuation left by empty `{track}. {title}` or `{disc}-{track}`.
    loop {
        let before = s.len();
        let trimmed = s
            .trim()
            .trim_start_matches(['.', '-'])
            .trim_end_matches(['.', '-', ' '])
            .trim();
        if trimmed.len() == before {
            break;
        }
        s = trimmed.to_owned();
    }
    // Collapse repeated adjacent separators like `" - - "` or `"  "`.
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    while s.contains("- -") {
        s = s.replace("- -", "-");
    }
    s
}

/// Renders a relative output path (including `.extension()`) from `template` and `ctx`.
///
/// `/` in `template` creates subdirectories; `/` inside substituted tag values is sanitized to `_`.
pub fn render_transcode_relative_path(template: &str, ctx: &TranscodeNamingContext<'_>) -> PathBuf {
    let effective_template = if template.trim().is_empty() {
        DEFAULT_TRANSCODE_NAMING_TEMPLATE
    } else {
        template.trim()
    };

    let filename_stem = {
        let s = sanitize_path_value(ctx.source_filename_stem);
        if s.is_empty() { "track".to_owned() } else { s }
    };
    let artist_val = ctx
        .artist
        .map(sanitize_path_value)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_path_value(ctx.unknown_artist_fallback));
    let album_artist_val = ctx
        .album_artist
        .map(sanitize_path_value)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| artist_val.clone());
    let album_val = ctx
        .album
        .map(sanitize_path_value)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_path_value(ctx.unknown_album_fallback));
    let title_val = ctx
        .title
        .map(sanitize_path_value)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| filename_stem.clone());
    let track_padded = ctx.track_no.map(|n| format!("{n:02}")).unwrap_or_default();
    let track_raw = ctx.track_no.map(|n| n.to_string()).unwrap_or_default();
    let disc_val = ctx.disc_no.map(|n| n.to_string()).unwrap_or_default();
    let year_val = ctx
        .year_or_date
        .and_then(extract_four_digit_year)
        .unwrap_or_default();
    let genre_val = ctx.genre.map(sanitize_path_value).unwrap_or_default();
    let format_val = ctx.format.upper_token();
    let sample_rate_val = ctx
        .sample_rate_hz
        .map(|hz| {
            if hz % 1000 == 0 {
                format!("{}kHz", hz / 1000)
            } else {
                format!("{:.1}kHz", f64::from(hz) / 1000.0)
            }
        })
        .unwrap_or_default();
    let bit_depth_val = ctx.bit_depth.map(|b| format!("{b}bit")).unwrap_or_default();

    let mut segments: Vec<String> = Vec::new();
    for raw_seg in effective_template.split('/') {
        let mut expanded = String::with_capacity(raw_seg.len() + 16);
        let mut rest = raw_seg;
        while let Some(open) = rest.find('{') {
            expanded.push_str(&sanitize_path_chars(&rest[..open]));
            let after_open = &rest[open + 1..];
            if let Some(close) = after_open.find('}') {
                let token = &after_open[..close];
                let replacement: &str = match token {
                    "track" => &track_padded,
                    "track_raw" => &track_raw,
                    "disc" => &disc_val,
                    "title" => &title_val,
                    "artist" => &artist_val,
                    "album_artist" => &album_artist_val,
                    "album" => &album_val,
                    "year" => &year_val,
                    "genre" => &genre_val,
                    "filename" => &filename_stem,
                    "format" => format_val,
                    "sample_rate" => &sample_rate_val,
                    "bit_depth" => &bit_depth_val,
                    _ => {
                        expanded.push('{');
                        expanded.push_str(&sanitize_path_value(token));
                        expanded.push('}');
                        rest = &after_open[close + 1..];
                        continue;
                    }
                };
                expanded.push_str(replacement);
                rest = &after_open[close + 1..];
            } else {
                expanded.push_str(&sanitize_path_chars(&rest[open..]));
                rest = "";
                break;
            }
        }
        if !rest.is_empty() {
            expanded.push_str(&sanitize_path_chars(rest));
        }
        let cleaned = clean_orphan_separators(&expanded);
        if !cleaned.is_empty() && cleaned != "." && cleaned != ".." {
            segments.push(cleaned);
        }
    }

    if segments.is_empty() {
        segments.push(filename_stem);
    }
    if let Some(last) = segments.last_mut() {
        last.push('.');
        last.push_str(ctx.format.extension());
    }

    let mut rel = PathBuf::new();
    for seg in segments {
        rel.push(seg);
    }
    rel
}

/// Checks whether `dest` points to the exact same path as `source` (case-insensitively on macOS/Windows),
/// preventing destructive self-overwrite even when [`TranscodeConflictPolicy::Overwrite`] is active.
pub fn paths_collide_self_overwrite(source: &Path, dest: &Path, case_sensitive_fs: bool) -> bool {
    if case_sensitive_fs {
        source == dest
    } else {
        source.to_string_lossy().to_lowercase() == dest.to_string_lossy().to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_engine_sanitizes_slashes_inside_tags_and_collapses_empty_tokens() {
        let mut ctx = TranscodeNamingContext::sample_preview(TranscodeTargetFormat::Flac);
        ctx.album_artist = Some("AC/DC");
        ctx.title = Some("Back: In * Black?");
        ctx.disc_no = None;
        ctx.track_no = None;
        ctx.year_or_date = None;

        let path = render_transcode_relative_path(
            "{album_artist}/[{year}] {album}/{disc}-{track}. {title}",
            &ctx,
        );
        assert_eq!(
            path,
            PathBuf::from("AC_DC")
                .join("Goldberg Variations (1981)")
                .join("Back_ In _ Black_.flac")
        );
    }

    #[test]
    fn template_engine_expands_all_13_variables_and_fallbacks() {
        let ctx = TranscodeNamingContext {
            track_no: Some(3),
            disc_no: Some(2),
            title: None,
            artist: None,
            album_artist: None,
            album: None,
            year_or_date: Some("Recorded 1955"),
            genre: Some("Jazz"),
            source_filename_stem: "raw_take_3",
            format: TranscodeTargetFormat::WavRf64,
            sample_rate_hz: Some(88_200),
            bit_depth: Some(24),
            unknown_artist_fallback: "未知艺术家",
            unknown_album_fallback: "未知专辑",
        };
        let path = render_transcode_relative_path(
            "{album_artist}/{album} ({year})/{disc}.{track} ({track_raw}) {title} [{genre} {format} {sample_rate} {bit_depth}]",
            &ctx,
        );
        assert_eq!(
            path,
            PathBuf::from("未知艺术家")
                .join("未知专辑 (1955)")
                .join("2.03 (3) raw_take_3 [Jazz WAV 88.2kHz 24bit].wav")
        );
    }

    #[test]
    fn self_overwrite_guard_handles_case_insensitive_filesystems() {
        let src = Path::new("/Music/Bach/01. Aria.FLAC");
        let dst = Path::new("/music/bach/01. aria.flac");
        assert!(paths_collide_self_overwrite(src, dst, false));
        assert!(!paths_collide_self_overwrite(src, dst, true));
        assert!(paths_collide_self_overwrite(src, src, true));
    }
}
