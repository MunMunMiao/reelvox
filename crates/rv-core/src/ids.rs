//! Column, theme, playback, and provider identifiers.

use crate::wire::{define_str_enum, define_wire_enums, impl_display_as_str};

define_str_enum! {
    #[derive(Default)]
    pub enum ColorThemeId {
        #[default]
        StudioStone => "studio-stone",
        MineralSlate => "mineral-slate",
        GraphiteCobalt => "graphite-cobalt",
        VinylGold => "vinyl-gold",
        PhosphorJade => "phosphor-jade",
        NordicFjord => "nordic-fjord",
        TokyoViolet => "tokyo-violet",
        SakuraRose => "sakura-rose",
        KyotoMatcha => "kyoto-matcha",
        ObsidianMono => "obsidian-mono",
    }
}

define_str_enum! {
    /// Global UI root font size (`window.rem_size()` / `Theme::font_size`) controlling the
    /// shared `rem` zoom axis across GPUI, `gpui-component`, and `rv-ui-kit` tokens.
    ///
    /// [`UiFontSize::Default`] (`16px`) matches GPUI and `gpui-component`'s native `1rem` baseline.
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

impl_display_as_str!(ColorThemeId, UiFontSize, ColumnId);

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

define_str_enum! {
    pub enum ProviderKind {
        Openai => "openai",
        Anthropic => "anthropic",
        Gemini => "gemini",
        OpenaiCompatible => "openai-compatible",
        Ollama => "ollama",
    }
}

define_wire_enums! {
    "lowercase" pub enum ThemePreference { System, Light, Dark }
    "lowercase" pub enum LogLevel { Info, Debug }
    #[derive(Default)]
    "kebab-case" pub enum PlaybackMode { #[default] Sequential, RepeatAll, RepeatOne, Random, Shuffle }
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
    "lowercase" pub enum SkillSourceKind { Builtin, User }
    "lowercase" pub enum AgentMessageRole { User, Assistant, System, Tool }
    "lowercase" pub enum McpAuthKind { None, Token, Headers, Oauth }
    "camelCase" pub enum SettingsKey { Locale, Theme, ColorTheme, UiFontSize, Library, Playback, Startup, Diagnostics, Workspace }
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
