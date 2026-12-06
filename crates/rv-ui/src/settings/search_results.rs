use super::search_index::{
    filter_settings_search_entries, plugin_search_entry, root_search_entries,
};
use super::*;
use rv_ui_kit::components::MonoButton;
use rv_ui_kit::theme::metrics;

impl SettingsDialogView {
    pub(super) fn search_hits(&self, cx: &gpui_kit::App, query: &str) -> Vec<SettingsSearchEntry> {
        let state = self.state.read(cx);
        let mut dynamic = root_search_entries(state.locale(), state.library_roots());
        let host = state.plugin_host(None);
        for plugin in PluginRegistry::global(cx).settings_plugins() {
            let manifest = plugin.manifest();
            let views = self
                .plugin_pages
                .iter()
                .filter_map(|page| {
                    let SettingsTab::Plugin { plugin, page: id } = page.tab else {
                        return None;
                    };
                    if plugin != manifest.id {
                        return None;
                    }
                    page.body(cx).map(|body| (id, body))
                })
                .collect::<Vec<_>>();
            dynamic.extend(
                plugin
                    .settings_search_entries(&host, &views, cx)
                    .into_iter()
                    .filter(|entry| {
                        manifest
                            .settings_pages
                            .iter()
                            .any(|page| page.id == entry.page_id)
                    })
                    .map(|entry| plugin_search_entry(manifest.id, entry)),
            );
        }
        filter_settings_search_entries(query, state.locale(), &dynamic)
    }

    pub(super) fn search_results(
        &mut self,
        cx: &mut Context<Self>,
        theme: &MonoTheme,
        query: &str,
    ) -> impl IntoElement {
        let hits = self.search_hits(cx, query);
        let cursor = self.search_cursor.min(hits.len().saturating_sub(1));
        let heading = self.state.read(cx).t("settings.search.resultsHeading");
        let empty = self.state.read(cx).t("settings.search.empty");
        div()
            .id("settings-search-results")
            .flex_1()
            .flex()
            .flex_col()
            .gap_1()
            .overflow_y_scroll()
            .track_scroll(&self.search_scroll)
            .child(
                div()
                    .px_2()
                    .text_size(metrics::FONT_SIZE_XS)
                    .text_color(theme.fg_3)
                    .child(heading),
            )
            .children(if hits.is_empty() {
                vec![
                    div()
                        .id("settings-search-empty")
                        .test_support()
                        .px_2()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_2)
                        .aria_label(empty.clone())
                        .child(empty.clone().test_text(empty))
                        .into_any_element(),
                ]
            } else {
                let rtl = self.state.read(cx).is_rtl();
                hits.into_iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let id = format!("settings-search-result-{}", entry.id);
                        let title = entry.title.clone();
                        let subtitle = entry.subtitle.clone();
                        MonoButton::bare(id)
                            .focus_ring()
                            .build_base(theme)
                            .accessibility_label(title.clone())
                            .flex_col()
                            .when(rtl, |this| this.items_end())
                            .when(!rtl, |this| this.items_start())
                            .flex_shrink_0()
                            .bg(if index == cursor {
                                theme.bg_sel
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .px(metrics::SPACE_10)
                            .py_1p5()
                            .rounded(px(theme.radius_md))
                            .when(index != cursor, |row| {
                                row.hover(|style| style.bg(theme.tab_hover_bg))
                            })
                            .on_click(cx.listener(move |this, _event, window, cx| {
                                this.activate_entry(entry.clone(), window, cx);
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .text_start(cx)
                                    .text_size(metrics::FONT_SIZE_MD)
                                    .text_color(theme.fg)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_start(cx)
                                    .text_size(metrics::FONT_SIZE_XS)
                                    .text_color(theme.fg_3)
                                    .child(subtitle),
                            )
                            .into_any_element()
                    })
                    .collect()
            })
            .test_support()
    }
}
