use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::token::Sources;
use crate::{Metadata, Report};

const CRATE_TIERS: &[(&str, i8)] = &[
    ("xtask", -1),
    ("rv-core", 0),
    ("rv-taglib", 0),
    ("rig-sqlite", 0),
    ("rv-i18n", 1),
    ("rv-db", 1),
    ("rv-secrets", 1),
    ("rv-codec", 1),
    ("rv-dsp", 1),
    ("rv-media", 2),
    ("rv-audio", 2),
    ("rv-ai", 2),
    ("rv-app", 3),
    ("rv-ui-kit", 4),
    ("rv-components", 5),
    ("rv-plugin-api", 6),
    ("rv-ui", 8),
];
const REQUIRED_NON_UI_CRATES: &[&str] = &[
    "rv-core",
    "rv-i18n",
    "rv-db",
    "rv-secrets",
    "rv-codec",
    "rv-dsp",
    "rv-taglib",
    "rv-media",
    "rv-audio",
    "rv-ai",
    "rv-app",
];
const DOMAIN_ENGINE_CRATES: &[&str] = &["rv-media", "rv-audio", "rv-ai"];
const UI_PRIMITIVE_CRATES: &[&str] = &["rv-ui-kit", "rv-components"];
const TOOLING_CRATES: &[&str] = &["xtask"];

fn tier(name: &str) -> Option<i8> {
    CRATE_TIERS
        .iter()
        .find(|(crate_name, _)| *crate_name == name)
        .map(|(_, tier)| *tier)
        .or_else(|| name.starts_with("rv-plugin-").then_some(7))
}

fn validate_metadata(meta: &Value) -> Vec<(PathBuf, String)> {
    let mut errors = Vec::new();
    let Some(packages) = meta["packages"].as_array() else {
        return vec![(
            "Cargo.toml".into(),
            "cargo metadata is missing packages".into(),
        )];
    };
    let packages: BTreeMap<_, _> = packages
        .iter()
        .map(|package| (package["name"].as_str().unwrap_or(""), package))
        .collect();
    let missing: BTreeSet<_> = REQUIRED_NON_UI_CRATES
        .iter()
        .copied()
        .chain(["rv-ui-kit", "rv-components", "rv-plugin-api", "rv-ui"])
        .filter(|name| !packages.contains_key(name))
        .collect();
    if !missing.is_empty() {
        errors.push((
            "Cargo.toml".into(),
            format!(
                "missing expected workspace crates in cargo metadata: {}",
                missing.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    let mut edges: BTreeMap<&str, BTreeSet<&str>> = packages
        .keys()
        .map(|name| (*name, BTreeSet::new()))
        .collect();
    for (&name, package) in &packages {
        let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap_or("Cargo.toml"));
        let src_tier = tier(name);
        if src_tier.is_none() {
            errors.push((manifest.clone(), format!(
                "workspace crate `{name}` has no architectural tier assigned in xtask/src/rules/dag.rs"
            )));
        }
        for dep in package["dependencies"].as_array().into_iter().flatten() {
            let dep_name = dep["name"].as_str().unwrap_or("");
            let kind = dep["kind"].as_str().unwrap_or("normal");
            if dep_name == "gpui-component" {
                errors.push((manifest.clone(), format!(
                    "{name} ({kind} dep) depends on forbidden `gpui-component`; Reelvox UI v2 builds strictly on `GPUI + gpui-base + rv-ui-kit`"
                )));
            }
            if dep_name == "gpui-kit"
                && (dep["uses_default_features"].as_bool() == Some(true)
                    || dep["features"]
                        .as_array()
                        .is_some_and(|feats| feats.iter().any(|f| f.as_str() == Some("component"))))
            {
                errors.push((manifest.clone(), format!(
                    "{name} ({kind} dep) enables `gpui-kit` default/component features; `gpui-component` is permanently banned in Reelvox UI v2 (`default-features = false` without `\"component\"`)"
                )));
            }
            if dep_name.starts_with("gpui") && !matches!(src_tier, Some(4..=8)) {
                errors.push((manifest.clone(), format!(
                    "{name} ({kind} dep) depends on `{dep_name}`; only UI-layer crates may depend on `gpui*`"
                )));
            }
            if TOOLING_CRATES.contains(&dep_name) && name != "xtask" {
                errors.push((
                    manifest.clone(),
                    format!("{name} ({kind} dep) must not depend on tooling crate `{dep_name}`"),
                ));
            }
            let dst_tier = tier(dep_name);
            if dst_tier.is_none() && !packages.contains_key(dep_name) {
                continue;
            }
            if packages.contains_key(dep_name) {
                edges.entry(name).or_default().insert(dep_name);
            }
            if name == "rv-core" {
                errors.push((manifest.clone(), format!(
                    "`rv-core` must have zero internal workspace dependencies, found `{dep_name}` ({kind})"
                )));
                continue;
            }
            if DOMAIN_ENGINE_CRATES.contains(&name) && dep_name == "rv-app" {
                errors.push((
                    manifest.clone(),
                    format!("`{name}` ({kind} dep) must not cross-depend on `rv-app`"),
                ));
                continue;
            }
            if UI_PRIMITIVE_CRATES.contains(&name) && dep_name == "rv-app" {
                errors.push((
                    manifest.clone(),
                    format!(
                        "`{name}` ({kind} dep) is a UI primitive crate and must not depend on `rv-app`"
                    ),
                ));
                continue;
            }
            if let (Some(src), Some(dst)) = (src_tier, dst_tier)
                && (dst >= src || dep_name == "rv-ui")
            {
                let reason = if dep_name == "rv-ui" {
                    "no crate may depend on `rv-ui`"
                } else {
                    "dependencies must flow strictly downward"
                };
                errors.push((manifest.clone(), format!(
                    "layering violation: `{name}` (tier {src}) depends on `{dep_name}` (tier {dst}, kind={kind}); {reason}"
                )));
            }
        }
    }
    let mut done = BTreeSet::new();
    for &name in edges.keys() {
        cycles(name, &edges, &mut done, &mut Vec::new(), &mut errors);
    }
    errors
}

/// Whether a manifest inherits the workspace lints: a `[lints]` table holding `workspace = true`.
/// Cargo rejects a `[lints]` table that both inherits and overrides, so this is the whole check.
fn inherits_workspace_lints(manifest: &str) -> bool {
    let mut in_lints = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_lints = line == "[lints]";
        } else if in_lints
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "workspace"
            && value.trim() == "true"
        {
            return true;
        }
    }
    false
}

fn cycles<'a>(
    node: &'a str,
    edges: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    done: &mut BTreeSet<&'a str>,
    trail: &mut Vec<&'a str>,
    errors: &mut Vec<(PathBuf, String)>,
) {
    if let Some(start) = trail.iter().position(|name| *name == node) {
        let mut cycle = trail[start..].to_vec();
        cycle.push(node);
        errors.push((
            "Cargo.toml".into(),
            format!("crate dependency cycle detected: {}", cycle.join(" -> ")),
        ));
        return;
    }
    if done.contains(node) {
        return;
    }
    trail.push(node);
    for &next in &edges[node] {
        cycles(next, edges, done, trail, errors);
    }
    trail.pop();
    done.insert(node);
}

pub(crate) fn check(root: &Path, _sources: &Sources, metadata: &Metadata, report: &mut Report) {
    for (manifest, error) in validate_metadata(&metadata.cargo) {
        report.error(root, &manifest, 1, error);
    }
    // Every member, and the patched non-member compatibility crate, takes its lints from
    // `[workspace.lints]`; a crate that skips them would drift silently.
    let manifests = metadata.cargo["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|package| package["manifest_path"].as_str().map(PathBuf::from))
        .chain([root.join("crates/rig-sqlite-compat/Cargo.toml")]);
    for manifest in manifests {
        match fs::read_to_string(&manifest) {
            Ok(text) if inherits_workspace_lints(&text) => {}
            Ok(_) => report.error(
                root,
                &manifest,
                1,
                "crate must inherit the workspace lints: add `[lints]` with `workspace = true`",
            ),
            Err(err) => report.error(root, &manifest, 1, err.to_string()),
        }
    }
    let path = root.join("crates/rig-sqlite-compat/Cargo.toml");
    if path.is_file() {
        match fs::read_to_string(&path) {
            Ok(text) => {
                for forbidden in ["gpui", "rv-ui", "rv-app"] {
                    if let Some(line) = text.lines().position(|line| line.contains(forbidden)) {
                        report.error(
                            root,
                            &path,
                            line + 1,
                            format!("compatibility crate must not reference `{forbidden}`"),
                        );
                    }
                }
            }
            Err(err) => report.error(root, &path, 1, err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn valid_meta() -> Value {
        json!({"packages": [
            {"name": "rv-core", "dependencies": []},
            {"name": "rv-taglib", "dependencies": []},
            {"name": "rv-i18n", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-db", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-secrets", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-codec", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-dsp", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-media", "dependencies": [{"name": "rv-core", "kind": null}, {"name": "rv-db", "kind": null}]},
            {"name": "rv-audio", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-ai", "dependencies": [{"name": "rv-core", "kind": null}]},
            {"name": "rv-app", "dependencies": [{"name": "rv-core", "kind": null}, {"name": "rv-media", "kind": null}]},
            {"name": "rv-ui-kit", "dependencies": [
                {"name": "rv-core", "kind": null}, {"name": "rv-i18n", "kind": null}, {"name": "gpui-kit", "kind": null}
            ]},
            {"name": "rv-components", "dependencies": [
                {"name": "rv-core", "kind": null}, {"name": "rv-ui-kit", "kind": null}, {"name": "gpui-kit", "kind": null}
            ]},
            {"name": "rv-plugin-api", "dependencies": [
                {"name": "rv-ui-kit", "kind": null}, {"name": "rv-components", "kind": null}, {"name": "gpui-kit", "kind": null}
            ]},
            {"name": "rv-ui", "dependencies": [
                {"name": "rv-app", "kind": null}, {"name": "rv-ui-kit", "kind": null}, {"name": "rv-components", "kind": null}, {"name": "gpui-kit", "kind": null}
            ]}
        ]})
    }

    fn add_dep(meta: &mut Value, name: &str, dependency: &str, kind: Value) {
        let package = meta["packages"]
            .as_array_mut()
            .expect("packages")
            .iter_mut()
            .find(|package| package["name"] == name)
            .expect("fixture crate");
        package["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .push(json!({"name": dependency, "kind": kind}));
    }

    #[test]
    fn valid_metadata() {
        assert!(validate_metadata(&valid_meta()).is_empty());
    }

    #[test]
    fn ui_kit_may_use_gpui_and_sits_below_rv_ui() {
        let mut meta = valid_meta();
        let errors = validate_metadata(&meta);
        assert!(errors.is_empty(), "{errors:?}");

        add_dep(&mut meta, "rv-ui-kit", "gpui-component", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors
                .iter()
                .any(|(_, error)| error.contains("forbidden `gpui-component`")),
            "{errors:?}"
        );

        let mut meta = valid_meta();
        add_dep(&mut meta, "rv-ui-kit", "rv-ui", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors.iter().any(|(_, error)| error
                .contains("layering violation: `rv-ui-kit` (tier 4) depends on `rv-ui` (tier 8")),
            "{errors:?}"
        );

        let mut meta = valid_meta();
        add_dep(&mut meta, "rv-ui-kit", "rv-components", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors.iter().any(|(_, error)| error.contains(
                "layering violation: `rv-ui-kit` (tier 4) depends on `rv-components` (tier 5"
            )),
            "{errors:?}"
        );

        let mut meta = valid_meta();
        add_dep(&mut meta, "rv-ui-kit", "rv-app", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors
                .iter()
                .any(|(_, error)| error.contains("must not depend on `rv-app`")),
            "{errors:?}"
        );
    }

    #[test]
    fn components_sits_between_kit_and_plugin_api() {
        assert_eq!(tier("rv-components"), Some(5));
        for (dep, needle) in [
            (
                "rv-plugin-api",
                "layering violation: `rv-components` (tier 5) depends on `rv-plugin-api` (tier 6",
            ),
            (
                "rv-ui",
                "layering violation: `rv-components` (tier 5) depends on `rv-ui` (tier 8",
            ),
            ("rv-app", "must not depend on `rv-app`"),
        ] {
            let mut meta = valid_meta();
            add_dep(&mut meta, "rv-components", dep, Value::Null);
            let errors = validate_metadata(&meta);
            assert!(
                errors.iter().any(|(_, error)| error.contains(needle)),
                "dep={dep}: {errors:?}"
            );
        }
    }

    #[test]
    fn plugin_api_sits_between_components_and_rv_ui() {
        let mut meta = valid_meta();
        let errors = validate_metadata(&meta);
        assert!(errors.is_empty(), "{errors:?}");

        add_dep(&mut meta, "rv-plugin-api", "rv-ui", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors.iter().any(|(_, error)| error.contains(
                "layering violation: `rv-plugin-api` (tier 6) depends on `rv-ui` (tier 8, kind=normal)"
            )),
            "{errors:?}"
        );
    }

    #[test]
    fn plugin_crates_are_tier_seven_and_isolated() {
        let mut meta = valid_meta();
        meta["packages"].as_array_mut().unwrap().extend([
            json!({"name": "rv-plugin-foo", "dependencies": []}),
            json!({"name": "rv-plugin-bar", "dependencies": []}),
        ]);
        for dependency in [
            "rv-plugin-api",
            "rv-components",
            "rv-ui-kit",
            "rv-media",
            "gpui-kit",
        ] {
            add_dep(&mut meta, "rv-plugin-foo", dependency, Value::Null);
        }
        assert_eq!(tier("rv-plugin-foo"), Some(7));
        let errors = validate_metadata(&meta);
        assert!(errors.is_empty(), "{errors:?}");

        for (dependency, kind) in [
            ("rv-ui", "normal"),
            ("rv-plugin-bar", "normal"),
            ("rv-ui", "dev"),
        ] {
            add_dep(&mut meta, "rv-plugin-foo", dependency, json!(kind));
        }
        let errors = validate_metadata(&meta);
        assert_eq!(errors.len(), 3, "{errors:?}");
        for (dependency, kind) in [
            ("rv-ui", "normal"),
            ("rv-plugin-bar", "normal"),
            ("rv-ui", "dev"),
        ] {
            assert!(
                errors
                    .iter()
                    .any(|(_, error)| error.contains(&format!("`{dependency}`"))
                        && error.contains(&format!("kind={kind}"))),
                "{errors:?}"
            );
        }
    }

    #[test]
    fn gpui_leak() {
        for kind in [Value::Null, json!("dev"), json!("build")] {
            let mut meta = valid_meta();
            add_dep(&mut meta, "rv-app", "gpui-kit", kind);
            assert!(
                validate_metadata(&meta)
                    .iter()
                    .any(|(_, error)| error.contains("gpui-kit"))
            );
        }
    }

    #[test]
    fn core_dep() {
        let mut meta = valid_meta();
        add_dep(&mut meta, "rv-core", "rv-db", Value::Null);
        let errors = validate_metadata(&meta);
        assert!(
            errors
                .iter()
                .any(|(_, error)| error.contains("must have zero internal"))
        );
        assert!(
            errors
                .iter()
                .any(|(_, error)| error.contains("rv-core -> rv-db -> rv-core"))
        );
    }

    #[test]
    fn app_cross() {
        let mut meta = valid_meta();
        add_dep(&mut meta, "rv-media", "rv-app", Value::Null);
        assert!(
            validate_metadata(&meta)
                .iter()
                .any(|(_, error)| error.contains("must not cross-depend on `rv-app`"))
        );
    }

    #[test]
    fn engine_peers_and_upward_edges_are_rejected() {
        for (name, dep) in [
            ("rv-media", "rv-audio"),
            ("rv-audio", "rv-ai"),
            ("rv-ai", "rv-media"),
            ("rv-codec", "rv-dsp"),
            ("rv-dsp", "rv-db"),
            ("rv-taglib", "rv-core"),
        ] {
            let mut meta = valid_meta();
            add_dep(&mut meta, name, dep, json!("dev"));
            assert!(
                validate_metadata(&meta)
                    .iter()
                    .any(|(_, error)| error.contains("layering violation"))
            );
        }
    }

    #[test]
    fn tooling_cannot_become_a_product_dependency() {
        let mut meta = valid_meta();
        meta["packages"]
            .as_array_mut()
            .expect("packages")
            .push(json!({
                "name": "xtask", "dependencies": [{"name": "proc-macro2"}, {"name": "serde_json"}]
            }));
        assert!(validate_metadata(&meta).is_empty());
        add_dep(&mut meta, "rv-ui", "xtask", json!("build"));
        assert!(
            validate_metadata(&meta)
                .iter()
                .any(|(_, error)| error.contains("must not depend on tooling crate `xtask`"))
        );
    }

    #[test]
    fn unknown_and_missing_crates_fail_closed() {
        let mut meta = valid_meta();
        meta["packages"][0]["name"] = json!("unknown");
        let errors = validate_metadata(&meta);
        assert!(errors.iter().any(
            |(_, error)| error.contains("missing expected workspace crates")
                && error.contains("rv-core")
        ));
        assert!(
            errors
                .iter()
                .any(|(_, error)| error.contains("`unknown` has no architectural tier"))
        );
    }

    #[test]
    fn crates_must_inherit_the_workspace_lints() {
        for accepted in [
            "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n",
            "[lints]  # shared\n  workspace=true   # from [workspace.lints]\n[dependencies]\n",
        ] {
            assert!(inherits_workspace_lints(accepted), "{accepted}");
        }
        for rejected in [
            "[package]\nname = \"a\"\n",
            "[lints]\nworkspace = false\n",
            "[lints]\n# workspace = true\n",
            "[lints]\n[dependencies]\nworkspace = true\n",
            "[lints.clippy]\nworkspace = true\n",
        ] {
            assert!(!inherits_workspace_lints(rejected), "{rejected}");
        }
    }

    #[test]
    fn ui_dependencies_are_forbidden_even_from_ui_itself() {
        for name in ["rv-ui", "rv-app"] {
            let mut meta = valid_meta();
            add_dep(&mut meta, name, "rv-ui", Value::Null);
            assert!(
                validate_metadata(&meta)
                    .iter()
                    .any(|(_, error)| error.contains("no crate may depend on `rv-ui`"))
            );
        }
    }
}
