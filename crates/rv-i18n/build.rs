//! Merges application and plugin message parts at compile time into
//! `$OUT_DIR/messages/<locale>.json`. Skips `$schema`, requires string values,
//! sorts keys inside each area, then emits two-space JSON with `$schema` first.

#![forbid(unsafe_code)]

#[cfg(not(test))]
#[path = "src/placeholders.rs"]
mod placeholders;
#[cfg(test)]
use crate::placeholders;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const AREAS: &[&str] = &["shell", "settings"];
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
const SCHEMA: &str = "https://inlang.com/schema/inlang-message-format";

/// Why the merge failed. `main` returns it and Rust prints it through `Debug`, so `Debug` writes
/// the message as-is: the problem list spans several lines and must not be quoted or escaped.
struct BuildError(String);

impl std::fmt::Debug for BuildError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl From<String> for BuildError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

fn main() -> Result<(), BuildError> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo = manifest.join("../..");
    let messages = repo.join("messages");
    let parts = messages.join("parts");
    let plugins = repo.join("crates/plugins");
    println!("cargo:rerun-if-changed={}", messages.display());
    println!("cargo:rerun-if-changed={}", parts.display());
    println!(
        "cargo:rerun-if-changed={}",
        repo.join("Cargo.toml").display()
    );
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/placeholders.rs");

    for locale in LOCALES {
        for area in AREAS {
            let path = parts.join(format!("{area}.{locale}.json"));
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let out_messages = out_dir.join("messages");
    fs::create_dir_all(&out_messages).expect("create OUT_DIR/messages");

    let catalogs = if parts.is_dir() {
        let plugin_parts = plugin_parts(&plugins)?;
        for path in &plugin_parts {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        merge_parts(&parts, &plugin_parts, LOCALES)?
    } else {
        LOCALES
            .iter()
            .map(|locale| {
                let source = messages.join(format!("{locale}.json"));
                Ok(((*locale).to_owned(), read_part(&source)?))
            })
            .collect::<Result<_, String>>()?
    };
    validate_catalogs(&catalogs, LOCALES)?;
    for locale in LOCALES {
        let rendered = render(&catalogs[*locale]);
        fs::write(out_messages.join(format!("{locale}.json")), rendered)
            .map_err(|error| format!("write {locale}: {error}"))?;
    }
    Ok(())
}

fn merge_failed(problems: &[String]) -> String {
    format!("merge-messages failed:\n{}", problems.join("\n"))
}

type Catalogs = BTreeMap<String, BTreeMap<String, String>>;

fn plugin_parts(plugins: &Path) -> Result<Vec<PathBuf>, String> {
    let mut parts = Vec::new();
    let dirs = match fs::read_dir(plugins) {
        Ok(dirs) => dirs,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(parts),
        Err(error) => return Err(format!("read {}: {error}", plugins.display())),
    };
    for entry in dirs {
        let path = entry
            .map_err(|error| error.to_string())?
            .path()
            .join("messages");
        if path.is_dir() {
            parts.push(path);
        }
    }
    parts.sort();
    Ok(parts)
}

fn merge_parts(parts: &Path, plugins: &[PathBuf], locales: &[&str]) -> Result<Catalogs, String> {
    let mut areas: BTreeMap<String, &Path> =
        AREAS.iter().map(|&area| (area.into(), parts)).collect();
    let mut problems = Vec::new();
    for directory in std::iter::once(parts).chain(plugins.iter().map(PathBuf::as_path)) {
        let entries = fs::read_dir(directory)
            .map_err(|error| format!("read {}: {error}", directory.display()))?;
        let mut found = BTreeSet::new();
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry.path().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            match parse_part_name(&name, locales, directory != parts) {
                Ok((_, area)) => {
                    found.insert(area.to_owned());
                }
                Err(problem) => problems.push(format!("{}: {problem}", entry.path().display())),
            }
        }
        if directory != parts {
            for area in found {
                if let Some(other) = areas.insert(area.clone(), directory) {
                    problems.push(format!(
                        "duplicate area \"{area}\" in {} and {}",
                        other.display(),
                        directory.display()
                    ));
                }
            }
        }
    }
    if !problems.is_empty() {
        return Err(merge_failed(&problems));
    }

    let mut catalogs = BTreeMap::new();
    for locale in locales {
        let mut messages = BTreeMap::new();
        for (area, directory) in &areas {
            let path = directory.join(format!("{area}.{locale}.json"));
            let part = match read_part(&path) {
                Ok(part) => part,
                Err(problem) => {
                    problems.push(problem);
                    continue;
                }
            };
            let prefix = format!("{area}.");
            for (key, value) in part {
                if !key.starts_with(&prefix) {
                    problems.push(format!(
                        "{}: \"{key}\" must start with \"{prefix}\"",
                        path.display()
                    ));
                    continue;
                }
                if messages.insert(key.clone(), value).is_some() {
                    problems.push(format!("duplicate key \"{key}\" in {locale}"));
                }
            }
        }
        catalogs.insert((*locale).to_owned(), messages);
    }
    if !problems.is_empty() {
        return Err(merge_failed(&problems));
    }

    Ok(catalogs)
}

fn parse_part_name<'a, 'b>(
    name: &'a str,
    locales: &[&'b str],
    plugin: bool,
) -> Result<(&'b str, &'a str), String> {
    let (locale, area) = locales
        .iter()
        .find_map(|&locale| {
            name.strip_suffix(&format!(".{locale}.json"))
                .map(|area| (locale, area))
        })
        .ok_or_else(|| "unknown locale".to_owned())?;
    if area.is_empty() || area.contains('.') || (!plugin && !AREAS.contains(&area)) {
        return Err(format!("unknown area \"{area}\""));
    }
    Ok((locale, area))
}

#[cfg(test)]
#[test]
fn part_filename_requires_exactly_one_locale_suffix() {
    assert_eq!(
        parse_part_name("shell.en-US.json", LOCALES, false).unwrap(),
        ("en-US", "shell")
    );
    let error = parse_part_name("shell.en-US.json.en-US.json", LOCALES, true).unwrap_err();
    assert!(
        error.ends_with(r#"unknown area "shell.en-US.json""#),
        "{error}"
    );
}

fn validate_catalogs(catalogs: &Catalogs, locales: &[&str]) -> Result<(), String> {
    let mut problems = Vec::new();
    let mut keys_by_locale: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (locale, messages) in catalogs {
        keys_by_locale.insert(locale, messages.keys().map(String::as_str).collect());
    }
    for (index, left) in locales.iter().enumerate() {
        for right in locales.iter().skip(index + 1) {
            let left_keys = &keys_by_locale[*left];
            let right_keys = &keys_by_locale[*right];
            for key in left_keys.difference(right_keys) {
                problems.push(format!("\"{key}\" is missing from the {right} catalog"));
            }
            for key in right_keys.difference(left_keys) {
                problems.push(format!("\"{key}\" is missing from the {left} catalog"));
            }
        }
    }
    let base = &catalogs[locales[0]];
    for locale in &locales[1..] {
        problems.extend(placeholders::mismatches(base, &catalogs[*locale], locale));
    }
    if !problems.is_empty() {
        return Err(merge_failed(&problems));
    }
    Ok(())
}

fn next_json_ws(bytes: &[u8], mut index: usize) -> Option<u8> {
    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' | b'\n' | b'\r' => index += 1,
            other => return Some(other),
        }
    }
    None
}

fn duplicate_keys(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut start = 0usize;
    let mut string_depth = 0i32;
    let mut seen = HashSet::new();
    let mut duplicates = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                if string_depth == 1
                    && next_json_ws(bytes, index + 1) == Some(b':')
                    && let Ok(key) = serde_json::from_str::<String>(&text[start..=index])
                    && !seen.insert(key.clone())
                    && !duplicates.contains(&key)
                {
                    duplicates.push(key);
                }
            }
        } else if byte == b'"' {
            in_string = true;
            start = index;
            string_depth = depth;
        } else if byte == b'{' || byte == b'[' {
            depth += 1;
        } else if byte == b'}' || byte == b']' {
            depth -= 1;
        }
        index += 1;
    }
    duplicates
}

fn read_part(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if let Some(key) = duplicate_keys(&text).into_iter().next() {
        return Err(format!(
            "{}: duplicate key \"{key}\" in same part file",
            path.display()
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("{}: invalid JSON ({error})", path.display()))?;
    let Some(object) = value.as_object() else {
        return Err(format!(
            "{}: expected a JSON object of message keys",
            path.display()
        ));
    };
    let mut messages = BTreeMap::new();
    for (key, item) in object {
        if key == "$schema" {
            continue;
        }
        let Some(text) = item.as_str() else {
            return Err(format!(
                "{}: \"{key}\" must have a string value",
                path.display()
            ));
        };
        messages.insert(key.clone(), text.to_owned());
    }
    Ok(messages)
}

fn push_catalog_field(rendered: &mut String, first: &mut bool, key: &str, value: &str) {
    if !*first {
        rendered.push_str(",\n");
    }
    *first = false;
    rendered.push_str("  ");
    rendered.push_str(&serde_json::to_string(key).expect("json key"));
    rendered.push_str(": ");
    rendered.push_str(&serde_json::to_string(value).expect("json value"));
}

fn render(messages: &BTreeMap<String, String>) -> String {
    let mut rendered = String::from("{\n");
    let mut first = true;
    push_catalog_field(&mut rendered, &mut first, "$schema", SCHEMA);
    for area in AREAS {
        let prefix = format!("{area}.");
        for (key, value) in messages
            .range(prefix.clone()..)
            .take_while(|(key, _)| key.starts_with(&prefix))
        {
            push_catalog_field(&mut rendered, &mut first, key, value);
        }
    }
    for (key, value) in messages {
        if key
            .split_once('.')
            .is_some_and(|(area, _)| !AREAS.contains(&area))
        {
            push_catalog_field(&mut rendered, &mut first, key, value);
        }
    }
    rendered.push_str("\n}\n");
    rendered
}
