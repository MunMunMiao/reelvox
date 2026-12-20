//! Localized settings search index, pruned dynamically by `AppCapabilities`.

use crate::state::SettingsTab;
use rv_core::{AppCapabilities, ColorThemeId};
use rv_i18n::{color_theme_label, t};
use rv_plugin_api::SettingsSearchContribution;

/// Where a search hit should land after the tab switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SearchTarget {
    /// A static row on the section page.
    Item,
    /// Reveal a contributed item in its owning page.
    Plugin {
        plugin: &'static str,
        page: &'static str,
        item_id: String,
    },
}

/// One searchable settings row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SettingsSearchEntry {
    /// Stable result id (`settings-search-result-{id}`).
    pub id: String,
    /// Tab the hit opens.
    pub section: SettingsTab,
    /// Row id scrolled into view and highlighted.
    pub item_id: String,
    /// Primary label, also the breadcrumb leaf.
    pub title: String,
    /// Secondary haystack text (section/group context).
    pub subtitle: String,
    /// Extra English and endonym keywords.
    pub keywords: Vec<String>,
    /// Selection side effect for dynamic rows.
    pub target: SearchTarget,
}

fn entry(
    id: &str,
    section: SettingsTab,
    item_id: &str,
    title: String,
    subtitle: String,
    keywords: &[&str],
) -> SettingsSearchEntry {
    SettingsSearchEntry {
        id: id.to_owned(),
        section,
        item_id: item_id.to_owned(),
        title,
        subtitle,
        keywords: keywords.iter().map(|word| (*word).to_owned()).collect(),
        target: SearchTarget::Item,
    }
}

/// Built-in entries for the active locale, pruned by runtime `AppCapabilities`.
pub(super) fn builtin_settings_search_entries(
    locale: rv_core::Locale,
    caps: &AppCapabilities,
) -> Vec<SettingsSearchEntry> {
    let text = |key: &str| t(locale, key).to_owned();
    let appearance_sec = text("settings.nav.appearance");
    let playback_sec = text("settings.nav.playbackControl");
    let decoding_sec = text("settings.nav.decoding");
    let output_sec = text("settings.nav.outputDevices");
    let proxy_sec = text("settings.nav.proxy");
    let about_sec = text("settings.nav.about");

    let mut entries = vec![
        entry(
            "appearance",
            SettingsTab::Appearance,
            "appearance",
            appearance_sec.clone(),
            text("settings.group.system"),
            &[
                "appearance",
                "theme",
                "color",
                "dark",
                "light",
                "system",
                "language",
            ],
        ),
        entry(
            "language",
            SettingsTab::Appearance,
            "language",
            text("settings.general.language"),
            appearance_sec.clone(),
            &[
                "locale",
                "language",
                "english",
                "chinese",
                "中文",
                "繁體",
                "日本語",
                "japanese",
                "한국어",
                "korean",
                "العربية",
                "arabic",
                "español",
                "spanish",
                "français",
                "french",
                "русский",
                "russian",
            ],
        ),
        entry(
            "theme",
            SettingsTab::Appearance,
            "theme",
            text("settings.general.appearance"),
            appearance_sec.clone(),
            &["theme", "appearance", "dark", "light", "system"],
        ),
        entry(
            "font-size",
            SettingsTab::Appearance,
            "font-size",
            text("settings.appearance.fontSize"),
            appearance_sec.clone(),
            &[
                "font-size",
                "font size",
                "compact",
                "default",
                "large",
                "extra large",
                "extra-large",
                "typography",
            ],
        ),
        entry(
            "color-themes",
            SettingsTab::Appearance,
            "color-themes",
            text("settings.appearance.themesGroup"),
            appearance_sec.clone(),
            &["color themes", "palette", "themes", "archival"],
        ),
        entry(
            "playback",
            SettingsTab::PlaybackControl,
            "playback",
            playback_sec.clone(),
            text("settings.group.system"),
            &[
                "playback",
                "seamless",
                "gapless",
                "crossfade",
                "automix",
                "cache",
            ],
        ),
        entry(
            "pause-on-disconnect",
            SettingsTab::PlaybackControl,
            "pause-on-disconnect",
            text("settings.playback.pauseOnDisconnect"),
            playback_sec.clone(),
            &["disconnect", "unplug", "pause", "dac", "headphones"],
        ),
        entry(
            "seamless",
            SettingsTab::PlaybackControl,
            "seamless",
            text("settings.seamless.title"),
            playback_sec.clone(),
            &[
                "seamless",
                "gapless",
                "crossfade",
                "automix",
                "transition",
                "silence",
            ],
        ),
        entry(
            "cache",
            SettingsTab::PlaybackControl,
            "cache",
            text("settings.playback.cache"),
            playback_sec.clone(),
            &["cache", "cover cache", "limit", "clear"],
        ),
        entry(
            "decoders",
            SettingsTab::Decoding,
            "decoders",
            decoding_sec.clone(),
            text("settings.group.system"),
            &[
                "decoder",
                "symphonia",
                "ffmpeg",
                "sidecar",
                "fallback",
                "flac",
                "wav",
                "lossless",
                "lossy",
                "dsd",
                "dsf",
                "dff",
                "wavpack",
                "sacd",
            ],
        ),
        entry(
            "sacd-area-preference",
            SettingsTab::Decoding,
            "sacd-area-preference",
            text("settings.general.sacdArea"),
            decoding_sec.clone(),
            &[
                "sacd",
                "iso",
                "dsd",
                "area",
                "stereo",
                "multichannel",
                "5.1",
            ],
        ),
        entry(
            "auto-hdcd",
            SettingsTab::Decoding,
            "auto-hdcd",
            text("settings.decoding.autoHdcd"),
            decoding_sec.clone(),
            &["hdcd", "20-bit", "cd", "mastering"],
        ),
        entry(
            "auto-deemphasis",
            SettingsTab::Decoding,
            "auto-deemphasis",
            text("settings.decoding.autoDeemphasis"),
            decoding_sec,
            &["deemphasis", "de-emphasis", "pre-emphasis", "cd"],
        ),
        entry(
            "output-device",
            SettingsTab::OutputDevice,
            "output-device",
            text("settings.playback.outputDevice"),
            output_sec.clone(),
            &["output", "device", "dac", "speaker", "headphones", "audio"],
        ),
        entry(
            "output-access-mode",
            SettingsTab::OutputDevice,
            "output-access-mode",
            text("settings.playback.outputAccessMode"),
            output_sec.clone(),
            &["exclusive", "bit-perfect", "bit perfect", "shared"],
        ),
        entry(
            "buffer-duration",
            SettingsTab::OutputDevice,
            "buffer-duration",
            text("settings.output.bufferDuration"),
            output_sec.clone(),
            &["buffer", "latency", "hardware"],
        ),
        entry(
            "release-policy",
            SettingsTab::OutputDevice,
            "release-policy",
            text("settings.output.releasePolicy"),
            output_sec.clone(),
            &["release", "exclusive", "pause"],
        ),
        entry(
            "dac-switch-delay",
            SettingsTab::OutputDevice,
            "dac-switch-delay",
            text("settings.playback.dacSwitchDelay"),
            output_sec.clone(),
            &["dac", "switch", "delay", "silence", "relay", "rate"],
        ),
        entry(
            "max-sample-rate",
            SettingsTab::OutputDevice,
            "max-sample-rate",
            text("settings.output.maxSampleRate"),
            output_sec.clone(),
            &["sample rate", "spdif", "khz", "limit"],
        ),
        entry(
            "max-bit-depth",
            SettingsTab::OutputDevice,
            "max-bit-depth",
            text("settings.output.maxBitDepth"),
            output_sec.clone(),
            &["bit depth", "16-bit", "24-bit", "32-bit"],
        ),
        entry(
            "volume-mode",
            SettingsTab::OutputDevice,
            "volume-mode",
            text("settings.output.volumeMode"),
            output_sec.clone(),
            &["volume", "hardware volume", "0 dbfs", "software"],
        ),
        entry(
            "dsd-transport-mode",
            SettingsTab::OutputDevice,
            "dsd-transport-mode",
            text("settings.playback.dsdTransportMode"),
            output_sec.clone(),
            if caps.audio_output.supports_native_dsd_platform {
                &["dsd", "dop", "native", "sacd", "dsf", "dff", "pcm"]
            } else {
                &["dsd", "dop", "sacd", "dsf", "dff", "pcm"]
            },
        ),
        entry(
            "dsd-pcm-gain",
            SettingsTab::OutputDevice,
            "dsd-pcm-gain",
            text("settings.output.dsdPcmGain"),
            output_sec.clone(),
            &["dsd", "gain", "6db", "pcm"],
        ),
        entry(
            "mqa-passthrough",
            SettingsTab::OutputDevice,
            "mqa-passthrough",
            text("settings.playback.mqaPassthrough"),
            output_sec.clone(),
            &["mqa", "passthrough", "unfold"],
        ),
        entry(
            "multichannel-policy",
            SettingsTab::OutputDevice,
            "multichannel-policy",
            text("settings.playback.multichannelPolicy"),
            output_sec.clone(),
            &[
                "multichannel",
                "surround",
                "5.1",
                "downmix",
                "stereo",
                "passthrough",
            ],
        ),
        entry(
            "dither",
            SettingsTab::OutputDevice,
            "dither",
            text("settings.playback.dither"),
            output_sec.clone(),
            &["dither", "tpdf", "shibata", "quantization", "noise shaping"],
        ),
        entry(
            "proxy",
            SettingsTab::Proxy,
            "proxy",
            proxy_sec.clone(),
            text("settings.group.system"),
            &["proxy", "network", "http", "https", "socks5", "bypass"],
        ),
        entry(
            "proxy-mode",
            SettingsTab::Proxy,
            "proxy-mode",
            text("settings.proxy.mode"),
            proxy_sec,
            &["proxy", "direct", "system", "custom", "socks5"],
        ),
        entry(
            "about",
            SettingsTab::About,
            "about",
            about_sec.clone(),
            text("settings.group.system"),
            &["diagnostics", "versions", "logs", "about"],
        ),
        entry(
            "versions",
            SettingsTab::About,
            "versions",
            text("settings.about.components"),
            about_sec.clone(),
            &["version", "ffmpeg", "sqlite", "taglib"],
        ),
        entry(
            "log-level",
            SettingsTab::About,
            "log-level",
            text("settings.about.diagnostics.logLevel"),
            about_sec.clone(),
            &["log", "debug", "info"],
        ),
        entry(
            "diagnostics",
            SettingsTab::About,
            "diagnostics",
            text("settings.about.diagnostics.title"),
            about_sec.clone(),
            &["export", "zip", "logs", "privacy"],
        ),
        entry(
            "data-folder",
            SettingsTab::About,
            "data-folder",
            text("settings.about.dataDirLabel"),
            about_sec.clone(),
            &[
                "data folder",
                "paths",
                "folders",
                "directory",
                "clipboard",
                "copy",
            ],
        ),
        entry(
            "shortcuts",
            SettingsTab::About,
            "shortcuts",
            text("settings.about.shortcutsTitle"),
            about_sec.clone(),
            &["shortcuts", "keyboard", "hotkeys", "keybindings"],
        ),
        entry(
            "licences",
            SettingsTab::About,
            "licences",
            text("settings.about.legal.title"),
            about_sec,
            &[
                "license",
                "open source",
                "MIT",
                "MPL",
                "LGPL",
                "utfcpp",
                "opus",
                "lame",
            ],
        ),
    ];

    if caps.audio_output.supports_wasapi_transport_choice {
        entries.push(entry(
            "wasapi-transport",
            SettingsTab::OutputDevice,
            "wasapi-transport",
            text("settings.output.wasapiTransport"),
            output_sec,
            &["wasapi", "event", "push", "exclusive"],
        ));
    }

    if let Some(font) = entries.iter_mut().find(|entry| entry.id == "font-size") {
        for key in [
            "settings.appearance.fontSize.compact",
            "settings.appearance.fontSize.default",
            "settings.appearance.fontSize.large",
            "settings.appearance.fontSize.extraLarge",
        ] {
            let localized = text(key);
            let english = t(rv_core::Locale::EnUs, key).to_owned();
            if !font
                .keywords
                .iter()
                .any(|word| word.eq_ignore_ascii_case(&localized))
            {
                font.keywords.push(localized);
            }
            if !font
                .keywords
                .iter()
                .any(|word| word.eq_ignore_ascii_case(&english))
            {
                font.keywords.push(english);
            }
        }
    }

    for id in ColorThemeId::ALL {
        let key = id.as_str();
        let localized_name = color_theme_label(locale, id).to_owned();
        let english_name = color_theme_label(rv_core::Locale::EnUs, id);
        entries.push(entry(
            &format!("color-theme-{key}"),
            SettingsTab::Appearance,
            &format!("color-theme-{key}"),
            localized_name,
            appearance_sec.clone(),
            &[key, english_name, "theme", "color"],
        ));
    }
    entries
}

pub(super) fn plugin_search_entry(
    plugin: &'static str,
    entry: SettingsSearchContribution,
) -> SettingsSearchEntry {
    let SettingsSearchContribution {
        page_id: page,
        item_id,
        title,
        subtitle,
        keywords,
    } = entry;
    SettingsSearchEntry {
        id: format!("{plugin}-{page}-{item_id}"),
        section: SettingsTab::Plugin { plugin, page },
        target: SearchTarget::Plugin {
            plugin,
            page,
            item_id: item_id.clone(),
        },
        item_id,
        title,
        subtitle: subtitle.unwrap_or_default(),
        keywords,
    }
}

/// Substring filter. An empty query yields no rows.
pub(super) fn filter_settings_search_entries(
    query: &str,
    locale: rv_core::Locale,
    caps: &AppCapabilities,
    dynamic_entries: &[SettingsSearchEntry],
) -> Vec<SettingsSearchEntry> {
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    builtin_settings_search_entries(locale, caps)
        .into_iter()
        .chain(dynamic_entries.iter().cloned())
        .filter(|item| {
            let mut haystack = String::new();
            haystack.push_str(&item.title);
            haystack.push(' ');
            haystack.push_str(&item.subtitle);
            for keyword in &item.keywords {
                haystack.push(' ');
                haystack.push_str(keyword);
            }
            haystack.to_lowercase().contains(&normalized)
        })
        .collect()
}
