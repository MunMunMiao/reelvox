use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::{App, Global};
use rv_core::{TabRecord, WorkspaceState};
use rv_plugin_api::{
    CommandContribution, MenuContext, MenuContribution, PluginEntry, PluginModule,
};

mod host;

pub(crate) use host::{HostSnapshotSlice, HostStateQueue, WorkbenchHost};

#[cfg(test)]
mod tests;

pub(crate) type PluginEntryMap = Rc<HashMap<&'static str, Rc<dyn PluginEntry>>>;

/// Host registry indexing built-in plugin modules and their contributed launch entries.
pub(crate) struct PluginRegistry {
    modules: Vec<Rc<dyn PluginModule>>,
    entries: Vec<Rc<dyn PluginEntry>>,
    entries_map: PluginEntryMap,
    module_by_id: HashMap<&'static str, usize>,
    entry_by_id: HashMap<&'static str, usize>,
}

impl fmt::Debug for PluginRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PluginRegistry")
            .field(
                "modules",
                &self
                    .modules
                    .iter()
                    .map(|module| module.id())
                    .collect::<Vec<_>>(),
            )
            .field(
                "entries",
                &self
                    .entries
                    .iter()
                    .map(|entry| entry.manifest().id)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Global for PluginRegistry {}

pub(crate) fn builtin_modules() -> Vec<Rc<dyn PluginModule>> {
    vec![
        rv_plugin_library::module(),
        rv_plugin_player::module(),
        rv_plugin_chat::module(),
        rv_plugin_transcode::module(),
        rv_plugin_properties::module(),
        rv_plugin_cover_viewer::module(),
        rv_plugin_peak_meter::module(),
        rv_plugin_spectrum::module(),
        rv_plugin_oscilloscope::module(),
        rv_plugin_spectrogram::module(),
        rv_plugin_forensics::module(),
        rv_plugin_lyrics::module(),
        rv_plugin_dsp::module(),
    ]
}

impl PluginRegistry {
    pub(crate) fn build(modules: Vec<Rc<dyn PluginModule>>) -> Self {
        let mut entries = Vec::new();
        let mut module_by_id = HashMap::with_capacity(modules.len());
        let mut entry_by_id = HashMap::new();
        for (module_idx, module) in modules.iter().enumerate() {
            assert!(
                module_by_id.insert(module.id(), module_idx).is_none(),
                "duplicate plugin module id `{}`",
                module.id()
            );
            for entry in module.entries() {
                let manifest = entry.manifest();
                assert_eq!(
                    manifest.module_id,
                    module.id(),
                    "plugin entry `{}` declared module `{}` inside `{}`",
                    manifest.id,
                    manifest.module_id,
                    module.id()
                );
                let entry_idx = entries.len();
                assert!(
                    entry_by_id.insert(manifest.id, entry_idx).is_none(),
                    "duplicate plugin entry id `{}`",
                    manifest.id
                );
                entries.push(Rc::clone(entry));
            }
        }
        let entries_map = entries
            .iter()
            .map(|entry| (entry.manifest().id, Rc::clone(entry)))
            .collect();
        Self {
            modules,
            entries,
            entries_map: Rc::new(entries_map),
            module_by_id,
            entry_by_id,
        }
    }

    pub(crate) fn install(cx: &mut App, modules: Vec<Rc<dyn PluginModule>>) {
        cx.set_global(Self::build(modules));
    }

    pub(crate) fn global(cx: &App) -> &Self {
        cx.try_global::<Self>()
            .expect("workbench construction installs the plugin registry")
    }

    pub(crate) fn entry(&self, entry_id: &str) -> Option<&Rc<dyn PluginEntry>> {
        let index = *self.entry_by_id.get(entry_id)?;
        self.entries.get(index)
    }

    pub(crate) fn entry_map(&self) -> PluginEntryMap {
        Rc::clone(&self.entries_map)
    }

    pub(crate) fn module(&self, module_id: &str) -> Option<&Rc<dyn PluginModule>> {
        let index = *self.module_by_id.get(module_id)?;
        self.modules.get(index)
    }

    pub(crate) fn settings_modules(&self) -> Vec<&Rc<dyn PluginModule>> {
        let mut modules: Vec<_> = self
            .modules
            .iter()
            .filter(|module| !module.settings_pages().is_empty())
            .collect();
        modules.sort_by_key(|module| match module.id() {
            "library" => 0usize,
            "lyrics" => 1,
            "transcode" => 2,
            "chat" => 3,
            _ => 4,
        });
        modules
    }

    pub(crate) fn all_launchers(&self) -> Vec<&Rc<dyn PluginEntry>> {
        let mut launchers: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| {
                let manifest = entry.manifest();
                manifest.launcher.is_some()
                    && matches!(
                        manifest.surface,
                        rv_plugin_api::SurfaceKind::CanvasBlock { .. }
                    )
            })
            .collect();
        launchers.sort_by_key(|entry| entry.manifest().category);
        launchers
    }

    pub(crate) fn available_launchers(
        &self,
        workspace: &WorkspaceState,
    ) -> Vec<&Rc<dyn PluginEntry>> {
        self.all_launchers()
            .into_iter()
            .filter(|entry| {
                entry.manifest().launcher.as_ref().is_some_and(|launcher| {
                    !workspace.has_run_id(entry.manifest().id, launcher.run_id)
                })
            })
            .collect()
    }

    pub(crate) fn menu_items(&self, ctx: &MenuContext) -> Vec<(&'static str, &MenuContribution)> {
        let selection_len = ctx.track_ids.len();
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.manifest().selection.matches(selection_len))
            .flat_map(|entry| {
                let manifest = entry.manifest();
                manifest.menu_items.iter().map(|item| (manifest.id, item))
            })
            .collect();
        entries.sort_by_key(|(_, item)| (item.group, item.order));
        entries
    }

    pub(crate) fn commands(&self) -> Vec<(&'static str, &CommandContribution)> {
        self.entries
            .iter()
            .flat_map(|entry| {
                let manifest = entry.manifest();
                manifest
                    .commands
                    .iter()
                    .map(|command| (manifest.id, command))
            })
            .collect()
    }

    pub(crate) fn has_unsaved_changes(&self, tab: &TabRecord, cx: &App) -> bool {
        self.entry(&tab.plugin)
            .is_some_and(|entry| entry.has_unsaved_changes(tab, cx))
    }
}

pub(crate) fn tab_icon(tab: &TabRecord, cx: &App) -> IconName {
    PluginRegistry::global(cx)
        .entry(&tab.plugin)
        .map_or(IconName::PanelRight, |entry| entry.manifest().icon)
}
