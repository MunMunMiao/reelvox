use super::*;
use gpui_kit::component::Disableable;
use rv_ui_kit::theme::metrics;

/// Settings window header bar height.
const HEADER_H: gpui_kit::Rems = gpui_kit::rems(44. / rv_core::REM_BASE_PX);

impl SettingsDialogView {
    pub(super) fn header(
        &mut self,
        tab: SettingsTab,
        theme: &MonoTheme,
        title: &str,
        page: &mut rv_plugin_api::settings::SettingsPageChrome,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let rtl = state.read(cx).is_rtl();
        let section = state.read(cx).t(section_key(tab, cx));
        let close = state.read(cx).t("shell.close");
        let breadcrumb_label = state.read(cx).t("settings.breadcrumb.label");
        let leaf = self
            .highlighted_label
            .clone()
            .or_else(|| page.breadcrumb.take());
        let view = cx.entity();
        let root_label = if leaf.is_some() {
            section.clone()
        } else {
            title.to_owned()
        };
        let mut root = Crumb::new("settings-breadcrumb-root", root_label);
        if leaf.is_some() {
            root = root.on_click(move |window, cx| {
                view.update(cx, |this, cx| {
                    this.clear_subview(window, cx);
                    this.focus_tab(window, cx);
                    cx.notify();
                });
            });
        }
        let mut current = Crumb::new(
            "settings-breadcrumb-section",
            leaf.clone().unwrap_or(section),
        );
        if leaf.is_some() {
            current = current.item_id("settings-breadcrumb-item");
        }
        div()
            .id("settings-header")
            .h(HEADER_H)
            .flex_shrink_0()
            .ps(metrics::SPACE_24, cx)
            .pe(metrics::SPACE_12, cx)
            .flex_row_dir(cx)
            .items_center()
            .gap_2()
            .bg(theme.bg)
            .border_b(px(1.))
            .border_color(theme.border)
            .child(
                div().flex_1().min_w(px(0.)).child(
                    MonoBreadcrumb::new("settings-breadcrumb", breadcrumb_label, *theme)
                        .rtl(rtl)
                        .crumbs([root, current]),
                ),
            )
            .children(page.actions.take())
            .when(tab == SettingsTab::About, |header| {
                header.child(self.about_actions(theme, cx))
            })
            .child(
                MonoButton::icon_only("settings-close", IconName::X, close.clone())
                    .variant(MonoButtonVariant::Ghost)
                    .build(theme, cx)
                    .accessibility_label(close)
                    .on_click({
                        let state = state.clone();
                        move |_event, _window, cx| {
                            state.update(cx, |state, cx| state.close_settings(cx));
                        }
                    }),
            )
            .test_support()
    }

    fn about_actions(&mut self, theme: &MonoTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let text = |key: &str| self.state.read(cx).t(key);
        let native = self.state.read(cx).native_dialogs_enabled();
        let exporting = self.about.exporting;
        div()
            .flex_row_dir(cx)
            .gap_1()
            .child(
                rv_ui_kit::components::MonoButton::new(
                    "about-export-diagnostics",
                    text("settings.about.diagnostics.exportButton"),
                )
                .variant(MonoButtonVariant::Primary)
                .build(theme, cx)
                .disabled(exporting)
                .on_click(cx.listener(|this, _event, _window, cx| {
                    about::export_default(this, cx);
                })),
            )
            .when(native, |this| {
                this.child(
                    rv_ui_kit::components::MonoButton::new(
                        "about-export-diagnostics-choose",
                        text("library.transcode.chooseFolder"),
                    )
                    .build(theme, cx)
                    .disabled(exporting)
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        about::export_chosen(this, cx);
                    })),
                )
            })
    }
}
