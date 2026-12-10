use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::Report;
use crate::token::Sources;

const LOCALES: &[&str] = &[
    "en-US",
    "zh-Hans",
    "zh-Hant-HK",
    "zh-Hant-TW",
    "ja",
    "ko",
    "ar",
    "es",
    "fr",
    "ru",
];
const AREAS: &[&str] = &["shell", "settings"];
const SCHEMA: &str = "https://inlang.com/schema/inlang-message-format";

fn duplicate_keys(raw: &str) -> BTreeSet<&str> {
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    // Parts are flat, pretty-printed objects with one key per line; a line scan suffices.
    for line in raw.lines() {
        if let Some(line) = line.trim_start().strip_prefix('"')
            && let Some((key, rest)) = line.split_once('"')
            && rest.trim_start().starts_with(':')
            && !seen.insert(key)
        {
            duplicates.insert(key);
        }
    }
    duplicates
}

fn placeholders(template: &str) -> (BTreeSet<String>, Vec<String>) {
    let mut tokens = BTreeSet::new();
    let mut issues = Vec::new();
    let mut start = None;
    for (character, (byte, ch)) in template.char_indices().enumerate() {
        match ch {
            '{' => {
                if start.is_some() {
                    issues.push(format!("nested `{{` at char {character}"));
                    return (tokens, issues);
                }
                start = Some(byte + 1);
            }
            '}' => {
                let Some(begin) = start.take() else {
                    issues.push(format!("unmatched `}}` at char {character}"));
                    return (tokens, issues);
                };
                let token = &template[begin..byte];
                let mut bytes = token.bytes();
                if bytes
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == b'_')
                    && bytes.all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                {
                    tokens.insert(token.to_owned());
                } else {
                    issues.push(format!("invalid placeholder token `{{{token}}}`"));
                }
            }
            _ => {}
        }
    }
    if start.is_some() {
        issues.push("unclosed `{` in message template".to_owned());
    }
    (tokens, issues)
}

fn read_part(
    root: &Path,
    path: &Path,
    area: &str,
    report: &mut Report,
) -> Option<BTreeMap<String, String>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            report.error(root, path, 1, error.to_string());
            return None;
        }
    };
    for key in duplicate_keys(&raw) {
        report.error(
            root,
            path,
            1,
            format!("duplicate key `{key}` in same part file"),
        );
    }
    let value: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => {
            report.error(root, path, 1, format!("invalid JSON ({error})"));
            return None;
        }
    };
    let Some(object) = value.as_object() else {
        report.error(root, path, 1, "top-level JSON value must be an object");
        return None;
    };
    if let Some(schema) = object.get("$schema")
        && schema.as_str() != Some(SCHEMA)
    {
        report.error(
            root,
            path,
            1,
            format!("unexpected `$schema` value `{schema}`"),
        );
    }
    let prefix = format!("{area}.");
    let mut entries = BTreeMap::new();
    for (key, value) in object {
        if key == "$schema" {
            continue;
        }
        if !key.starts_with(&prefix) {
            report.error(
                root,
                path,
                1,
                format!("key `{key}` must start with `{prefix}`"),
            );
        }
        let Some(text) = value.as_str() else {
            report.error(
                root,
                path,
                1,
                format!("key `{key}` must have a string value"),
            );
            continue;
        };
        entries.insert(key.clone(), text.to_owned());
    }
    Some(entries)
}

pub(crate) fn check(root: &Path, _sources: &Sources, report: &mut Report) {
    let parts = root.join("messages/parts");
    let mut owners = AREAS
        .iter()
        .map(|&area| (area.to_owned(), parts.clone()))
        .collect();
    check_parts(root, &parts, true, &mut owners, report);

    let plugins = root.join("crates/plugins");
    let entries = match fs::read_dir(&plugins) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            report.error(root, &plugins, 1, error.to_string());
            return;
        }
    };
    let mut plugin_parts = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                let messages = entry.path().join("messages");
                if messages.is_dir() {
                    plugin_parts.push(messages);
                }
            }
            Err(error) => report.error(root, &plugins, 1, error.to_string()),
        }
    }
    plugin_parts.sort();
    for directory in plugin_parts {
        check_parts(root, &directory, false, &mut owners, report);
    }
}

fn check_parts(
    root: &Path,
    parts: &Path,
    application: bool,
    owners: &mut BTreeMap<String, PathBuf>,
    report: &mut Report,
) {
    let directory = match fs::read_dir(parts) {
        Ok(directory) => directory,
        Err(error) => {
            report.error(
                root,
                parts,
                1,
                format!("missing/unreadable i18n parts directory: {error}"),
            );
            return;
        }
    };
    let mut actual = BTreeSet::new();
    for entry in directory {
        match entry {
            Ok(entry) if entry.path().is_file() => {
                actual.insert(entry.file_name().to_string_lossy().into_owned());
            }
            Ok(_) => {}
            Err(error) => report.error(root, parts, 1, error.to_string()),
        }
    }
    let mut areas = BTreeSet::new();
    for filename in &actual {
        let area = LOCALES
            .iter()
            .find_map(|locale| filename.strip_suffix(&format!(".{locale}.json")));
        let message = match area {
            Some(area)
                if !area.is_empty()
                    && !area.contains('.')
                    && (!application || AREAS.contains(&area)) =>
            {
                areas.insert(area);
                continue;
            }
            Some(area) => format!("unknown area `{area}`"),
            None => "unknown locale suffix".to_owned(),
        };
        report.error(root, &parts.join(filename), 1, message);
    }
    if application {
        areas.extend(AREAS.iter().copied());
    }
    for area in areas {
        if !application {
            if let Some(other) = owners.get(area) {
                report.error(
                    root,
                    parts,
                    1,
                    format!(
                        "duplicate area `{area}` also defined in {}",
                        other.strip_prefix(root).unwrap_or(other).display()
                    ),
                );
                continue;
            }
            owners.insert(area.to_owned(), parts.to_owned());
        }
        let mut catalogs = BTreeMap::new();
        for locale in LOCALES {
            let filename = format!("{area}.{locale}.json");
            let path = parts.join(&filename);
            if !actual.contains(&filename) {
                report.error(root, &path, 1, "missing required catalog part file");
            } else if let Some(entries) = read_part(root, &path, area, report) {
                catalogs.insert(*locale, entries);
            }
        }
        let Some(base) = catalogs.get("en-US") else {
            continue;
        };
        let mut base_tokens = BTreeMap::new();
        for (key, template) in base {
            let (tokens, issues) = placeholders(template);
            for issue in issues {
                report.error(
                    root,
                    &parts.join(format!("{area}.en-US.json")),
                    1,
                    format!("`{key}`: {issue}"),
                );
            }
            base_tokens.insert(key, tokens);
        }
        for locale in &LOCALES[1..] {
            let Some(entries) = catalogs.get(locale) else {
                continue;
            };
            let path = parts.join(format!("{area}.{locale}.json"));
            for key in base.keys().filter(|key| !entries.contains_key(*key)) {
                report.error(
                    root,
                    &path,
                    1,
                    format!("missing key `{key}` (present in en-US)"),
                );
            }
            for (key, template) in entries {
                if !base.contains_key(key) {
                    report.error(
                        root,
                        &path,
                        1,
                        format!("extra key `{key}` (absent from en-US)"),
                    );
                }
                let (tokens, issues) = placeholders(template);
                if issues.is_empty()
                    && let Some(expected) = base_tokens.get(key)
                    && &tokens != expected
                {
                    report.error(root, &path, 1, format!("`{key}`: placeholder mismatch — expected {expected:?}, found {tokens:?}"));
                }
                for issue in issues {
                    report.error(root, &path, 1, format!("`{key}`: {issue}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "rv-i18n-guardrails-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).expect("unique fixture directory");
            fs::create_dir_all(root.join("messages/parts")).expect("catalog directory");
            let fixture = Self(root);
            for area in AREAS {
                for locale in LOCALES {
                    fixture.write(&format!("{area}.{locale}.json"), &serde_json::to_string_pretty(
                        &serde_json::json!({"$schema": SCHEMA, (format!("{area}.greeting")): "Hello {name}"})
                    ).expect("fixture JSON"));
                }
            }
            fixture
        }

        fn write(&self, filename: &str, text: &str) {
            fs::write(self.0.join("messages/parts").join(filename), text).expect("write catalog");
        }

        fn write_plugin(&self, plugin: &str, filename: &str, text: &str) {
            let dir = self.0.join("crates/plugins").join(plugin).join("messages");
            fs::create_dir_all(&dir).expect("plugin messages directory");
            fs::write(dir.join(filename), text).expect("write plugin catalog");
        }

        fn seed_plugin_area(&self, plugin: &str, area: &str) {
            let body = serde_json::to_string_pretty(
                &serde_json::json!({"$schema": SCHEMA, (format!("{area}.greeting")): "Hello {name}"}),
            )
            .expect("plugin fixture JSON");
            for locale in LOCALES {
                self.write_plugin(plugin, &format!("{area}.{locale}.json"), &body);
            }
        }

        fn errors(&self) -> Vec<String> {
            let sources = Sources::read(&self.0, &BTreeSet::new());
            let mut report = Report::default();
            check(&self.0, &sources, &mut report);
            report.errors
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).expect("remove fixture");
        }
    }

    #[test]
    fn original_key_and_placeholder_mutations() {
        let fixture = Fixture::new();
        assert!(fixture.errors().is_empty());
        fixture.write("shell.ru.json", "{}");
        for area in AREAS {
            fixture.write(
                &format!("{area}.ar.json"),
                &serde_json::json!({
                    "$schema": SCHEMA, (format!("{area}.greeting")): "مرحبا {wrong}"
                })
                .to_string(),
            );
        }
        let errors = fixture.errors();
        assert!(
            errors
                .iter()
                .any(|e| e.contains("missing key `shell.greeting`")),
            "{errors:?}"
        );
        for area in AREAS {
            assert!(
                errors.iter().any(|e| e.contains(&format!("{area}.ar.json"))
                    && e.contains("placeholder mismatch")),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn unknown_area_and_stray_locale() {
        let fixture = Fixture::new();
        fixture.write("unknown.en-US.json", "{}");
        fixture.write("library.en-US.json", "{}");
        fixture.write("player.en-US.json", "{}");
        fixture.write("shell.it.json", "{}");
        fixture.write("stray.txt", "stray");
        let errors = fixture.errors();
        for message in [
            "unknown area `unknown`",
            "unknown area `library`",
            "unknown area `player`",
            "shell.it.json:1: unknown locale suffix",
            "stray.txt:1: unknown locale suffix",
        ] {
            assert!(errors.iter().any(|e| e.contains(message)), "{errors:?}");
        }
    }

    #[test]
    fn plugin_message_areas_are_checked() {
        let fixture = Fixture::new();
        fixture.seed_plugin_area("library", "library");
        fixture.seed_plugin_area("player", "player");
        assert!(fixture.errors().is_empty(), "{:?}", fixture.errors());

        let plugin = fixture.0.join("crates/plugins/demo/messages");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(
            plugin.join("demo.en-US.json"),
            r#"{"demo.greeting": "Hello {name}"}"#,
        )
        .unwrap();
        let errors = fixture.errors();
        assert!(
            errors
                .iter()
                .any(|error| error.contains("demo.ja.json:1: missing required catalog part file")),
            "{errors:?}"
        );

        for locale in &LOCALES[1..] {
            fs::copy(
                plugin.join("demo.en-US.json"),
                plugin.join(format!("demo.{locale}.json")),
            )
            .unwrap();
        }
        assert!(fixture.errors().is_empty());
        fs::write(
            plugin.join("demo.ja.json"),
            r#"{"demo.greeting": "こんにちは {wrong}"}"#,
        )
        .unwrap();
        fs::write(
            plugin.join("settings.en-US.json"),
            r#"{"settings.greeting": "Hello {name}"}"#,
        )
        .unwrap();
        let second_plugin = fixture.0.join("crates/plugins/other/messages");
        fs::create_dir_all(&second_plugin).unwrap();
        fs::copy(
            plugin.join("demo.en-US.json"),
            second_plugin.join("demo.en-US.json"),
        )
        .unwrap();
        fixture.write_plugin(
            "other",
            "library.en-US.json",
            r#"{"library.greeting": "Hello {name}"}"#,
        );
        let errors = fixture.errors();
        for message in [
            "placeholder mismatch",
            "duplicate area `settings`",
            "duplicate area `demo`",
            "duplicate area `library`",
        ] {
            assert!(
                errors.iter().any(|error| error.contains(message)),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn malformed_json_and_duplicate_key() {
        let fixture = Fixture::new();
        fixture.seed_plugin_area("player", "player");
        fixture.write_plugin("player", "player.ja.json", "{ malformed");
        fixture.write("shell.ja.json", "{ malformed");
        fixture.write("settings.ko.json", "{\n  \"settings.greeting\": \"Hello {name}\",\n  \"settings.greeting\": \"Again {name}\"\n}");
        let errors = fixture.errors();
        for message in [
            "player.ja.json:1: invalid JSON",
            "shell.ja.json:1: invalid JSON",
            "duplicate key `settings.greeting`",
        ] {
            assert!(errors.iter().any(|e| e.contains(message)), "{errors:?}");
        }
    }

    #[test]
    fn missing_catalogs_and_extra_keys() {
        let fixture = Fixture::new();
        fixture.seed_plugin_area("library", "library");
        fs::remove_file(
            fixture
                .0
                .join("crates/plugins/library/messages/library.ru.json"),
        )
        .expect("remove library part");
        fixture.write_plugin(
            "library",
            "library.ja.json",
            r#"{"library.greeting": "Hello {name}", "library.extra": "extra"}"#,
        );
        fs::remove_file(fixture.0.join("messages/parts/shell.ru.json")).expect("remove shell part");
        fixture.write(
            "shell.ja.json",
            r#"{"shell.greeting": "Hello {name}", "shell.extra": "extra"}"#,
        );
        let errors = fixture.errors();
        for message in [
            "library.ru.json:1: missing required catalog part file",
            "extra key `library.extra`",
            "shell.ru.json:1: missing required catalog part file",
            "extra key `shell.extra`",
        ] {
            assert!(errors.iter().any(|e| e.contains(message)), "{errors:?}");
        }
        fs::remove_dir_all(fixture.0.join("messages/parts")).expect("remove parts");
        assert!(
            fixture
                .errors()
                .iter()
                .any(|e| e.contains("i18n parts directory"))
        );
    }

    #[test]
    fn object_schema_prefix_and_string_values() {
        let fixture = Fixture::new();
        for (text, message) in [
            ("[]", "top-level JSON value must be an object"),
            (r#"{"$schema": "wrong"}"#, "unexpected `$schema`"),
            (r#"{"$schema": null}"#, "unexpected `$schema`"),
            (r#"{"wrong.greeting": "hello"}"#, "must start with `shell.`"),
            (r#"{"shell.greeting": 42}"#, "must have a string value"),
            (r#"{"shell.greeting": "Hello {name"}"#, "unclosed `{`"),
        ] {
            fixture.write("shell.en-US.json", text);
            let errors = fixture.errors();
            assert!(errors.iter().any(|e| e.contains(message)), "{errors:?}");
        }
        fixture.write("shell.en-US.json", r#"{"shell.greeting": "Hello {name}"}"#);
        fixture.write(
            "shell.ja.json",
            r#"{"shell.greeting": "こんにちは {名前}"}"#,
        );
        assert!(
            fixture
                .errors()
                .iter()
                .any(|e| e.contains("invalid placeholder token"))
        );
    }

    #[test]
    fn placeholder_braces_ascii_names_and_token_sets() {
        let (tokens, issues) = placeholders("你好 {name} {_count2} {name}");
        assert!(issues.is_empty());
        assert_eq!(
            tokens,
            BTreeSet::from(["name".to_owned(), "_count2".to_owned()])
        );
        assert_eq!(placeholders("plain text"), (BTreeSet::new(), Vec::new()));
        for (template, message) in [
            ("{{name}}", "nested `{`"),
            ("你好 }", "unmatched `}` at char 3"),
            ("{name", "unclosed `{`"),
            ("{}", "invalid placeholder token"),
            ("{1name}", "invalid placeholder token"),
            ("{some-name}", "invalid placeholder token"),
            ("{ name}", "invalid placeholder token"),
            ("{名前}", "invalid placeholder token"),
        ] {
            let (_, issues) = placeholders(template);
            assert!(
                issues.iter().any(|issue| issue.contains(message)),
                "{template}: {issues:?}"
            );
        }
    }
}
