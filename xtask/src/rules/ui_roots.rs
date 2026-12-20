use std::fs;
use std::path::Path;

use crate::Report;
use crate::token::{Source, Sources};

pub(crate) const CDK_DIR: &str = "crates/rv-ui-kit/src/cdk";
pub(crate) const RETIRED_KIT_COMPONENTS_DIR: &str = "crates/rv-ui-kit/src/components";
pub(crate) const KIT_COMPONENTS_DIR: &str = "crates/rv-components/src";
pub(crate) const THEME_FILE: &str = "crates/rv-ui-kit/src/theme.rs";

pub(crate) fn is_business_ui_path(rel: &str) -> bool {
    rel.starts_with("crates/rv-ui/")
        || rel.starts_with("crates/rv-plugin-api/")
        || rel.starts_with("crates/plugins/")
}

pub(crate) fn ui_source_roots(sources: &Sources) -> Vec<String> {
    let mut roots = vec![
        "crates/rv-ui/src".to_owned(),
        "crates/rv-ui-kit/src".to_owned(),
        "crates/rv-components/src".to_owned(),
    ];
    let plugin_api = "crates/rv-plugin-api/src";
    if sources.root.join(plugin_api).is_dir() {
        roots.push(plugin_api.to_owned());
    }
    let mut plugins: Vec<_> = fs::read_dir(sources.root.join("crates/plugins"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().join("src").is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    plugins.sort_unstable();
    roots.extend(
        plugins
            .into_iter()
            .map(|name| format!("crates/plugins/{name}/src")),
    );
    roots
}

pub(super) fn production_files<'a>(
    sources: &'a Sources,
    ui_roots: &'a [String],
    missing_directory: &str,
    report: &mut Report,
) -> Option<impl Iterator<Item = (&'a Path, &'a Source)> + use<'a>> {
    if let Some(missing) = ui_roots
        .iter()
        .map(|dir| sources.root.join(dir))
        .find(|path| !path.is_dir())
    {
        report.error(&sources.root, &missing, 1, missing_directory);
        return None;
    }
    let files = ui_roots
        .iter()
        .map(|dir| sources.production(dir))
        .collect::<Result<Vec<_>, _>>();
    match files {
        Ok(files) => Some(files.into_iter().flatten()),
        Err(err) => {
            report.errors.push(err.to_owned());
            None
        }
    }
}
