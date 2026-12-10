//! Message catalogs and native OS menu strings.

#![forbid(unsafe_code)]

mod menu_copy;
mod menu_template;
#[cfg(test)]
mod placeholders;

pub use menu_copy::{ColumnLabels, MenuCopy, column_label, menu_copy};
pub use menu_template::{
    ApplicationMenuState, MenuRole, MenuTemplateEntry, build_application_menu_template,
};
pub use rv_core::{
    ColumnId, LOCALE_DISPLAY_NAMES, Locale, MenuAction, SUPPORTED_LOCALES, ThemePreference,
    is_rtl_locale,
};

use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

const EN_US_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/en-US.json"));
const ZH_HANS_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hans.json"));
const ZH_HANT_HK_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hant-HK.json"));
const ZH_HANT_TW_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/zh-Hant-TW.json"));
const JA_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/ja.json"));
const KO_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/ko.json"));
const AR_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/ar.json"));
const ES_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/es.json"));
const FR_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/fr.json"));
const RU_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/messages/ru.json"));

fn locale_json(locale: Locale) -> &'static str {
    match locale {
        Locale::EnUs => EN_US_JSON,
        Locale::ZhHans => ZH_HANS_JSON,
        Locale::ZhHantHk => ZH_HANT_HK_JSON,
        Locale::ZhHantTw => ZH_HANT_TW_JSON,
        Locale::Ja => JA_JSON,
        Locale::Ko => KO_JSON,
        Locale::Ar => AR_JSON,
        Locale::Es => ES_JSON,
        Locale::Fr => FR_JSON,
        Locale::Ru => RU_JSON,
    }
}

fn parse_catalog(json: &str) -> HashMap<String, String> {
    let value: Value = serde_json::from_str(json).expect("embedded catalog is valid JSON");
    let object = value.as_object().expect("catalog is an object");
    object
        .iter()
        .filter_map(|(key, item)| {
            if key == "$schema" {
                return None;
            }
            item.as_str().map(|text| (key.clone(), text.to_owned()))
        })
        .collect()
}

fn catalogs() -> &'static HashMap<Locale, HashMap<String, String>> {
    static CATALOGS: LazyLock<HashMap<Locale, HashMap<String, String>>> = LazyLock::new(|| {
        SUPPORTED_LOCALES
            .into_iter()
            .map(|locale| (locale, parse_catalog(locale_json(locale))))
            .collect()
    });
    &CATALOGS
}

/// Exact catalog lookup. Missing keys are `None` so tests can prove every locale is complete.
pub fn lookup_raw(locale: Locale, key: &str) -> Option<&'static str> {
    catalogs().get(&locale)?.get(key).map(String::as_str)
}

/// Translate `key`, falling back to `en-US` and finally returning `key` itself.
pub fn t(locale: Locale, key: &str) -> &str {
    lookup_raw(locale, key)
        .or_else(|| lookup_raw(Locale::EnUs, key))
        .unwrap_or(key)
}

fn substitute(template: &str, args: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        output.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            output.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let name = &after[..end];
        if let Some((_, value)) = args.iter().find(|(candidate, _)| *candidate == name) {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(name);
            output.push('}');
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    output
}

/// Substitute `{name}` placeholders in one pass. Values are inserted as text and are not scanned again.
pub fn t_args(locale: Locale, key: &str, args: &[(&str, &str)]) -> String {
    substitute(t(locale, key), args)
}

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the build script is compiled here only so its helpers are unit-tested; its `main` is unused"
)]
#[path = "../build.rs"]
mod build_script;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_english_key_exists_in_every_locale() {
        let english = catalogs().get(&Locale::EnUs).expect("en-US");
        assert_eq!(english.len(), 1370, "message count");
        for locale in SUPPORTED_LOCALES {
            for key in english.keys() {
                let value =
                    lookup_raw(locale, key).unwrap_or_else(|| panic!("{locale} missing {key}"));
                assert!(!value.is_empty(), "{locale} {key} is empty");
            }
            let foreign = catalogs().get(&locale).expect("locale");
            assert_eq!(foreign.len(), english.len(), "{locale} key count");
        }
    }

    #[test]
    fn placeholders_and_fallback() {
        assert_eq!(
            t_args(
                Locale::EnUs,
                "shell.footer.selectedCount",
                &[("count", "3")]
            ),
            "3 selected"
        );
        assert_eq!(
            t_args(
                Locale::EnUs,
                "properties.batch.previewSummary",
                &[("changed", "{total}"), ("total", "9")]
            ),
            "{total} of 9 tracks will change"
        );
        assert_eq!(
            t_args(
                Locale::EnUs,
                "shell.worklists.dropHint",
                &[("name", "Live")]
            ),
            "Add to Live"
        );
        assert_eq!(
            t_args(Locale::EnUs, "shell.footer.selectedCount", &[]),
            "{count} selected"
        );
        assert_eq!(t(Locale::Ja, "not.a.real.key"), "not.a.real.key");
        assert_eq!(lookup_raw(Locale::Fr, "not.a.real.key"), None);
        assert_eq!(
            t(Locale::Ar, "shell.appName"),
            lookup_raw(Locale::Ar, "shell.appName").unwrap()
        );
    }

    #[test]
    fn locale_names_rtl_and_menu_columns() {
        assert_eq!(LOCALE_DISPLAY_NAMES.len(), 10);
        assert!(is_rtl_locale(Locale::Ar));
        for locale in SUPPORTED_LOCALES {
            if locale != Locale::Ar {
                assert!(!is_rtl_locale(locale));
            }
            let copy = menu_copy(locale);
            assert_eq!(copy.app_name, "Reelvox");
            assert_eq!(t(locale, "shell.appName"), "Reelvox");
            assert_eq!(t(locale, "shell.appTitle"), "Reelvox");
            assert!(!copy.about.is_empty());
            assert!(!copy.settings.is_empty());
            for column in rv_core::ALL_COLUMN_IDS {
                let label = column_label(locale, column);
                assert!(!label.is_empty(), "{locale} {column}");
                assert_eq!(label, copy.column_labels.get(column));
            }
        }
        assert_eq!(menu_copy(Locale::EnUs).about, "About Reelvox");
        assert_eq!(menu_copy(Locale::ZhHans).about, "关于 Reelvox");
        assert_eq!(menu_copy(Locale::Ar).about, "حول Reelvox");
        assert_eq!(menu_copy(Locale::ZhHans).settings, "设置…");
        assert_eq!(
            column_label(Locale::EnUs, ColumnId::AlbumArtist),
            "Album artist"
        );
        assert_eq!(column_label(Locale::EnUs, ColumnId::AddedAt), "Added");
        assert!(!menu_copy(Locale::Ar).file.is_empty());
    }

    #[test]
    fn substitute_keeps_an_unclosed_brace_once() {
        assert_eq!(substitute("foo {bar", &[("bar", "baz")]), "foo {bar");
        assert_eq!(
            substitute("{count} items {unclosed", &[("count", "3")]),
            "3 items {unclosed"
        );
    }

    #[test]
    fn embedded_catalogs_emit_schema_then_areas_in_order() {
        const AREAS: &[&str] = &["shell", "settings"];
        for locale in SUPPORTED_LOCALES {
            let json = locale_json(locale);
            let mut lines = json.lines();
            assert_eq!(lines.next().map(str::trim), Some("{"), "{locale}");
            let schema = lines.next().unwrap_or("").trim_start();
            assert!(
                schema.starts_with("\"$schema\""),
                "{locale} schema line: {schema}"
            );
            let mut seen_host = Vec::new();
            let mut seen_all = Vec::new();
            for line in json.lines() {
                let trimmed = line.trim_start();
                let Some(rest) = trimmed.strip_prefix('"') else {
                    continue;
                };
                let Some((key, _)) = rest.split_once('"') else {
                    continue;
                };
                let Some((area, _)) = key.split_once('.') else {
                    continue;
                };
                if seen_all.last().map(String::as_str) != Some(area) {
                    seen_all.push(area.to_owned());
                }
                if AREAS.contains(&area) && seen_host.last().copied() != Some(area) {
                    seen_host.push(area);
                }
            }
            assert_eq!(seen_host, AREAS, "{locale}");
            assert!(seen_all.len() > AREAS.len(), "{locale} plugin areas");
            assert_eq!(
                &seen_all[..AREAS.len()],
                ["shell", "settings"],
                "{locale} host prefix"
            );
            let plugins = &seen_all[AREAS.len()..];
            assert!(plugins.contains(&"library".to_owned()), "{locale} library");
            assert!(plugins.contains(&"player".to_owned()), "{locale} player");
            let mut sorted_plugins = plugins.to_vec();
            sorted_plugins.sort();
            assert_eq!(
                plugins,
                sorted_plugins.as_slice(),
                "{locale} sorted plugins"
            );
        }
    }

    #[test]
    fn welcome_layout_and_transcode_keys_exist_across_all_locales() {
        const NEW_KEYS: &[&str] = &[
            "shell.welcome.title",
            "shell.welcome.subtitle",
            "shell.welcome.stepIndicator",
            "shell.welcome.step1.label",
            "shell.welcome.step1.title",
            "shell.welcome.step1.desc",
            "shell.welcome.step1.modeLabel",
            "shell.welcome.step1.themeLabel",
            "shell.welcome.step1.localeLabel",
            "shell.welcome.step2.label",
            "shell.welcome.step2.title",
            "shell.welcome.step2.desc",
            "shell.welcome.preset.classic.name",
            "shell.welcome.preset.classic.desc",
            "shell.welcome.preset.pure.name",
            "shell.welcome.preset.pure.desc",
            "shell.welcome.preset.mastering.name",
            "shell.welcome.preset.mastering.desc",
            "shell.welcome.preset.blank.name",
            "shell.welcome.preset.blank.desc",
            "shell.welcome.preset.recommended",
            "shell.welcome.back",
            "shell.welcome.next",
            "shell.welcome.start",
            "shell.welcome.startBlank",
            "shell.welcome.skip",
            "shell.layout.editLayout",
            "shell.layout.finishEditing",
            "shell.layout.finishEditingLabel",
            "shell.layout.addBlock",
            "shell.layout.addBlockEmpty",
            "shell.layout.presets",
            "shell.layout.presetsHint",
            "shell.layout.save",
            "shell.layout.saved",
            "shell.layout.reset",
            "shell.layout.welcomeWalkthrough",
            "shell.layout.transcodePill",
            "shell.layout.transcodePillLabel",
            "shell.layout.resizeMode.label",
            "shell.layout.resizeMode.follow",
            "shell.layout.resizeMode.followDesc",
            "shell.layout.resizeMode.fixedScroll",
            "shell.layout.resizeMode.fixedScrollDesc",
            "shell.layout.emptyTitle",
            "shell.layout.emptyBody",
            "shell.layout.blockDrag",
            "shell.layout.blockRemove",
            "shell.layout.blockResize",
            "shell.layout.blockSpan",
            "shell.layout.mergeHint",
            "shell.layout.group.tabList",
            "shell.layout.group.extract",
            "shell.layout.group.ungroup",
            "shell.layout.group.closeTab",
            "shell.layout.group.closeGroup",
            "shell.layout.saturated",
            "shell.layout.blockedResize",
            "shell.layout.blockedMerge",
            "shell.layout.blockedWelcome",
            "shell.layout.alreadyMounted",
            "shell.layout.locateUnavailable",
            "shell.layout.commandGroup",
            "shell.layout.commandOpenBlock",
            "shell.layout.toolWindow.close",
            "shell.layout.toolWindow.unsavedTitle",
            "shell.layout.toolWindow.unsavedBody",
            "shell.layout.toolWindow.unsavedDiscard",
            "shell.layout.toolWindow.unsavedCancel",
            "transcode.queue.name",
            "transcode.queue.open",
            "transcode.queue.emptyTitle",
            "transcode.queue.emptyBody",
            "transcode.queue.clearFinished",
            "transcode.queue.cancelJob",
            "transcode.queue.status.queued",
            "transcode.queue.status.running",
            "transcode.queue.status.completed",
            "transcode.queue.status.cancelled",
            "transcode.queue.status.failed",
            "transcode.queue.progress",
            "transcode.queue.eta",
            "transcode.queue.etaCalculating",
            "transcode.queue.currentFile",
            "transcode.queue.jobTitle",
            "transcode.queue.jobTitleOne",
            "transcode.queue.errorDetail",
            "transcode.queue.activeCount",
            "transcode.queue.worklistConflict",
            "transcode.dispatch.name",
            "transcode.dispatch.title",
            "transcode.dispatch.subtitle",
            "transcode.dispatch.trackSummary",
            "transcode.dispatch.trackSummaryOne",
            "transcode.dispatch.noTracks",
            "transcode.dispatch.presetLabel",
            "transcode.dispatch.destinationLabel",
            "transcode.dispatch.destinationPlaceholder",
            "transcode.dispatch.chooseFolder",
            "transcode.dispatch.useDefaultFolder",
            "transcode.dispatch.cueNotice",
            "transcode.dispatch.start",
            "transcode.dispatch.cancel",
            "transcode.dispatch.enqueuedToast",
            "transcode.dispatch.enqueuedToastOne",
        ];
        const RETIRED_KEYS: &[&str] = &[
            "shell.titlebar.toggleLeftDock",
            "shell.titlebar.toggleRightDock",
            "shell.titlebar.toggleBottomDock",
        ];
        for locale in SUPPORTED_LOCALES {
            for key in NEW_KEYS {
                let value =
                    lookup_raw(locale, key).unwrap_or_else(|| panic!("{locale} missing {key}"));
                assert!(!value.trim().is_empty(), "{locale} {key} is empty");
                if locale != Locale::EnUs && *key != "shell.layout.blockSpan" {
                    let english = lookup_raw(Locale::EnUs, key).expect("en-US");
                    assert_ne!(
                        value, english,
                        "{locale} {key} must be localized, not English filler"
                    );
                }
            }
            for retired in RETIRED_KEYS {
                assert_eq!(
                    lookup_raw(locale, retired),
                    None,
                    "{locale} still defines retired {retired}"
                );
            }
        }
    }
}
