//! Localized settings search index.
//!
//! Index the shell preferences alongside entries supplied by plugins.

use crate::state::SettingsTab;
use rv_core::{ColorThemeId, LibraryRootRow};
use rv_i18n::t;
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
    /// Highlight a managed library root path.
    Root(String),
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
    /// Secondary haystack text.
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

/// Built-in entries for the active locale, including the rows the GPUI shell adds.
pub(super) fn builtin_settings_search_entries(locale: rv_core::Locale) -> Vec<SettingsSearchEntry> {
    let text = |key: &str| t(locale, key).to_owned();
    let mut entries = vec![
        entry(
            "general",
            SettingsTab::General,
            "general",
            text("settings.section.general"),
            text("settings.general.description"),
            &["language", "restore workspace"],
        ),
        entry(
            "appearance",
            SettingsTab::Appearance,
            "appearance",
            text("settings.section.appearance"),
            text("settings.appearance.description"),
            &["appearance", "theme", "color", "dark", "light", "system"],
        ),
        entry(
            "theme",
            SettingsTab::Appearance,
            "theme",
            text("settings.general.appearance"),
            text("settings.general.appearanceHint"),
            &["theme", "appearance", "dark", "light", "system"],
        ),
        entry(
            "font-size",
            SettingsTab::Appearance,
            "font-size",
            text("settings.appearance.fontSize"),
            text("settings.appearance.fontSizeHint"),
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
            text("settings.appearance.themesHint"),
            &["color themes", "palette", "themes"],
        ),
        entry(
            "language",
            SettingsTab::General,
            "language",
            text("settings.general.language"),
            text("settings.general.languageHint"),
            &[
                "locale",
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
            "restore",
            SettingsTab::General,
            "restore",
            text("settings.general.restore"),
            text("settings.general.restoreHint"),
            &["startup"],
        ),
        entry(
            "columns",
            SettingsTab::General,
            "columns",
            text("library.columns.label"),
            text("library.columns.autoSizeColumns"),
            &["columns", "library", "visible"],
        ),
        entry(
            "roots",
            SettingsTab::General,
            "roots",
            t(locale, "settings.general.libraryRoots").to_owned(),
            text("library.import.addFolder"),
            &["library", "roots", "folders"],
        ),
        entry(
            "playback",
            SettingsTab::Playback,
            "playback",
            text("settings.section.playback"),
            text("settings.playback.description"),
            &["mode", "volume", "cache"],
        ),
        entry(
            "playback-mode",
            SettingsTab::Playback,
            "playback-mode",
            text("settings.playback.mode"),
            text("settings.playback.modeHint"),
            &["mode", "order", "repeat", "shuffle"],
        ),
        entry(
            "volume",
            SettingsTab::Playback,
            "volume",
            text("settings.playback.volume"),
            text("settings.playback.volumeHint"),
            &["volume", "gain", "loudness"],
        ),
        entry(
            "transcode",
            SettingsTab::Playback,
            "transcode",
            text("settings.playback.transcode"),
            text("settings.playback.transcodeHint"),
            &["fallback", "ffmpeg"],
        ),
        entry(
            "cache",
            SettingsTab::Playback,
            "cache",
            text("settings.playback.cache"),
            text("settings.playback.cacheHint"),
            &["limit", "clear"],
        ),
        entry(
            "about",
            SettingsTab::About,
            "about",
            text("settings.section.about"),
            text("settings.about.description"),
            &["diagnostics", "versions", "logs"],
        ),
        entry(
            "versions",
            SettingsTab::About,
            "versions",
            text("settings.about.components"),
            text("settings.about.version"),
            &["version", "ffmpeg", "sqlite", "taglib"],
        ),
        entry(
            "log-level",
            SettingsTab::About,
            "log-level",
            text("settings.about.diagnostics.logLevel"),
            text("settings.about.diagnostics.logLevelHint"),
            &["log", "debug", "info"],
        ),
        entry(
            "diagnostics",
            SettingsTab::About,
            "diagnostics",
            text("settings.about.diagnostics.title"),
            text("settings.about.diagnostics.privacy"),
            &["export", "zip", "logs", "privacy"],
        ),
        entry(
            "data-folder",
            SettingsTab::About,
            "data-folder",
            text("settings.about.openDataFolder"),
            text("settings.about.diagnostics.dirLabel"),
            &["paths", "folders", "directory", "clipboard", "copy"],
        ),
        entry(
            "licences",
            SettingsTab::About,
            "licences",
            text("settings.about.legal.title"),
            text("settings.about.legal.own"),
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
        let name_key = format!("settings.theme.{key}.name");
        let desc_key = format!("settings.theme.{key}.desc");
        let english_name = t(rv_core::Locale::EnUs, &name_key);
        entries.push(entry(
            &format!("color-theme-{key}"),
            SettingsTab::Appearance,
            &format!("color-theme-{key}"),
            text(&name_key),
            text(&desc_key),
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

pub(super) fn root_search_entries(
    locale: rv_core::Locale,
    roots: &[LibraryRootRow],
) -> Vec<SettingsSearchEntry> {
    let mut entries = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        entries.push(SettingsSearchEntry {
            id: format!("root-{index}"),
            section: SettingsTab::General,
            item_id: format!("root-{index}"),
            title: root.path.clone(),
            subtitle: t(locale, "settings.general.libraryRootKeyword").to_owned(),
            keywords: vec!["root".to_owned(), "library".to_owned()],
            target: SearchTarget::Root(root.path.clone()),
        });
    }
    entries
}

/// Substring filter. An empty query yields no rows, matching the TypeScript index.
pub(super) fn filter_settings_search_entries(
    query: &str,
    locale: rv_core::Locale,
    dynamic_entries: &[SettingsSearchEntry],
) -> Vec<SettingsSearchEntry> {
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        return Vec::new();
    }
    builtin_settings_search_entries(locale)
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
