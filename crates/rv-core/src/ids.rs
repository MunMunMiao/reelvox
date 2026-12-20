//! Column, theme, playback, AI provider, skill, and MCP identifiers.

use crate::wire::{define_str_enum, define_wire_enums, impl_display_as_str};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Four archival matte built-in color themes (`矿物棉纸 / 银盐暗房 / 胡桃黄铜 / 钛灰青黛`).
///
/// Legacy v1 theme identifiers automatically fall back to [`ColorThemeId::ArchivalStone`] on
/// deserialization so upgrading users keep a valid configuration without migration errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorThemeId {
    /// 矿物棉纸 (Archival Stone & Vermilion — factory default).
    #[default]
    ArchivalStone,
    /// 银盐暗房 (Silver Gelatin & Baryta).
    SilverGelatin,
    /// 胡桃黄铜 (Smoked Walnut & Antique Brass).
    WalnutBrass,
    /// 钛灰青黛 (Prussian Indigo & Titanium Slate).
    PrussianTitanium,
}

impl ColorThemeId {
    pub const ALL: [Self; 4] = [
        Self::ArchivalStone,
        Self::SilverGelatin,
        Self::WalnutBrass,
        Self::PrussianTitanium,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArchivalStone => "archival-stone",
            Self::SilverGelatin => "silver-gelatin",
            Self::WalnutBrass => "walnut-brass",
            Self::PrussianTitanium => "prussian-titanium",
        }
    }

    pub fn from_wire_or_legacy(raw: &str) -> Option<Self> {
        match raw {
            "archival-stone" => Some(Self::ArchivalStone),
            "silver-gelatin" => Some(Self::SilverGelatin),
            "walnut-brass" => Some(Self::WalnutBrass),
            "prussian-titanium" => Some(Self::PrussianTitanium),
            // Legacy 10-theme identifiers smoothly coerce to ArchivalStone:
            "studio-stone" | "mineral-slate" | "graphite-cobalt" | "vinyl-gold"
            | "phosphor-jade" | "nordic-fjord" | "tokyo-violet" | "sakura-rose"
            | "kyoto-matcha" | "obsidian-mono" => Some(Self::ArchivalStone),
            _ => None,
        }
    }
}

impl Serialize for ColorThemeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ColorThemeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_wire_or_legacy(&raw).ok_or_else(|| {
            serde::de::Error::unknown_variant(
                &raw,
                &[
                    "archival-stone",
                    "silver-gelatin",
                    "walnut-brass",
                    "prussian-titanium",
                ],
            )
        })
    }
}

define_str_enum! {
    /// Global UI root font size (`window.rem_size()` / `Theme::font_size`) controlling the
    /// shared `rem` zoom axis across GPUI, `gpui-base`, and `rv-ui-kit` tokens.
    ///
    /// [`UiFontSize::Default`] (`16px`) matches GPUI's native `1rem` baseline.
    #[derive(Default)]
    pub enum UiFontSize {
        Compact => "compact",
        #[default]
        Default => "default",
        Large => "large",
        ExtraLarge => "extra-large",
    }
}

impl UiFontSize {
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
}

define_str_enum! {
    /// Visible track-table columns. `added-at` is the only kebab-case id.
    pub enum ColumnId {
        Cover => "cover",
        Title => "title",
        Artist => "artist",
        Album => "album",
        Format => "format",
        Duration => "duration",
        Genre => "genre",
        Year => "year",
        TrackNo => "trackNo",
        DiscNo => "discNo",
        AlbumArtist => "albumArtist",
        SampleSpec => "sampleSpec",
        Bitrate => "bitrate",
        Size => "size",
        Path => "path",
        AddedAt => "added-at",
    }
}

define_str_enum! {
    #[derive(Default)]
    pub enum TranscodePresetId {
        Mp3Cbr320 => "mp3-cbr-320",
        Mp3Vbr0 => "mp3-vbr-0",
        Aac256 => "aac-256",
        Alac => "alac",
        #[default]
        Flac => "flac",
        Opus160 => "opus-160",
        Wav => "wav",
        WavPack => "wavpack",
        Dsf => "dsf",
        Aiff => "aiff",
        W64 => "w64",
    }
}

define_str_enum! {
    pub enum ReasoningEffort {
        Off => "off",
        Minimal => "minimal",
        Low => "low",
        Medium => "medium",
        High => "high",
        Xhigh => "xhigh",
        Max => "max",
    }
}

/// Wire protocol family for an AI model provider (`Anthropic / OpenAI / Google`).
///
/// Provider instance names are user-required custom strings decoupled from this protocol enum.
/// Legacy `"gemini"` maps to [`ProviderKind::Google`], and legacy `"openai-compatible"` / `"ollama"`
/// map to [`ProviderKind::Openai`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ProviderKind {
    Anthropic,
    #[default]
    Openai,
    Google,
}

impl ProviderKind {
    pub const ALL: [Self; 3] = [Self::Anthropic, Self::Openai, Self::Google];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Openai => "openai",
            Self::Google => "google",
        }
    }

    /// Official upstream API base URL used when `api_url` is left blank.
    pub const fn default_api_url(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::Openai => "https://api.openai.com/v1",
            Self::Google => "https://generativelanguage.googleapis.com",
        }
    }

    /// Official / derived model-catalog endpoint used when `models_url` is left blank.
    pub fn default_models_url(self, custom_api_url: Option<&str>) -> String {
        let base = custom_api_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.default_api_url())
            .trim_end_matches('/');
        match self {
            Self::Anthropic => {
                if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
            Self::Openai => {
                if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
            Self::Google => {
                if base.ends_with("/v1beta") || base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1beta/models")
                }
            }
        }
    }
}

impl Serialize for ProviderKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ProviderKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "anthropic" => Ok(Self::Anthropic),
            "openai" | "openai-compatible" | "ollama" => Ok(Self::Openai),
            "google" | "gemini" => Ok(Self::Google),
            _ => Err(serde::de::Error::unknown_variant(
                &raw,
                &["anthropic", "openai", "google"],
            )),
        }
    }
}

define_str_enum! {
    /// OpenAI wire protocol subtype (`Responses API` vs `Chat Completions`).
    #[derive(Default)]
    pub enum OpenaiApiMode {
        #[default]
        Responses => "responses",
        ChatCompletions => "chat-completions",
    }
}

define_str_enum! {
    /// Dual playlist mode: manual custom playlist vs live watched-folder mirror.
    #[derive(Default)]
    pub enum WorklistMode {
        #[default]
        Custom => "custom",
        WatchedFolder => "watched-folder",
    }
}

define_str_enum! {
    /// Playlist column sizing behavior configured on a column preset (no per-column width inputs).
    #[derive(Default)]
    pub enum ColumnWidthMode {
        #[default]
        Adaptive => "adaptive",
        Fixed => "fixed",
    }
}

define_str_enum! {
    /// Three-state MCP tool invocation permission policy (`始终允许 / 每次询问 / 已禁用`).
    pub enum McpToolPolicy {
        AlwaysAllow => "always-allow",
        NeedsApproval => "needs-approval",
        Disabled => "disabled",
    }
}

impl McpToolPolicy {
    /// Safe protocol default when a tool has no explicit override in `tool_policy`:
    /// read-only tools (`readOnlyHint == true`) default to [`Self::AlwaysAllow`];
    /// write / action tools default to [`Self::NeedsApproval`].
    pub const fn default_for_read_only(is_read_only: bool) -> Self {
        if is_read_only {
            Self::AlwaysAllow
        } else {
            Self::NeedsApproval
        }
    }
}

define_str_enum! {
    /// User response to an inline `请求调用 MCP 工具` confirmation card in AI Chat.
    pub enum ToolApprovalDecision {
        AllowOnce => "allow-once",
        AlwaysAllow => "always-allow",
        Reject => "reject",
    }
}

define_str_enum! {
    /// Background sync cadence for a remote-fetched skill (`SkillSourceKind::Remote`).
    #[derive(Default)]
    pub enum SkillRefreshSchedule {
        #[default]
        Manual => "manual",
        OnStartup => "on-startup",
        Every6Hours => "every-6h",
        Daily => "daily",
        Weekly => "weekly",
    }
}

impl_display_as_str!(
    ColorThemeId,
    UiFontSize,
    ColumnId,
    ProviderKind,
    OpenaiApiMode,
    WorklistMode,
    ColumnWidthMode,
    McpToolPolicy,
    ToolApprovalDecision,
    SkillRefreshSchedule
);

define_wire_enums! {
    "lowercase" pub enum ThemePreference { System, Light, Dark }
    "lowercase" pub enum LogLevel { Info, Debug }
    #[derive(Default)]
    "kebab-case" pub enum PlaybackMode {
        #[default]
        Sequential,
        RepeatAll,
        RepeatOne,
        #[serde(alias = "random")]
        Shuffle,
    }
    "snake_case" pub enum LibraryChangeReason { Scan, Import, Edit, Undo, Remove, Roots, Worklists }
    "kebab-case" pub enum McpConnectionState { Disconnected, Connecting, Connected, AuthRequired, Error, Disabled }
    "snake_case" pub enum LibraryView { All, NeedsAttention, RecentlyAdded, Missing }
    "snake_case" pub enum AttentionReason { MissingFile, Unreadable, NoCover, NoTitle, NoArtist, NoAlbum }
    "snake_case" pub enum SearchColumn { Title, Artist, Album, AlbumArtist, Genre, Path }
    "snake_case" pub enum SortField { Title, Artist, Album, AlbumArtist, Duration, Format, AddedAt, Path, Year, DiscNo, TrackNo, WorklistPosition }
    "lowercase" pub enum SortDir { Asc, Desc }
    "snake_case" pub enum MissingField { Title, Artist, Album, AlbumArtist, Genre, Year, TrackNo, Cover }
    "snake_case" pub enum ListField { Artist, Album, AlbumArtist, Genre, Year, Format }
    "lowercase" pub enum FileFailureCode { Io, Unsupported, Corrupt, Internal }
    "snake_case" pub enum EditSource { UiSingle, UiBatch, Agent }
    "lowercase" pub enum CaseMode { None, Upper, Lower, Title, Sentence }
    "kebab-case" pub enum BatchEditWarningKind { Readonly, Missing, ShortenReadonly, WmaMultiValue, CueCoverUnsupported, CueFieldIgnored }
    "lowercase" pub enum TranscodeOutcomeStatus { Completed, Failed, Skipped }
    "lowercase" pub enum FrontendLogLevel { Info, Warn, Error }
    "lowercase" pub enum SkillSourceKind { Builtin, User, Remote }
    "lowercase" pub enum AgentMessageRole { User, Assistant, System, Tool }
    #[derive(Default)]
    "lowercase" pub enum McpAuthKind { #[default] Auto, None, Token, Headers, Oauth }
    "camelCase" pub enum SettingsKey {
        Locale,
        Theme,
        ColorTheme,
        UiFontSize,
        Library,
        Playback,
        Proxy,
        Lyrics,
        TranscodePresets,
        Diagnostics,
        Workspace,
    }
}

impl PlaybackMode {
    pub const ALL: [Self; 4] = [
        Self::Sequential,
        Self::RepeatAll,
        Self::RepeatOne,
        Self::Shuffle,
    ];
}

impl SettingsKey {
    pub const ALL: [Self; 11] = [
        Self::Locale,
        Self::Theme,
        Self::ColorTheme,
        Self::UiFontSize,
        Self::Library,
        Self::Playback,
        Self::Proxy,
        Self::Lyrics,
        Self::TranscodePresets,
        Self::Diagnostics,
        Self::Workspace,
    ];
}
