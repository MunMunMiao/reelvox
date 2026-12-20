#![forbid(unsafe_code)]
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command-line example: it prints the accessibility tree, timings and errors"
)]
//! Standalone fast scene playground for `rv-ui`.
//!
//! Usage:
//!   cargo run -p rv-ui --example playground --features devtools,test-support -- \
//!     [--scene welcome|shell|edit-layout|player-card|track-properties|transcode-queue|ai-chat|settings|realtime-analyzers|spectrogram|lyrics] \
//!     [--theme dark|light] [--color-theme archival-stone|...] [--font-size compact|default|large|extra-large] [--locale en-US|zh-Hans|ar|...] [--size WxH] \
//!     [--tab appearance|playback-control|decoding|output-device|proxy|about|presets|lyrics|transcode|providers|skills|mcp] \
//!     [--snap <out.png>] [--tree [<out.json>]]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
// Only the offscreen snap path (macOS Metal / Linux WGPU) measures wall time.
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::Duration;

use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyView, App, AppContext, Bounds, Context, Entity, IntoElement, Point, Render, RenderImage,
    Window, WindowBounds, WindowOptions, div, px, size,
};
use image::{Frame, RgbaImage};
use rv_app::{AppService, AppServiceConfig};
use rv_audio::PlayerStatus;
use rv_components::SurfaceCard;
use rv_core::{
    AgentStreamWireEvent, CanvasItem, ColorThemeId, CreateConversationInput, CreateProviderInput,
    LayoutPresetId, Locale, ModelSource, PlaybackMode, ProviderKind, ProviderModelEntry,
    ReasoningEffort, SettingsPatch, ThemePreference, UiFontSize, WorkspaceState,
};
use rv_db::NewTrack;
use rv_plugin_api::LaunchPlan;
use rv_plugin_chat::test_support::ChatView;
use rv_plugin_lyrics::LiveLyricsView;
use rv_plugin_oscilloscope::test_support::OscilloscopeView;
use rv_plugin_peak_meter::test_support::PeakMeterView;
use rv_plugin_properties::SingleView;
use rv_plugin_spectrogram::test_support::SpectrogramView;
use rv_plugin_spectrum::test_support::SpectrumView;
use rv_plugin_transcode::test_support::TranscodeQueueView;
use rv_ui::settings::SettingsDialogView;
use rv_ui::state::{SettingsTab, WorkbenchState};
use rv_ui::test_support::{create_plugin_pane, plugin_host, write_wav};
use rv_ui::{AppRootView, actions};
use rv_ui_kit::assets::ReelvoxAssets;
use rv_ui_kit::theme;
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Welcome,
    Shell,
    EditLayout,
    Settings,
    PlayerCard,
    TrackProperties,
    TranscodeQueue,
    AiChat,
    RealtimeAnalyzers,
    Spectrogram,
    Lyrics,
    Dsp,
}

impl Scene {
    fn parse(name: &str) -> Result<Self, String> {
        match name.trim().to_ascii_lowercase().as_str() {
            "welcome" => Ok(Self::Welcome),
            "shell" => Ok(Self::Shell),
            "edit-layout" | "edit" => Ok(Self::EditLayout),
            "settings" => Ok(Self::Settings),
            "player-card" | "player" | "player-footer" | "footer" => Ok(Self::PlayerCard),
            "properties" | "track-properties" => Ok(Self::TrackProperties),
            "transcode-queue" | "transcode" => Ok(Self::TranscodeQueue),
            "chat" | "ai-chat" => Ok(Self::AiChat),
            "analyzers" | "realtime-analyzers" => Ok(Self::RealtimeAnalyzers),
            "spectrogram" => Ok(Self::Spectrogram),
            "lyrics" => Ok(Self::Lyrics),
            "dsp" | "dsp-studio" => Ok(Self::Dsp),
            other => Err(format!(
                "unknown scene {other:?}; expected one of: welcome, shell, edit-layout, player-card, track-properties, transcode-queue, ai-chat, settings, realtime-analyzers, spectrogram, lyrics, dsp"
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Welcome => "welcome",
            Self::Shell => "shell",
            Self::EditLayout => "edit-layout",
            Self::Settings => "settings",
            Self::PlayerCard => "player-card",
            Self::TrackProperties => "track-properties",
            Self::TranscodeQueue => "transcode-queue",
            Self::AiChat => "ai-chat",
            Self::RealtimeAnalyzers => "realtime-analyzers",
            Self::Spectrogram => "spectrogram",
            Self::Lyrics => "lyrics",
            Self::Dsp => "dsp",
        }
    }

    fn default_size(self) -> (f32, f32) {
        match self {
            Self::Welcome => (1280.0, 820.0),
            Self::Shell => (1440.0, 900.0),
            Self::EditLayout => (1440.0, 900.0),
            Self::Settings => (1160.0, 780.0),
            Self::PlayerCard => (440.0, 620.0),
            Self::TrackProperties => (860.0, 760.0),
            Self::TranscodeQueue => (900.0, 720.0),
            Self::AiChat => (680.0, 820.0),
            Self::RealtimeAnalyzers => (1120.0, 520.0),
            Self::Spectrogram => (1180.0, 660.0),
            Self::Lyrics => (820.0, 720.0),
            Self::Dsp => (720.0, 520.0),
        }
    }
}

struct CliArgs {
    scene: Scene,
    settings_tab: SettingsTab,
    theme: ThemePreference,
    color_theme: ColorThemeId,
    font_size: UiFontSize,
    locale: Locale,
    size: (f32, f32),
    snap: Option<PathBuf>,
    // Read by `maybe_write_tree`, which only exists on the offscreen-render platforms.
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        expect(
            dead_code,
            reason = "read only by the offscreen-render platforms' `maybe_write_tree`"
        )
    )]
    tree: Option<Option<PathBuf>>,
    #[cfg_attr(
        not(any(target_os = "macos", target_os = "linux")),
        expect(
            dead_code,
            reason = "read only by the offscreen-render platforms' `maybe_write_css`"
        )
    )]
    css: Option<PathBuf>,
}

impl CliArgs {
    fn parse() -> Self {
        let mut scene = Scene::Shell;
        let mut settings_tab = SettingsTab::Plugin {
            plugin: "chat",
            page: "providers",
        };
        let mut theme_pref = ThemePreference::Dark;
        let mut color_theme = ColorThemeId::ArchivalStone;
        let mut font_size = UiFontSize::Default;
        let mut locale = Locale::EnUs;
        let mut explicit_size: Option<(f32, f32)> = None;
        let mut snap: Option<PathBuf> = None;
        let mut tree: Option<Option<PathBuf>> = None;
        let mut css: Option<PathBuf> = None;

        let mut args = std::env::args().skip(1).peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--help" | "-h" => {
                    print_help();
                    std::process::exit(0);
                }
                "--list-scenes" => {
                    for s in [
                        Scene::Welcome,
                        Scene::Shell,
                        Scene::EditLayout,
                        Scene::PlayerCard,
                        Scene::TrackProperties,
                        Scene::TranscodeQueue,
                        Scene::AiChat,
                        Scene::Settings,
                        Scene::RealtimeAnalyzers,
                        Scene::Spectrogram,
                        Scene::Lyrics,
                    ] {
                        println!("{}", s.as_str());
                    }
                    std::process::exit(0);
                }
                "--scene" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--scene requires a name"));
                    scene = Scene::parse(&val).unwrap_or_else(|e| fatal(&e));
                }
                "--settings-tab" | "--tab" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--tab requires a tab name"));
                    settings_tab = parse_settings_tab(&val).unwrap_or_else(|e| fatal(&e));
                }
                "--color-theme" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--color-theme requires a theme id"));
                    color_theme = parse_color_theme(&val).unwrap_or_else(|e| fatal(&e));
                }
                "--theme" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--theme requires dark|light"));
                    theme_pref = match val.to_ascii_lowercase().as_str() {
                        "dark" => ThemePreference::Dark,
                        "light" => ThemePreference::Light,
                        other => fatal(&format!(
                            "unknown --theme {other:?}; expected dark or light"
                        )),
                    };
                }
                "--font-size" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--font-size requires a size"));
                    font_size = parse_font_size(&val).unwrap_or_else(|e| fatal(&e));
                }
                "--locale" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--locale requires a code"));
                    locale = parse_locale(&val).unwrap_or_else(|e| fatal(&e));
                }
                "--size" => {
                    let val = args.next().unwrap_or_else(|| fatal("--size requires WxH"));
                    explicit_size = Some(parse_size(&val).unwrap_or_else(|e| fatal(&e)));
                }
                "--snap" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--snap requires an output path"));
                    snap = Some(PathBuf::from(val));
                }
                "--tree" => {
                    let out = if args.peek().is_some_and(|next| !next.starts_with('-')) {
                        args.next().map(PathBuf::from)
                    } else {
                        None
                    };
                    tree = Some(out);
                }
                "--css" => {
                    let val = args
                        .next()
                        .unwrap_or_else(|| fatal("--css requires an output path"));
                    css = Some(PathBuf::from(val));
                }
                other => fatal(&format!("unrecognized argument {other:?} (try --help)")),
            }
        }

        Self {
            scene,
            settings_tab,
            theme: theme_pref,
            color_theme,
            font_size,
            locale,
            size: explicit_size.unwrap_or_else(|| scene.default_size()),
            snap,
            tree,
            css,
        }
    }
}

fn fatal(message: &str) -> ! {
    eprintln!("playground error: {message}");
    std::process::exit(2);
}

fn print_help() {
    println!(
        "rv-ui standalone scene playground\n\n\
         USAGE:\n  \
           cargo run -p rv-ui --example playground --features devtools,test-support -- [OPTIONS]\n\n\
         OPTIONS:\n  \
           --scene <name>      Scene: welcome | shell | edit-layout | player-card | track-properties | transcode-queue | ai-chat | settings | realtime-analyzers | spectrogram | lyrics\n  \
           --settings-tab <tab> Settings: appearance | playback-control | decoding | output-device | proxy | about | presets | lyrics | transcode | providers | skills | mcp (default: providers)\n  \
           --tab <tab>         Alias for --settings-tab\n  \
           --theme <mode>      Theme: dark | light (default: dark)\n  \
           --color-theme <id>  Color theme: archival-stone | silver-gelatin | walnut-brass | prussian-titanium\n  \
           --font-size <size>  UI font size: compact | default | large | extra-large (default: default)\n  \
           --locale <code>     Locale: en-US | zh-Hans | zh-Hant-HK | zh-Hant-TW | ja | ko | ar | es | fr | ru\n  \
           --size <WxH>        Window size in logical pixels, e.g. 1440x900\n  \
           --snap <out.png>    Render offscreen via GPU and save PNG without opening an OS window\n  \
           --tree [<out.json>] Dump deterministic UI tree JSON\n  \
           --list-scenes       Print available scene names\n  \
           -h, --help          Print this help"
    );
}

fn parse_settings_tab(name: &str) -> Result<SettingsTab, String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "appearance" => Ok(SettingsTab::Appearance),
        "playback-control" | "playback" => Ok(SettingsTab::PlaybackControl),
        "decoding" => Ok(SettingsTab::Decoding),
        "output-device" | "output-devices" => Ok(SettingsTab::OutputDevice),
        "proxy" => Ok(SettingsTab::Proxy),
        "about" => Ok(SettingsTab::About),
        "presets" | "column-presets" => Ok(SettingsTab::Plugin {
            plugin: "library",
            page: "presets",
        }),
        "lyrics" => Ok(SettingsTab::Plugin {
            plugin: "lyrics",
            page: "general",
        }),
        "transcode" | "transcode-presets" => Ok(SettingsTab::Plugin {
            plugin: "transcode",
            page: "presets",
        }),
        "providers" => Ok(SettingsTab::Plugin {
            plugin: "chat",
            page: "providers",
        }),
        "skills" => Ok(SettingsTab::Plugin {
            plugin: "chat",
            page: "skills",
        }),
        "mcp" => Ok(SettingsTab::Plugin {
            plugin: "chat",
            page: "mcp",
        }),
        other => Err(format!(
            "unknown --settings-tab {other:?}; expected appearance, playback-control, decoding, output-device, proxy, about, presets, lyrics, transcode, providers, skills, or mcp"
        )),
    }
}

fn parse_color_theme(name: &str) -> Result<ColorThemeId, String> {
    let normalized = name.trim().to_ascii_lowercase();
    ColorThemeId::ALL
        .into_iter()
        .find(|id| id.as_str() == normalized)
        .ok_or_else(|| {
            let valid = ColorThemeId::ALL.map(ColorThemeId::as_str).join(", ");
            format!("unknown --color-theme {name:?}; expected one of: {valid}")
        })
}

fn parse_font_size(name: &str) -> Result<UiFontSize, String> {
    let normalized = name.trim().to_ascii_lowercase();
    UiFontSize::ALL
        .into_iter()
        .find(|size| size.as_str() == normalized)
        .ok_or_else(|| {
            let valid = UiFontSize::ALL.map(UiFontSize::as_str).join(", ");
            format!("unknown --font-size {name:?}; expected one of: {valid}")
        })
}

fn parse_locale(code: &str) -> Result<Locale, String> {
    match code.trim() {
        "en" | "en-US" => Ok(Locale::EnUs),
        "zh" | "zh-CN" | "zh-Hans" => Ok(Locale::ZhHans),
        "zh-HK" | "zh-Hant-HK" => Ok(Locale::ZhHantHk),
        "zh-TW" | "zh-Hant-TW" => Ok(Locale::ZhHantTw),
        "ja" | "ja-JP" => Ok(Locale::Ja),
        "ko" | "ko-KR" => Ok(Locale::Ko),
        "ar" => Ok(Locale::Ar),
        "es" => Ok(Locale::Es),
        "fr" => Ok(Locale::Fr),
        "ru" => Ok(Locale::Ru),
        other => Err(format!(
            "unsupported locale {other:?}; expected en-US, zh-Hans, zh-Hant-HK, zh-Hant-TW, ja, ko, ar, es, fr, or ru"
        )),
    }
}

fn parse_size(raw: &str) -> Result<(f32, f32), String> {
    let (w_str, h_str) = raw
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("invalid --size {raw:?}; expected WxH such as 1440x900"))?;
    let w: f32 = w_str
        .parse()
        .map_err(|_| format!("invalid width in --size {raw:?}"))?;
    let h: f32 = h_str
        .parse()
        .map_err(|_| format!("invalid height in --size {raw:?}"))?;
    if w < 240.0 || h < 140.0 {
        return Err(format!("--size {raw:?} is too small (minimum 240x140)"));
    }
    Ok((w, h))
}

fn procedural_cover(palette: ([u8; 3], [u8; 3], [u8; 3])) -> Arc<RenderImage> {
    let side = 128_u32;
    let mut img = RgbaImage::new(side, side);
    let (top_c, bot_c, accent) = palette;
    let center = (side as f32 - 1.0) * 0.5;
    for y in 0..side {
        let ty = y as f32 / (side - 1) as f32;
        for x in 0..side {
            let tx = x as f32 / (side - 1) as f32;
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let mut r = f32::from(top_c[0]) * (1.0 - ty) + f32::from(bot_c[0]) * ty;
            let mut g = f32::from(top_c[1]) * (1.0 - ty) + f32::from(bot_c[1]) * ty;
            let mut b = f32::from(top_c[2]) * (1.0 - ty) + f32::from(bot_c[2]) * ty;
            if (26.0..=48.0).contains(&dist) {
                let ring = ((dist - 26.0) * 0.65).sin().abs() * 0.35;
                r = r * (1.0 - ring) + f32::from(accent[0]) * ring;
                g = g * (1.0 - ring) + f32::from(accent[1]) * ring;
                b = b * (1.0 - ring) + f32::from(accent[2]) * ring;
            } else if dist < 9.0 {
                r = f32::from(accent[0]);
                g = f32::from(accent[1]);
                b = f32::from(accent[2]);
            } else {
                r += tx * 14.0;
                b += (1.0 - tx) * 14.0;
            }
            img.put_pixel(
                x,
                y,
                image::Rgba([
                    r.clamp(0.0, 255.0) as u8,
                    g.clamp(0.0, 255.0) as u8,
                    b.clamp(0.0, 255.0) as u8,
                    255,
                ]),
            );
        }
    }
    Arc::new(RenderImage::new([Frame::new(img)]))
}

/// Analyzes a synthetic tone mix so the offline analyzer scene needs no audio files on disk.
fn spectrogram_fixture(sample_rate: u32, tones: &[f32]) -> rv_audio::SpectrogramData {
    let frames = (f64::from(sample_rate) * 6.0) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        let time = frame as f32 / sample_rate as f32;
        let sample: f32 = tones
            .iter()
            .map(|hz| 0.4 * (std::f32::consts::TAU * hz * time).sin())
            .sum();
        samples.push(sample);
        samples.push(sample);
    }
    rv_audio::compute_spectrogram_from_pcm(
        &samples,
        sample_rate,
        2,
        2048,
        rv_audio::WindowKind::Hann,
        256,
    )
}

struct TrackSpec<'a> {
    idx: i64,
    title: &'a str,
    artist: &'a str,
    album: &'a str,
    genre: &'a str,
    year: i64,
    format: (&'a str, &'a str),
    sample_rate: i64,
    bit_depth: Option<i64>,
    bitrate: i64,
    duration_ms: i64,
    cue: bool,
    writable: bool,
}

fn make_track(spec: TrackSpec<'_>) -> NewTrack {
    let mut tags = std::collections::BTreeMap::new();
    tags.insert("TITLE".into(), vec![spec.title.into()]);
    tags.insert("ARTIST".into(), vec![spec.artist.into()]);
    tags.insert("ALBUM".into(), vec![spec.album.into()]);
    tags.insert("ALBUMARTIST".into(), vec![spec.artist.into()]);
    tags.insert("GENRE".into(), vec![spec.genre.into()]);
    tags.insert("DATE".into(), vec![spec.year.to_string()]);
    tags.insert("TRACKNUMBER".into(), vec![spec.idx.to_string()]);
    tags.insert("TRACKTOTAL".into(), vec!["6".into()]);
    tags.insert("DISCNUMBER".into(), vec!["1".into()]);
    tags.insert("DISCTOTAL".into(), vec!["1".into()]);
    tags.insert("COMPOSER".into(), vec![spec.artist.into()]);
    tags.insert("BPM".into(), vec![(92 + spec.idx * 6).to_string()]);
    tags.insert("REPLAYGAIN_TRACK_GAIN".into(), vec!["-6.42 dB".into()]);

    NewTrack {
        path: format!(
            "/Volumes/StudioMasters/{}/{:02} - {}.{}",
            spec.album, spec.idx, spec.title, spec.format.0
        ),
        track_key: format!("playground-track-{}", spec.idx),
        cue_path: spec
            .cue
            .then(|| format!("/Volumes/StudioMasters/{}/disc1.cue", spec.album)),
        cue_track_no: spec.cue.then_some(spec.idx),
        cue_start_ms: spec.cue.then_some(0),
        cue_end_ms: spec.cue.then_some(spec.duration_ms),
        size: (spec.duration_ms * spec.bitrate) / 8,
        mtime: 1_730_000_000 + spec.idx * 3600,
        container: spec.format.0.into(),
        codec: spec.format.1.into(),
        duration_ms: spec.duration_ms,
        bitrate: Some(spec.bitrate),
        sample_rate: Some(spec.sample_rate),
        channels: Some(2),
        bit_depth: spec.bit_depth,
        title: Some(spec.title.into()),
        artist: Some(spec.artist.into()),
        album: Some(spec.album.into()),
        album_artist: Some(spec.artist.into()),
        genre: Some(spec.genre.into()),
        year: Some(spec.year),
        track_no: Some(spec.idx),
        track_total: Some(6),
        disc_no: Some(1),
        disc_total: Some(1),
        comment: Some("24-bit Studio Master · Verified Checksum".into()),
        has_cover: true,
        cover_hash: Some(format!("pg-cover-{}", spec.idx)),
        tags,
        writable: spec.writable,
        scan_error: None,
    }
}

fn seed_app_fixtures(app: &AppService) -> (Vec<i64>, i64) {
    let provider = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Anthropic,
            name: "Anthropic Studio".into(),
            api_url: Some("https://api.anthropic.com".into()),
            models_url: None,
            openai_api_mode: None,
            models: Some(vec![
                ProviderModelEntry {
                    id: "claude-sonnet-4-5".into(),
                    display_name: Some("Claude Sonnet 4.5".into()),
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![
                        ReasoningEffort::Low,
                        ReasoningEffort::Medium,
                        ReasoningEffort::High,
                    ],
                    enabled: true,
                },
                ProviderModelEntry {
                    id: "claude-opus-4-5".into(),
                    display_name: Some("Claude Opus 4.5".into()),
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![ReasoningEffort::High],
                    enabled: true,
                },
            ]),
            options: None,
            enabled: Some(true),
            api_key: Some("sk-ant-playground-fixture".into()),
        })
        .expect("seed Anthropic provider");
    let _ = app
        .providers_create(CreateProviderInput {
            kind: ProviderKind::Openai,
            name: "OpenAI Mastering".into(),
            api_url: Some("https://api.openai.com/v1".into()),
            models_url: None,
            openai_api_mode: None,
            models: Some(vec![
                ProviderModelEntry {
                    id: "gpt-4o".into(),
                    display_name: Some("GPT-4o".into()),
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![],
                    enabled: true,
                },
                ProviderModelEntry {
                    id: "o3-mini".into(),
                    display_name: Some("o3-mini".into()),
                    source: ModelSource::Manual,
                    supported_reasoning_efforts: vec![
                        ReasoningEffort::Low,
                        ReasoningEffort::Medium,
                        ReasoningEffort::High,
                    ],
                    enabled: true,
                },
            ]),
            options: None,
            enabled: Some(true),
            api_key: Some("sk-openai-playground-fixture".into()),
        })
        .expect("seed OpenAI provider");

    let tracks = [
        make_track(TrackSpec {
            idx: 1,
            title: "So What (96kHz Studio Remaster)",
            artist: "Miles Davis",
            album: "Kind of Blue",
            genre: "Modal Jazz",
            year: 1959,
            format: ("flac", "flac"),
            sample_rate: 96_000,
            bit_depth: Some(24),
            bitrate: 2_840,
            duration_ms: 562_000,
            cue: false,
            writable: true,
        }),
        make_track(TrackSpec {
            idx: 2,
            title: "Merry Christmas Mr. Lawrence",
            artist: "坂本龍一 / Ryuichi Sakamoto",
            album: "1996 (Deluxe Vinyl Rip)",
            genre: "Modern Classical",
            year: 1996,
            format: ("flac", "flac"),
            sample_rate: 192_000,
            bit_depth: Some(24),
            bitrate: 4_620,
            duration_ms: 286_000,
            cue: true,
            writable: true,
        }),
        make_track(TrackSpec {
            idx: 3,
            title: "Giorgio by Moroder",
            artist: "Daft Punk",
            album: "Random Access Memories",
            genre: "Electronic",
            year: 2013,
            format: ("flac", "flac"),
            sample_rate: 88_200,
            bit_depth: Some(24),
            bitrate: 2_790,
            duration_ms: 544_000,
            cue: false,
            writable: true,
        }),
        make_track(TrackSpec {
            idx: 4,
            title: "夜曲 · Nocturne Op. 9 No. 2",
            artist: "Frédéric Chopin · 傅聪",
            album: "Chopin Nocturnes Complete",
            genre: "Classical",
            year: 1980,
            format: ("wav", "pcm_s24le"),
            sample_rate: 96_000,
            bit_depth: Some(24),
            bitrate: 4_608,
            duration_ms: 272_000,
            cue: false,
            writable: true,
        }),
        make_track(TrackSpec {
            idx: 5,
            title: "Everything In Its Right Place",
            artist: "Radiohead",
            album: "Kid A",
            genre: "Art Rock",
            year: 2000,
            format: ("m4a", "alac"),
            sample_rate: 48_000,
            bit_depth: Some(24),
            bitrate: 1_560,
            duration_ms: 251_000,
            cue: false,
            writable: false,
        }),
        make_track(TrackSpec {
            idx: 6,
            title: "ليلة حب · Laylat Hob",
            artist: "أم كلثوم / Umm Kulthum",
            album: "Live in Cairo",
            genre: "Arabic Classical",
            year: 1973,
            format: ("flac", "flac"),
            sample_rate: 96_000,
            bit_depth: Some(24),
            bitrate: 2_610,
            duration_ms: 418_000,
            cue: false,
            writable: true,
        }),
    ];

    let report = app
        .repo()
        .upsert_tracks(&tracks)
        .expect("upsert fixture tracks");
    let ids = tracks
        .iter()
        .map(|track| report.track_ids_by_key[&track.track_key])
        .collect();
    (ids, provider.id)
}

fn populate_chat_fixture(pane: &Entity<ChatView>, track_ids: &[i64], cx: &mut App) {
    pane.update(cx, |pane, cx| {
        pane.seed_catalog_sync(cx);
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({"type": "RUN_STARTED", "threadId": "pg-conv", "runId": "run-1"}),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "REASONING_MESSAGE_CONTENT",
                    "delta": "Inspecting hi-res sample rates and ReplayGain tags across 6 studio master tracks."
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "TOOL_CALL_START",
                    "toolCallId": "tc-overview",
                    "toolCallName": "library_overview"
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({"type": "TOOL_CALL_ARGS", "toolCallId": "tc-overview", "delta": "{}"}),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "TOOL_CALL_RESULT",
                    "toolCallId": "tc-overview",
                    "content": "{\"tracks\":6,\"lossless\":6,\"hiRes\":5}"
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "TOOL_CALL_START",
                    "toolCallId": "tc-write",
                    "toolCallName": "update_tags"
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "CUSTOM",
                    "name": "edit_receipt",
                    "value": {
                        "tool": "update_tags",
                        "batchId": 1,
                        "trackIds": [track_ids[0], track_ids[1]]
                    }
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "TOOL_CALL_RESULT",
                    "toolCallId": "tc-write",
                    "content": format!("{{\"batchId\":1,\"updatedTrackIds\":[{},{}]}}", track_ids[0], track_ids[1])
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "TEXT_MESSAGE_CONTENT",
                    "messageId": "pg-msg-1",
                    "delta": "Normalized **Album Artist** and verified `96kHz / 24-bit` stream headers across your mastering worklist:\n\n```flac\nmetaflac --show-sample-rate --show-bps \"01 - So What.flac\"\n# 96000 Hz / 24-bit lossless verified\n```\n\nReady to queue ALAC / Opus transcodes whenever you'd like."
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::Chunk {
                stream_id: "pg-turn-1".into(),
                chunk: json!({
                    "type": "RUN_FINISHED",
                    "finishReason": "stop",
                    "usage": {"promptTokens": 640, "completionTokens": 182}
                }),
            },
            cx,
        );
        pane.inject_wire(
            AgentStreamWireEvent::End {
                stream_id: "pg-turn-1".into(),
                error: None,
            },
            cx,
        );
    });
}

/// Framed showcase wrapper for isolated sub-views (`player-card`, `track-properties`, `transcode-queue`, `ai-chat`, `settings`).
struct SceneFrame {
    state: Entity<WorkbenchState>,
    title: String,
    subtitle: String,
    body: AnyView,
    padded: bool,
}

impl Render for SceneFrame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = self.state.read(cx).mono_theme();
        div()
            .id("playground-scene-frame")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .bg(mono.bg)
            .text_color(mono.fg)
            .child(
                div()
                    .h(px(36.0))
                    .px_4()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(mono.bg_chrome)
                    .border_b(px(1.0))
                    .border_color(mono.border)
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(mono.fg_2)
                            .child(self.subtitle.clone()),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(self.padded, |this| {
                        this.p_6()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .bg(mono.bg)
                            .child(
                                SurfaceCard::stage(mono)
                                    .w_full()
                                    .overflow_hidden()
                                    .child(self.body.clone()),
                            )
                    })
                    .when(!self.padded, |this| this.child(self.body.clone())),
            )
    }
}

fn build_workbench_state(
    app: Arc<AppService>,
    rt_handle: tokio::runtime::Handle,
    cli: &CliArgs,
    track_ids: &[i64],
    provider_id: i64,
    start_bridges: bool,
    cx: &mut App,
) -> Entity<WorkbenchState> {
    let palettes = [
        ([34, 86, 168], [16, 28, 62], [116, 188, 255]),
        ([168, 52, 62], [44, 18, 28], [255, 174, 128]),
        ([38, 128, 108], [14, 42, 38], [118, 236, 196]),
        ([112, 68, 164], [32, 20, 56], [212, 168, 255]),
        ([166, 112, 36], [48, 32, 12], [255, 214, 112]),
        ([44, 118, 148], [16, 36, 48], [132, 222, 248]),
    ];

    let mut playback_settings = app.get_settings().unwrap_or_default().playback;
    playback_settings.mode = PlaybackMode::RepeatAll;
    app.set_settings(SettingsPatch {
        playback: Some(Some(playback_settings)),
        ui_font_size: Some(Some(cli.font_size)),
        ..Default::default()
    })
    .expect("set playground playback settings");

    let state = cx
        .new(|cx| WorkbenchState::new_with_library_loading(Arc::clone(&app), rt_handle, false, cx));
    state.update(cx, |state, cx| {
        state.reload_tracks_sync(cx);
        if start_bridges {
            state.start_bridges(cx);
        }
        let default_wl = state.active_worklist_id().expect("default worklist");
        // Fixtures seed through the service synchronously; the UI path is asynchronous.
        app.rename_worklist(&rv_core::RenameWorklistParams {
            worklist_id: default_wl,
            name: "Mastering Queue".into(),
        })
        .expect("rename playground worklist");
        let seed = |worklist_id: i64, track_ids: Vec<i64>| {
            app.add_tracks(&rv_core::WorklistTracksParams {
                worklist_id,
                track_ids,
            })
            .expect("seed playground worklist");
        };
        let create = |name: &str| {
            app.create_worklist(&rv_core::CreateWorklistParams {
                name: name.into(),
                insert_at: None,
                watched_root_path: None,
                column_preset_id: None,
            })
            .expect("create playground worklist")
            .id
        };
        seed(default_wl, track_ids.to_vec());
        seed(create("Vinyl Rips 24/96"), vec![track_ids[1], track_ids[3]]);
        seed(create("Arabic & World"), vec![track_ids[5]]);
        state.reload_library(cx);
        state.reload_tracks_sync(cx);
        state.select_worklist(default_wl, cx);
        state.reload_tracks_sync(cx);
        state.select_tracks(vec![track_ids[0], track_ids[1]], cx);

        for (idx, &tid) in track_ids.iter().enumerate() {
            let cover = procedural_cover(palettes[idx % palettes.len()]);
            state.seed_cover_image(tid, Some(&format!("pg-cover-{}", idx + 1)), cover, cx);
        }

        let playing_row = state.tracks_page().rows.first().cloned();
        let mut snap = state.playback_snapshot().player_state.clone();
        snap.status = PlayerStatus::Playing;
        snap.track_id = Some(track_ids[0]);
        snap.duration = 562.0;
        snap.current_time = 214.0;
        snap.volume = 0.84;
        state.set_playback_preview(snap, playing_row, cx);

        let is_dark = matches!(cli.theme, ThemePreference::Dark);
        state.set_system_dark(is_dark, cx);
        state.set_color_theme(cli.color_theme, cx);
        state.set_theme(cli.theme, cx);
        state.set_locale(cli.locale, cx);
        state.note_viewport(f64::from(cli.size.0), f64::from(cli.size.1));

        if cli.scene == Scene::Welcome {
            state.open_welcome_walkthrough(cx);
        } else {
            state.apply_layout_preset(LayoutPresetId::ClassicWorkbench, cx);
        }

        match cli.scene {
            Scene::Welcome
            | Scene::PlayerCard
            | Scene::TrackProperties
            | Scene::TranscodeQueue
            | Scene::AiChat
            | Scene::RealtimeAnalyzers
            | Scene::Spectrogram
            | Scene::Lyrics
            | Scene::Dsp => {}
            Scene::Shell | Scene::EditLayout => {
                let conv = app
                    .agent_conversation_create(CreateConversationInput {
                        provider_id,
                        model: Some("claude-sonnet-4-5".into()),
                        title: Some("Hi-Res Tag & ReplayGain Audit".into()),
                        worklist_id: Some(Some(default_wl)),
                    })
                    .expect("create conversation");
                let mut ws = WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench);
                ws.active_worklist_id = Some(default_wl);
                if let Some(chat_tab) = ws.tabs.get_mut("tab-chat-new") {
                    chat_tab.run_id = format!("session:{}", conv.id);
                    chat_tab.title = Some("Hi-Res Tag & ReplayGain Audit".into());
                    chat_tab.state = serde_json::json!({
                        "conversationId": conv.id,
                        "providerId": provider_id,
                        "model": "claude-sonnet-4-5",
                        "reasoningEffort": ReasoningEffort::Medium,
                    });
                }
                for item in &mut ws.items {
                    if let CanvasItem::Group {
                        id, active_tab_id, ..
                    } = item
                        && id == "preset-classic-right"
                    {
                        *active_tab_id = "tab-chat-new".to_owned();
                    }
                }
                state.apply_synced_workspace(ws, "playground", cx);
                state.set_editing_layout(cli.scene == Scene::EditLayout, cx);
            }
            Scene::Settings => {
                state.open_settings(cli.settings_tab, cx);
            }
        }
    });

    actions::install_workbench(&state, cx);
    actions::register_app_actions(cx);
    actions::bind_global_keys(cx);
    state
}

fn mount_scene_root(
    cli: &CliArgs,
    state: Entity<WorkbenchState>,
    track_ids: &[i64],
    provider_id: i64,
    window: &mut Window,
    cx: &mut App,
) -> (AnyView, Option<(Entity<AppRootView>, String)>) {
    let subtitle = format!(
        "scene={} · theme={:?} · locale={} · {}x{}",
        cli.scene.as_str(),
        cli.theme,
        cli.locale.code(),
        cli.size.0 as u32,
        cli.size.1 as u32
    );

    match cli.scene {
        Scene::Welcome | Scene::EditLayout => {
            let root = cx.new(|cx| AppRootView::new(state, window, cx));
            (root.into(), None)
        }
        Scene::Shell => {
            let root = cx.new(|cx| AppRootView::new(state, window, cx));
            (root.clone().into(), Some((root, "tab-chat-new".to_owned())))
        }
        Scene::Settings => {
            let dialog = cx.new(|cx| SettingsDialogView::new(state.clone(), window, cx));
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Settings Dialog Scene".into(),
                    subtitle,
                    body: dialog.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::PlayerCard => {
            let pane = create_plugin_pane(&state, "tab-player-live".to_owned(), window, cx);
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Vertical Player Card Scene".into(),
                    subtitle,
                    body: pane,
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::TrackProperties => {
            let tab_id = state.update(cx, |state, cx| {
                state.open_tool_window_for_tab(
                    "properties",
                    LaunchPlan {
                        run_id: rv_core::canonical_tracks_run_id(&[track_ids[0]])
                            .expect("positive track id"),
                        title: None,
                        state: serde_json::json!({"trackIds": [track_ids[0]]}),
                    },
                    None,
                    None,
                    size(px(560.), px(640.)),
                    cx,
                )
            });
            let pane = create_plugin_pane(&state, tab_id, window, cx)
                .downcast::<SingleView>()
                .expect("registered properties pane");
            pane.update(cx, SingleView::load_detail_sync);
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Track Properties Inspector Scene".into(),
                    subtitle,
                    body: pane.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::TranscodeQueue => {
            let tab_id = state.update(cx, |state, cx| {
                state
                    .add_canvas_block("transcode.queue", cx)
                    .expect("mount transcode.queue block")
            });
            let pane = create_plugin_pane(&state, tab_id, window, cx)
                .downcast::<TranscodeQueueView>()
                .expect("registered transcode queue pane");
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Transcode Queue Monitor Scene".into(),
                    subtitle,
                    body: pane.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::AiChat => {
            let tab_id = state.update(cx, |state, cx| {
                let conv = state
                    .app()
                    .agent_conversation_create(CreateConversationInput {
                        provider_id,
                        model: Some("claude-sonnet-4-5".into()),
                        title: Some("Hi-Res Tag & ReplayGain Audit".into()),
                        worklist_id: Some(state.active_worklist_id()),
                    })
                    .expect("create conversation");
                let mut ws = state.workspace().clone();
                if let Some(chat_tab) = ws.tabs.get_mut("tab-chat-new") {
                    chat_tab.run_id = format!("session:{}", conv.id);
                    chat_tab.title = Some("Hi-Res Tag & ReplayGain Audit".into());
                    chat_tab.state = serde_json::json!({
                        "conversationId": conv.id,
                        "providerId": provider_id,
                        "model": "claude-sonnet-4-5",
                        "reasoningEffort": ReasoningEffort::High,
                    });
                }
                state.apply_synced_workspace(ws, "playground", cx);
                "tab-chat-new".to_owned()
            });
            let host = plugin_host(state.read(cx), Some(tab_id.into()));
            let pane = cx.new(|cx| ChatView::new(host, window, cx));
            populate_chat_fixture(&pane, track_ids, cx);
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · AI Library Assistant Scene".into(),
                    subtitle,
                    body: pane.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::RealtimeAnalyzers => {
            state.update(cx, |state, cx| {
                let mut ws = WorkspaceState::from_preset(LayoutPresetId::AcousticMastering);
                ws.active_worklist_id = state.active_worklist_id();
                if let Some(spec) = ws.tabs.get_mut("tab-spectrum-live") {
                    spec.state = serde_json::json!({"palette": "classic"});
                }
                if let Some(scope) = ws.tabs.get_mut("tab-oscilloscope-live") {
                    scope.state =
                        serde_json::json!({"palette": "darkScope", "viewMode": "xyVector"});
                }
                state.apply_synced_workspace(ws, "playground", cx);
            });
            let tap = state.read(cx).app().transport().audio_tap();
            let frames = 4096usize;
            let mut pcm = Vec::with_capacity(frames * 2);
            for i in 0..frames {
                let t = i as f32 / 48_000.0;
                let left = 0.65 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 1_760.0 * t).sin();
                let right = 0.60 * (2.0 * std::f32::consts::PI * 440.0 * t + 0.55).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 3_520.0 * t).sin();
                pcm.push(left);
                pcm.push(right);
            }
            tap.inject_test_samples(&pcm, 2, 48_000, 1.0, 1, 1, rv_audio::TapStreamState::Active);
            let peak = create_plugin_pane(&state, "tab-peak-meter-live".to_owned(), window, cx)
                .downcast::<PeakMeterView>()
                .expect("peak-meter pane");
            let spec = create_plugin_pane(&state, "tab-spectrum-live".to_owned(), window, cx)
                .downcast::<SpectrumView>()
                .expect("spectrum pane");
            let scope = create_plugin_pane(&state, "tab-oscilloscope-live".to_owned(), window, cx)
                .downcast::<OscilloscopeView>()
                .expect("oscilloscope pane");
            peak.update(cx, |v, cx| {
                let _ = v.step_for_test(0.016, cx);
            });
            spec.update(cx, |v, cx| {
                let _ = v.step_for_test(0.016, cx);
            });
            scope.update(cx, |v, cx| {
                let _ = v.step_for_test(cx);
            });
            let body = cx.new(|_| AnalyzersGrid { peak, spec, scope });
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Real-Time Audio Analyzers Scene".into(),
                    subtitle,
                    body: body.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::Spectrogram => {
            // FLAC 24/96 beside the 48 kHz ALAC fixture, so the specs match the seeded analysis.
            let (first, second) = (track_ids[0], track_ids[4]);
            let app = state.read(cx).app().clone();
            // A true-lossless 96 kHz master beside a 48 kHz file with a ~20 kHz cutoff.
            app.seed_spectrogram_for_test(
                first,
                None,
                None,
                Arc::new(spectrogram_fixture(96_000, &[1_000.0, 30_000.0])),
            );
            app.seed_spectrogram_for_test(
                second,
                None,
                None,
                Arc::new(spectrogram_fixture(48_000, &[1_000.0, 18_000.0])),
            );
            let tab_id = state.update(cx, |state, cx| {
                state.open_tool_window_for_tab(
                    "spectrogram.track",
                    LaunchPlan {
                        run_id: rv_core::canonical_tracks_run_id(&[first, second])
                            .expect("positive track ids"),
                        title: Some("Spectrum Comparison".into()),
                        state: serde_json::json!({"trackIds": [first, second]}),
                    },
                    None,
                    None,
                    size(px(960.), px(620.)),
                    cx,
                )
            });
            let pane = create_plugin_pane(&state, tab_id, window, cx)
                .downcast::<SpectrogramView>()
                .expect("registered spectrogram pane");
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Offline Spectrogram Analyzer Scene".into(),
                    subtitle,
                    body: pane.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::Lyrics => {
            // A real file plus a bilingual sidecar keeps the offline scene self-contained.
            let dir = std::env::temp_dir().join("rv-playground-lyrics");
            std::fs::create_dir_all(&dir).expect("create lyrics fixture dir");
            let wav = dir.join("Nocturne.wav");
            write_wav(&wav);
            std::fs::write(
                wav.with_extension("lrc"),
                "[ti:Nocturne]\n[00:01.00]Blue in Green\n[00:01.00]蓝绿之间\n\
                 [00:02.50]A waltz in the rain\n[00:02.50]雨中的华尔兹\n\
                 [00:04.00]The night is young\n[00:04.00]夜色正浓\n\
                 [00:06.00]And so are we\n[00:06.00]我们也是\n",
            )
            .expect("write lyrics sidecar");

            let mut track = make_track(TrackSpec {
                idx: 7,
                title: "Nocturne · 夜曲",
                artist: "Miles Davis / 戴维斯",
                album: "Kind of Blue",
                genre: "Jazz",
                year: 2026,
                format: ("wav", "pcm_s16le"),
                sample_rate: 44_100,
                bit_depth: Some(16),
                bitrate: 1_411,
                duration_ms: 10_000,
                cue: false,
                writable: true,
            });
            track.path = wav.to_string_lossy().into_owned();
            track.track_key = "playground-lyrics".into();
            track.container = "wav".into();
            track.codec = "pcm_s16le".into();
            track.sample_rate = Some(44_100);
            track.channels = Some(2);
            track.duration_ms = 10_000;

            let app = state.read(cx).app().clone();
            let report = app
                .repo()
                .upsert_tracks(std::slice::from_ref(&track))
                .expect("seed lyrics fixture");
            let id = report.track_ids_by_key["playground-lyrics"];
            let worklist = state.read(cx).active_worklist_id().expect("worklist");
            app.add_tracks(&rv_core::WorklistTracksParams {
                worklist_id: worklist,
                track_ids: vec![id],
            })
            .expect("add lyrics fixture to the worklist");

            state.update(cx, |state, cx| {
                state.reload_tracks_sync(cx);
                let row = state.track_by_id(id).cloned();
                let mut snap = state.playback_snapshot().player_state.clone();
                snap.status = PlayerStatus::Playing;
                snap.track_id = Some(id);
                snap.title = "Nocturne · 夜曲".into();
                snap.artist = Some("Miles Davis / 戴维斯".into());
                snap.duration = 10.0;
                snap.current_time = 4.0;
                state.set_playback_preview(snap, row, cx);
            });
            let pane = create_plugin_pane(&state, "tab-lyrics-live".to_owned(), window, cx)
                .downcast::<LiveLyricsView>()
                .expect("registered lyrics pane");
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · Lyrics Viewer Scene".into(),
                    subtitle,
                    body: pane.into(),
                    padded: false,
                })
                .into(),
                None,
            )
        }
        Scene::Dsp => {
            let tab_id = state.update(cx, |state, cx| {
                state
                    .add_canvas_block("dsp.studio", cx)
                    .expect("mount dsp studio block")
            });
            let pane = create_plugin_pane(&state, tab_id, window, cx);
            (
                cx.new(|_| SceneFrame {
                    state,
                    title: "Reelvox · DSP Studio Scene".into(),
                    subtitle,
                    body: pane,
                    padded: false,
                })
                .into(),
                None,
            )
        }
    }
}

struct AnalyzersGrid {
    peak: Entity<PeakMeterView>,
    spec: Entity<SpectrumView>,
    scope: Entity<OscilloscopeView>,
}

impl Render for AnalyzersGrid {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_row()
            .gap(px(1.))
            .child(div().w(px(220.)).h_full().child(self.peak.clone()))
            .child(div().flex_1().h_full().child(self.spec.clone()))
            .child(div().flex_1().h_full().child(self.scope.clone()))
    }
}

struct RootViewHost {
    view: AnyView,
    shell_chat: Option<(Entity<AppRootView>, String)>,
    track_ids: Vec<i64>,
}

impl Render for RootViewHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((root, tab_id)) = &self.shell_chat
            && let Some(chat_pane) = root
                .read(cx)
                .mounted_view_for_test(tab_id)
                .and_then(|pane| pane.downcast::<ChatView>().ok())
        {
            self.shell_chat = None;
            let track_ids = self.track_ids.clone();
            window.defer(cx, move |_, cx| {
                populate_chat_fixture(&chat_pane, &track_ids, cx);
            });
        }
        div().size_full().child(self.view.clone())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run_headless_snap(
    cli: &CliArgs,
    snap_path: &Path,
    app: Arc<AppService>,
    rt_handle: tokio::runtime::Handle,
    track_ids: Vec<i64>,
    provider_id: i64,
    started: Instant,
) {
    let mut cx = gpui_kit::HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(ReelvoxAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    let state = cx.update(|cx| {
        rv_components::init(cx);
        rv_ui::init_devtools(cx);
        let state = build_workbench_state(app, rt_handle, cli, &track_ids, provider_id, false, cx);
        let is_dark = matches!(cli.theme, ThemePreference::Dark);
        let font_size = state.read(cx).ui_font_size();
        theme::apply_theme_to_gpui(
            cli.color_theme,
            cli.theme,
            cli.locale,
            is_dark,
            font_size,
            cx,
        );
        state
    });
    let handle: gpui_kit::AnyWindowHandle = cx
        .open_window(size(px(cli.size.0), px(cli.size.1)), |window, cx| {
            let (scene_view, shell_chat) =
                mount_scene_root(cli, state, &track_ids, provider_id, window, cx);
            let host = cx.new(|_| RootViewHost {
                view: scene_view,
                shell_chat,
                track_ids: track_ids.clone(),
            });
            cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
        })
        .expect("open offscreen playground window")
        .into();

    // Settings hydration and the spectrogram's background texture build both depend on external
    // Tokio workers, so those scenes need wall time while GPUI polls on its virtual clock.
    let hydrated_scene = matches!(cli.scene, Scene::Settings | Scene::Spectrogram);
    for _ in 0..if hydrated_scene { 30 } else { 3 } {
        if hydrated_scene {
            std::thread::sleep(Duration::from_millis(16));
            cx.advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
        }
        cx.update_window(handle, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .expect("draw offscreen playground frame");
    }

    if !hydrated_scene {
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update_window(handle, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .expect("draw hydrated offscreen playground frame");
        }
    }

    maybe_write_tree(cli, &mut cx, handle);
    maybe_write_css(cli, &mut cx, handle);

    if let Some(parent) = snap_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).expect("create parent directory for --snap");
    }
    let image = cx
        .capture_screenshot(handle)
        .expect("capture offscreen screenshot");
    let (w, h) = image.dimensions();
    image.save(snap_path).expect("write --snap PNG");
    println!(
        "playground: captured {} ({}x{} px, scene={}, theme={:?}, locale={}) in {:.0}ms",
        snap_path.display(),
        w,
        h,
        cli.scene.as_str(),
        cli.theme,
        cli.locale.code(),
        started.elapsed().as_secs_f64() * 1000.0
    );
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run_headless_snap(
    _cli: &CliArgs,
    _snap_path: &Path,
    _app: Arc<AppService>,
    _rt_handle: tokio::runtime::Handle,
    _track_ids: Vec<i64>,
    _provider_id: i64,
    _started: Instant,
) {
    fatal("--snap offscreen rendering is only supported on macOS (Metal) and Linux (WGPU)");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn maybe_write_tree(
    cli: &CliArgs,
    cx: &mut gpui_kit::HeadlessAppContext,
    handle: gpui_kit::AnyWindowHandle,
) {
    let Some(target) = &cli.tree else {
        return;
    };
    let json = cx
        .update_window(handle, |_, window, _| {
            rv_ui::ui_tree_audit::dump_ui_tree_json(window)
        })
        .expect("dump UI tree JSON");
    if let Some(path) = target {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).expect("create parent directory for --tree");
        }
        std::fs::write(path, json).expect("write --tree JSON");
    } else {
        println!("{json}");
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn maybe_write_css(
    cli: &CliArgs,
    cx: &mut gpui_kit::HeadlessAppContext,
    handle: gpui_kit::AnyWindowHandle,
) {
    let Some(path) = &cli.css else {
        return;
    };
    let json = cx
        .update_window(handle, |_, window, _| {
            rv_ui::ui_tree_audit::dump_css_audit_json(window)
        })
        .expect("dump CSS audit JSON");
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).expect("create parent directory for --css");
    }
    std::fs::write(path, json).expect("write --css JSON");
}

fn main() {
    tracing_subscriber::fmt::try_init().ok();
    let started = Instant::now();
    let cli = CliArgs::parse();

    let temp = std::env::temp_dir().join(format!("rv-ui-playground-{}", std::process::id()));
    std::fs::create_dir_all(&temp).expect("create playground temp dir");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let rt_handle = runtime.handle().clone();
    let app = Arc::new(
        AppService::open(AppServiceConfig::in_memory_for_testing(&temp))
            .expect("open in-memory AppService"),
    );
    let (track_ids, provider_id) = seed_app_fixtures(&app);

    if let Some(snap_path) = cli.snap.clone() {
        run_headless_snap(
            &cli,
            &snap_path,
            app,
            rt_handle,
            track_ids,
            provider_id,
            started,
        );
        let _ = std::fs::remove_dir_all(&temp);
        return;
    }

    let desktop = gpui_kit::application().with_assets(ReelvoxAssets);
    desktop.run(move |cx| {
        rv_components::init(cx);
        rv_ui::init_devtools(cx);
        let state = build_workbench_state(
            Arc::clone(&app),
            rt_handle.clone(),
            &cli,
            &track_ids,
            provider_id,
            true,
            cx,
        );
        let is_dark = matches!(cli.theme, ThemePreference::Dark);
        let font_size = state.read(cx).ui_font_size();
        theme::apply_theme_to_gpui(
            cli.color_theme,
            cli.theme,
            cli.locale,
            is_dark,
            font_size,
            cx,
        );
        state.update(cx, |workbench, cx| {
            rv_ui::menu::sync_app_menus(workbench, cx);
        });
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(cli.size.0), px(cli.size.1)),
                })),
                ..WindowOptions::default()
            },
            cx,
            move |window, cx| {
                let (scene_view, shell_chat) =
                    mount_scene_root(&cli, state.clone(), &track_ids, provider_id, window, cx);
                cx.new(|_| RootViewHost {
                    view: scene_view,
                    shell_chat,
                    track_ids: track_ids.clone(),
                })
            },
        )
        .detach_and_log_err(cx);

        let temp_cleanup = temp.clone();
        let app_cleanup = Arc::clone(&app);
        let rt_cleanup = rt_handle.clone();
        cx.on_app_quit(move |_| {
            rt_cleanup.block_on(app_cleanup.dispose());
            let _ = std::fs::remove_dir_all(&temp_cleanup);
            async {}
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tab_flag_accepts_all_tabs_and_rejects_unknown_names() {
        for (name, expected) in [
            ("appearance", SettingsTab::Appearance),
            ("playback-control", SettingsTab::PlaybackControl),
            ("decoding", SettingsTab::Decoding),
            ("output-device", SettingsTab::OutputDevice),
            ("proxy", SettingsTab::Proxy),
            ("about", SettingsTab::About),
            (
                "presets",
                SettingsTab::Plugin {
                    plugin: "library",
                    page: "presets",
                },
            ),
            (
                "lyrics",
                SettingsTab::Plugin {
                    plugin: "lyrics",
                    page: "general",
                },
            ),
            (
                "transcode",
                SettingsTab::Plugin {
                    plugin: "transcode",
                    page: "presets",
                },
            ),
            (
                "providers",
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "providers",
                },
            ),
            (
                "skills",
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "skills",
                },
            ),
            (
                "mcp",
                SettingsTab::Plugin {
                    plugin: "chat",
                    page: "mcp",
                },
            ),
        ] {
            assert_eq!(parse_settings_tab(name).unwrap(), expected);
        }
        assert!(parse_settings_tab("unknown").is_err());
    }

    #[test]
    fn color_theme_flag_accepts_all_ten_themes_and_rejects_unknown_names() {
        for id in ColorThemeId::ALL {
            assert_eq!(parse_color_theme(id.as_str()).unwrap(), id);
        }
        assert!(parse_color_theme("unknown-theme").is_err());
    }

    #[test]
    fn font_size_flag_accepts_all_four_sizes_and_rejects_unknown_names() {
        for size in UiFontSize::ALL {
            assert_eq!(parse_font_size(size.as_str()).unwrap(), size);
        }
        assert!(parse_font_size("huge").is_err());
    }
}
