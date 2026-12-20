use gpui_kit::{AnyView, App, Context, Entity, FocusHandle, Subscription, Window};
use rv_plugin_api::settings::SettingsPage;

use crate::plugins::PluginRegistry;

use super::{SettingsDialogView, SettingsTab};

pub(super) struct PluginPage {
    pub tab: SettingsTab,
    pub view: Option<AnyView>,
    pub controls: Option<Entity<SettingsPage>>,
    pub focus: FocusHandle,
    _updates: Option<Subscription>,
}

impl SettingsDialogView {
    pub(super) fn create_plugin_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modules: Vec<_> = PluginRegistry::global(cx)
            .settings_modules()
            .into_iter()
            .cloned()
            .collect();
        let host = self.state.read(cx).plugin_host(None);
        for module in modules {
            let module_id = module.id();
            for page in module.settings_pages() {
                let view = module.settings_page(page.id, host.clone(), window, cx);
                let controls = view
                    .clone()
                    .and_then(|view| view.downcast::<SettingsPage>().ok());
                let focus = controls.as_ref().map_or_else(
                    || cx.focus_handle(),
                    |controls| controls.read(cx).tab_focus().clone(),
                );
                let updates = controls
                    .as_ref()
                    .map(|controls| cx.observe(controls, |_, _, cx| cx.notify()));
                self.plugin_pages.push(PluginPage {
                    tab: SettingsTab::Plugin {
                        plugin: module_id,
                        page: page.id,
                    },
                    view,
                    controls,
                    focus,
                    _updates: updates,
                });
            }
        }
    }

    pub(super) fn plugin_page(&self, tab: SettingsTab) -> Option<&PluginPage> {
        self.plugin_pages.iter().find(|page| page.tab == tab)
    }

    pub(super) fn active_plugin_controls(&self) -> Option<&Entity<SettingsPage>> {
        self.plugin_page(self.last_tab)?.controls.as_ref()
    }

    pub(super) fn plugin_modal_open(&self, cx: &App) -> bool {
        self.active_plugin_controls()
            .is_some_and(|controls| controls.read(cx).modal_open(cx))
    }

    pub(super) fn navigate_plugin(
        &self,
        tab: SettingsTab,
        item: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(controls) = self
            .plugin_page(tab)
            .and_then(|page| page.controls.as_ref())
        {
            controls.update(cx, |controls, cx| controls.navigate(item, window, cx));
        }
    }

    #[cfg(feature = "test-support")]
    pub fn plugin_page_for_test(&self, tab: SettingsTab, cx: &App) -> Option<AnyView> {
        self.plugin_page(tab)?.body(cx)
    }
}

impl PluginPage {
    pub(super) fn body(&self, cx: &App) -> Option<AnyView> {
        self.controls
            .as_ref()
            .map(|controls| controls.read(cx).body())
            .or_else(|| self.view.clone())
    }
}
