//! Column, theme, playback, and provider identifiers.

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorThemeId {
    #[default]
    StudioStone,
    MineralSlate,
    GraphiteCobalt,
    VinylGold,
    PhosphorJade,
    NordicFjord,
    TokyoViolet,
    SakuraRose,
    KyotoMatcha,
    ObsidianMono,
}

impl ColorThemeId {
    pub const ALL: [Self; 10] = [
        Self::StudioStone,
        Self::MineralSlate,
        Self::GraphiteCobalt,
        Self::VinylGold,
        Self::PhosphorJade,
        Self::NordicFjord,
        Self::TokyoViolet,
        Self::SakuraRose,
        Self::KyotoMatcha,
        Self::ObsidianMono,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StudioStone => "studio-stone",
            Self::MineralSlate => "mineral-slate",
            Self::GraphiteCobalt => "graphite-cobalt",
            Self::VinylGold => "vinyl-gold",
            Self::PhosphorJade => "phosphor-jade",
            Self::NordicFjord => "nordic-fjord",
            Self::TokyoViolet => "tokyo-violet",
            Self::SakuraRose => "sakura-rose",
            Self::KyotoMatcha => "kyoto-matcha",
            Self::ObsidianMono => "obsidian-mono",
        }
    }
}

impl fmt::Display for ColorThemeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Global UI root font size (`window.rem_size()` / `Theme::font_size`) controlling the
/// shared `rem` zoom axis across GPUI, `gpui-component`, and `rv-ui-kit` tokens.
///
/// [`UiFontSize::Default`] (`16px`) matches GPUI and `gpui-component`'s native `1rem` baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiFontSize {
    Compact,
    #[default]
    Default,
    Large,
    ExtraLarge,
}

impl UiFontSize {
    pub const ALL: [Self; 4] = [Self::Compact, Self::Default, Self::Large, Self::ExtraLarge];

    /// Canonical `1rem` root size in logical pixels (`14 / 16 / 18 / 20`).
    pub const fn rem_size_px(self) -> f32 {
        match self {
            Self::Compact => 14.0,
            Self::Default => 16.0,
            Self::Large => 18.0,
            Self::ExtraLarge => 20.0,
        }
    }

    /// Scale multiplier relative to the `16px` (`1.0`) baseline (`0.875 / 1.0 / 1.125 / 1.25`).
    pub const fn scale(self) -> f32 {
        self.rem_size_px() / Self::Default.rem_size_px()
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Default => "default",
            Self::Large => "large",
            Self::ExtraLarge => "extra-large",
        }
    }
}

impl fmt::Display for UiFontSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Debug,
}

/// Visible track-table columns. `added-at` is the only kebab-case id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ColumnId {
    Cover,
    Title,
    Artist,
    Album,
    Format,
    Duration,
    Genre,
    Year,
    TrackNo,
    DiscNo,
    AlbumArtist,
    SampleSpec,
    Bitrate,
    Size,
    Path,
    #[serde(rename = "added-at")]
    AddedAt,
}

impl ColumnId {
    pub const ALL: [Self; 16] = [
        Self::Cover,
        Self::Title,
        Self::Artist,
        Self::Album,
        Self::Format,
        Self::Duration,
        Self::Genre,
        Self::Year,
        Self::TrackNo,
        Self::DiscNo,
        Self::AlbumArtist,
        Self::SampleSpec,
        Self::Bitrate,
        Self::Size,
        Self::Path,
        Self::AddedAt,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Title => "title",
            Self::Artist => "artist",
            Self::Album => "album",
            Self::Format => "format",
            Self::Duration => "duration",
            Self::Genre => "genre",
            Self::Year => "year",
            Self::TrackNo => "trackNo",
            Self::DiscNo => "discNo",
            Self::AlbumArtist => "albumArtist",
            Self::SampleSpec => "sampleSpec",
            Self::Bitrate => "bitrate",
            Self::Size => "size",
            Self::Path => "path",
            Self::AddedAt => "added-at",
        }
    }
}

impl fmt::Display for ColumnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackMode {
    #[default]
    Sequential,
    RepeatAll,
    RepeatOne,
    Random,
    Shuffle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TranscodePresetId {
    #[serde(rename = "mp3-cbr-320")]
    Mp3Cbr320,
    #[serde(rename = "mp3-vbr-0")]
    Mp3Vbr0,
    #[serde(rename = "aac-256")]
    Aac256,
    Alac,
    #[default]
    Flac,
    #[serde(rename = "opus-160")]
    Opus160,
    Wav,
}

impl TranscodePresetId {
    pub const ALL: [Self; 7] = [
        Self::Mp3Cbr320,
        Self::Mp3Vbr0,
        Self::Aac256,
        Self::Alac,
        Self::Flac,
        Self::Opus160,
        Self::Wav,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mp3Cbr320 => "mp3-cbr-320",
            Self::Mp3Vbr0 => "mp3-vbr-0",
            Self::Aac256 => "aac-256",
            Self::Alac => "alac",
            Self::Flac => "flac",
            Self::Opus160 => "opus-160",
            Self::Wav => "wav",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryChangeReason {
    Scan,
    Import,
    Edit,
    Undo,
    Remove,
    Roots,
    Worklists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpConnectionState {
    Disconnected,
    Connecting,
    Connected,
    AuthRequired,
    Error,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryView {
    All,
    NeedsAttention,
    RecentlyAdded,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    MissingFile,
    Unreadable,
    NoCover,
    NoTitle,
    NoArtist,
    NoAlbum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchColumn {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Duration,
    Format,
    AddedAt,
    Path,
    Year,
    DiscNo,
    TrackNo,
    WorklistPosition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingField {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Year,
    TrackNo,
    Cover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListField {
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Year,
    Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileFailureCode {
    Io,
    Unsupported,
    Corrupt,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditSource {
    UiSingle,
    UiBatch,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaseMode {
    None,
    Upper,
    Lower,
    Title,
    Sentence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchEditWarningKind {
    Readonly,
    Missing,
    ShortenReadonly,
    WmaMultiValue,
    CueCoverUnsupported,
    CueFieldIgnored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscodeOutcomeStatus {
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontendLogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    #[serde(rename = "openai")]
    Openai,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "openai-compatible")]
    OpenaiCompatible,
    #[serde(rename = "ollama")]
    Ollama,
}

impl ProviderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Openai => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::OpenaiCompatible => "openai-compatible",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillSourceKind {
    Builtin,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentMessageRole {
    User,
    Assistant,
    System,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpAuthKind {
    None,
    Token,
    Headers,
    Oauth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingsKey {
    Locale,
    Theme,
    ColorTheme,
    UiFontSize,
    Library,
    Playback,
    Startup,
    Diagnostics,
    Workspace,
}

impl SettingsKey {
    pub const ALL: [Self; 9] = [
        Self::Locale,
        Self::Theme,
        Self::ColorTheme,
        Self::UiFontSize,
        Self::Library,
        Self::Playback,
        Self::Startup,
        Self::Diagnostics,
        Self::Workspace,
    ];
}
