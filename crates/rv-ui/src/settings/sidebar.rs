use super::*;
use rv_ui_kit::components::{MonoButton, NavTab, NavTabs};
use rv_ui_kit::components::{MonoInput, MonoInputSize};
use rv_ui_kit::theme::metrics;

use gpui_kit::component::{Icon, Sizable};

/// Width of the settings navigation sidebar.
const SIDEBAR_W: gpui_kit::Pixels = px(216.);

impl SettingsDialogView {
    pub(super) fn sidebar(
        &mut self,
        cx: &mut Context<Self>,
        tab: SettingsTab,
        theme: &MonoTheme,
        query: &str,
        active_tab: std::rc::Rc<Cell<Option<gpui_kit::accesskit::NodeId>>>,
    ) -> impl IntoElement {
        let search = self.search.clone();
        let searching = !query.is_empty();
        let clear = searching;
        div()
            .id("settings-sidebar")
            .w(SIDEBAR_W)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(metrics::SPACE_10)
            .p(metrics::SPACE_12)
            .bg(theme.surface_sidebar)
            .border_e(px(1.), cx)
            .border_color(theme.border)
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            MonoInput::new(&search, *theme)
                                .size(MonoInputSize::Lg)
                                .prefix(Icon::new(IconName::Search).small().text_color(theme.fg_3))
                                .id("settings-search-input")
                                .aria_label(self.search_placeholder.clone()),
                        ),
                    )
                    .when(clear, |this| {
                        let label = self.state.read(cx).t("settings.search.clear");
                        this.child(
                            MonoButton::icon_only(
                                "settings-search-clear",
                                IconName::X,
                                label.clone(),
                            )
                            .variant(MonoButtonVariant::Ghost)
                            .build(theme, cx)
                            .accessibility_label(label)
                            .on_click(cx.listener(
                                |this, _event, window, cx| {
                                    this.clear_search(window, cx);
                                    this.search.read(cx).focus_handle(cx).focus(window, cx);
                                },
                            )),
                        )
                    }),
            )
            .child(if searching {
                self.search_results(cx, theme, query).into_any_element()
            } else {
                self.tab_groups(cx, tab, theme, active_tab)
                    .into_any_element()
            })
            .test_support()
    }

    fn tab_groups(
        &mut self,
        cx: &mut Context<Self>,
        tab: SettingsTab,
        theme: &MonoTheme,
        active_tab: std::rc::Rc<Cell<Option<gpui_kit::accesskit::NodeId>>>,
    ) -> impl IntoElement {
        let preferences = self.state.read(cx).t("settings.group.preferences");
        let mut tabs = Vec::new();
        let mut nav_tab = |next: SettingsTab, icon| {
            tabs.push(next);
            NavTab::new(
                tab_id(next),
                self.state.read(cx).t(section_key(next, cx)),
                self.tab_focus(next),
            )
            .icon(icon)
        };
        let mut nav = NavTabs::new(
            "settings-tabs",
            self.state.read(cx).t("settings.nav.label"),
            *theme,
        )
        .group(preferences)
        .tabs(
            TABS.into_iter()
                .zip([
                    IconName::Settings,
                    IconName::Sun,
                    IconName::Volume2,
                    IconName::Info,
                ])
                .map(|(tab, icon)| nav_tab(tab, icon)),
        );
        for module in PluginRegistry::global(cx).settings_modules() {
            let module_id = module.id();
            nav = nav.group(self.state.read(cx).t(module.name_key())).tabs(
                module.settings_pages().iter().map(|page| {
                    nav_tab(
                        SettingsTab::Plugin {
                            plugin: module_id,
                            page: page.id,
                        },
                        page.icon,
                    )
                }),
            );
        }
        #[cfg(feature = "test-support")]
        let tab_count = tabs.len();
        let active_index = tabs.iter().position(|item| *item == tab).unwrap_or(0);
        // Headless snapshots use fixture node ids `1..=tab_count` for the tab links; the
        // content panel reads the active one while it renders, before `NavTabs` lays out.
        #[cfg(feature = "test-support")]
        active_tab.set(Some(gpui_kit::accesskit::NodeId(active_index as u64 + 1)));
        let annotate = move |node: &mut gpui_kit::accesskit::Node| {
            active_tab.set(node.children().get(active_index).copied());
            #[cfg(feature = "test-support")]
            test_support::record_settings_accesskit("settings-tabs", node.clone());
        };
        nav.selected_index(active_index)
            .on_select({
                let select = cx.listener(move |this, index: &usize, window, cx| {
                    this.select_tab(tabs[*index], window, cx);
                    cx.notify();
                });
                move |index, window, cx| select(&index, window, cx)
            })
            .refine_list(move |element| {
                #[cfg(feature = "test-support")]
                let element = {
                    use gpui_kit::Element;
                    let mut node = gpui_kit::accesskit::Node::new(
                        element
                            .a11y_role()
                            .expect("settings navigation tab list declares its accessible role"),
                    );
                    element.write_a11y_info(&mut node);
                    // Headless snapshots omit synthetic children; use fixture IDs for the tab links.
                    node.set_children(
                        (1..=tab_count as u64)
                            .map(gpui_kit::accesskit::NodeId)
                            .collect::<Vec<_>>(),
                    );
                    annotate(&mut node);
                    element
                };
                element.a11y_synthetic_children(move |builder| annotate(builder.parent_node()))
            })
    }
}
