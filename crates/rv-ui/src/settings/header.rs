use std::rc::Rc;

use super::*;
use rv_components::{ControlSize, Divider, DividerTone};
use rv_ui_kit::theme::metrics;

/// Settings window header bar height.
const HEADER_H: gpui_kit::Rems = gpui_kit::rems(44. / rv_core::REM_BASE_PX);

impl SettingsDialogView {
    pub(super) fn header(
        &mut self,
        tab: SettingsTab,
        dialog_width: f32,
        theme: &MonoTheme,
        title: &str,
        page: &mut rv_plugin_api::settings::SettingsPageChrome,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.state.clone();
        let rtl = state.read(cx).is_rtl();
        let group = state.read(cx).t(group_key(tab, cx));
        let section = state.read(cx).t(section_key(tab, cx));
        let close = state.read(cx).t("shell.close");
        let breadcrumb_label = state.read(cx).t("settings.breadcrumb.label");
        let leaf = self
            .highlighted_label
            .clone()
            .or_else(|| page.breadcrumb.take());
        let exit_detail = page.on_exit_detail.take();
        let view = cx.entity();
        let compact = dialog_width <= 680.;

        let crumbs: Vec<Crumb> = if let Some(item_label) = leaf {
            if compact {
                vec![Crumb::new("settings-breadcrumb-item", item_label)]
            } else {
                let exit_detail = exit_detail.map(Rc::new);
                let return_to_section: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new({
                    let view_back = view.clone();
                    move |window, cx| {
                        if let Some(exit) = &exit_detail {
                            exit(window, cx);
                        } else {
                            view_back.update(cx, |this, cx| {
                                this.clear_subview(window, cx);
                            });
                        }
                        view.update(cx, |this, cx| {
                            this.clear_highlight();
                            this.focus_tab(window, cx);
                            cx.notify();
                        });
                    }
                });
                let root_click = Rc::clone(&return_to_section);
                let group_click = Rc::clone(&return_to_section);
                let section_click = return_to_section;
                vec![
                    Crumb::new("settings-breadcrumb-root", title.to_owned())
                        .on_click(move |window, cx| root_click(window, cx)),
                    Crumb::new("settings-breadcrumb-group", group)
                        .on_click(move |window, cx| group_click(window, cx)),
                    Crumb::new("settings-breadcrumb-section", section)
                        .on_click(move |window, cx| section_click(window, cx)),
                    Crumb::new("settings-breadcrumb-item", item_label),
                ]
            }
        } else if compact {
            vec![Crumb::new("settings-breadcrumb-section", section)]
        } else {
            let group_target = group_first_tab(tab, cx);
            let view_root = view.clone();
            let view_group = view;
            vec![
                Crumb::new("settings-breadcrumb-root", title.to_owned()).on_click(
                    move |window, cx| {
                        view_root.update(cx, |this, cx| {
                            this.select_tab(SettingsTab::Appearance, window, cx);
                            this.focus_tab(window, cx);
                            cx.notify();
                        });
                    },
                ),
                Crumb::new("settings-breadcrumb-group", group).on_click(move |window, cx| {
                    view_group.update(cx, |this, cx| {
                        this.select_tab(group_target, window, cx);
                        this.focus_tab(window, cx);
                        cx.notify();
                    });
                }),
                Crumb::new("settings-breadcrumb-section", section),
            ]
        };

        let system_actions = if tab == SettingsTab::About {
            super::about::render_header_actions(self, theme, cx)
        } else {
            Vec::new()
        };

        div()
            .id("settings-header")
            .h(HEADER_H)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .ps(metrics::SPACE_24, cx)
                    .pe(metrics::SPACE_12, cx)
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_8)
                    .child(
                        div().flex_1().min_w(px(0.)).overflow_hidden().child(
                            MonoBreadcrumb::new("settings-breadcrumb", breadcrumb_label, *theme)
                                .rtl(rtl)
                                .crumbs(crumbs),
                        ),
                    )
                    .children(system_actions)
                    .children(page.actions.take())
                    .child(
                        MonoButton::icon_only("settings-close", IconName::X, close.clone())
                            .variant(MonoButtonVariant::Secondary)
                            .size(ControlSize::Default)
                            .build(theme, cx)
                            .accessibility_label(close)
                            .on_click({
                                let state = state.clone();
                                move |_event, _window, cx| {
                                    state.update(cx, |state, cx| state.close_settings(cx));
                                }
                            }),
                    ),
            )
            .child(Divider::horizontal(*theme).tone(DividerTone::Default))
            .test_support()
    }
}
