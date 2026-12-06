//! General tab: appearance, language, startup, columns, and library roots.

use crate::state::WorkbenchState;
use gpui_kit::assets::IconName;
use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt};
use gpui_kit::component::select::{Select, SelectItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, Focusable as _, IntoElement, SharedString, Window, div, px,
};
use rv_core::{
    CORE_COLUMN_IDS, ColumnId, OPTIONAL_COLUMN_IDS, SettingsPatch, StartupSettings, ThemePreference,
};
use rv_i18n::{column_label, t};
use rv_ui_kit::components::MonoSwitch;
use rv_ui_kit::components::MonoToggleChip;
use rv_ui_kit::components::{
    FieldRow, InlineConfirm, MonoButton, MonoButtonSize, MonoButtonVariant, SectionHeader,
};
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;

use super::SettingsDialogView;
use rv_plugin_api::settings::segmented_tabs_with_icons;

/// Width of the language select (fits the longest native locale name).
const LOCALE_SELECT_W: gpui_kit::Pixels = px(196.);

#[derive(Clone)]
pub(super) struct LocaleChoice(pub rv_core::Locale);

impl SelectItem for LocaleChoice {
    type Value = rv_core::Locale;
    fn title(&self) -> SharedString {
        self.0.display_name().into()
    }
    fn value(&self) -> &Self::Value {
        &self.0
    }
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .id(SharedString::from(format!(
                "settings-locale-{}",
                self.0.code()
            )))
            .test_support()
            .aria_label(self.title())
            .child(self.title())
    }
}

/// Rows for the General tab. Each row is a direct scroll child so search can jump to it.
pub(super) fn render_rows(
    view: &mut SettingsDialogView,
    window: &mut Window,
    cx: &mut Context<SettingsDialogView>,
) -> Vec<AnyElement> {
    let state = view.state.clone();
    let (theme, settings_theme, rtl, restore, columns, auto_size, roots) = {
        let snapshot = state.read(cx);
        (
            snapshot.mono_theme(),
            snapshot.settings().theme,
            snapshot.is_rtl(),
            snapshot.settings().startup.restore_workspace,
            snapshot.visible_columns().to_vec(),
            snapshot.auto_size_columns(),
            snapshot.library_roots().to_vec(),
        )
    };
    let locale = state.read(cx).locale();
    let text = move |key: &str| rv_i18n::t(locale, key).to_owned();
    let highlighted = view.highlighted_item.clone();
    let mark = |id: &str| highlighted.as_deref() == Some(id);
    let mut rows = Vec::new();

    rows.push(
        SectionHeader::new(
            "settings-general-appearance",
            text("settings.general.appearanceGroup"),
            theme,
        )
        .into_any_element(),
    );
    view.reveal_row(&view.scroll, "theme", rows.len());
    let theme_state = state.clone();
    let appearance = segmented_tabs_with_icons(
        (
            "settings-theme-options",
            text("settings.general.appearance"),
        ),
        [
            (
                "settings-theme-system",
                text("shell.theme.system"),
                ThemePreference::System,
                Some(IconName::Monitor),
            ),
            (
                "settings-theme-light",
                text("shell.theme.light"),
                ThemePreference::Light,
                Some(IconName::Sun),
            ),
            (
                "settings-theme-dark",
                text("shell.theme.dark"),
                ThemePreference::Dark,
                Some(IconName::Moon),
            ),
        ],
        settings_theme,
        &theme,
        move |pref, cx| theme_state.update(cx, |state, cx| state.set_theme(pref, cx)),
    );
    rows.push(
        FieldRow::new("theme", text("settings.general.appearance"), theme)
            .hint(Some(text("settings.general.appearanceHint").into()))
            .highlighted(mark("theme"))
            .control(appearance)
            .into_any_element(),
    );

    if view.locale_select.read(cx).selected_value() != Some(&locale) {
        view.locale_select.update(cx, |select, cx| {
            select.set_selected_value(&locale, window, cx)
        });
    }
    let locale_body = div()
        .w(LOCALE_SELECT_W)
        .h(metrics::CONTROL_H_LG)
        .bg(if theme.is_dark {
            theme.bg
        } else {
            theme.bg_elev
        })
        .rounded(px(theme.radius_md))
        .hover(move |style| style.bg(theme.surface_menu_hover))
        .child(
            Select::new(&view.locale_select)
                .id("settings-locale-trigger")
                .appearance(false)
                .h(metrics::CONTROL_H_LG)
                .py(metrics::SPACE_0)
                .px(metrics::SPACE_10)
                .text_size(metrics::FONT_SIZE_MD)
                .text_color(theme.fg)
                .rounded(px(theme.radius_md))
                .border_1()
                .border_color(
                    if view
                        .locale_select
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                        && window.last_input_was_keyboard()
                    {
                        theme.focus
                    } else {
                        theme.input_border
                    },
                )
                .cursor_pointer()
                .accessibility_label(text("settings.general.language")),
        );
    view.reveal_row(&view.scroll, "language", rows.len());
    rows.push(
        FieldRow::new("language", text("settings.general.language"), theme)
            .hint(Some(text("settings.general.languageHint").into()))
            .highlighted(mark("language"))
            .control(locale_body)
            .into_any_element(),
    );
    if rtl {
        rows.push(
            div()
                .px(metrics::SPACE_24)
                .pt(metrics::SPACE_8)
                .child(
                    rv_ui_kit::components::AlertBanner::new(
                        "settings-rtl-notice",
                        rv_ui_kit::components::AlertTone::Cue,
                        t(locale, "settings.general.rtlNotice"),
                        "",
                        theme,
                    )
                    .compact(),
                )
                .into_any_element(),
        );
    }

    rows.push(
        SectionHeader::new(
            "settings-general-startup",
            text("settings.general.startupGroup"),
            theme,
        )
        .into_any_element(),
    );
    let restore_state = state.clone();
    view.reveal_row(&view.scroll, "restore", rows.len());
    rows.push(
        FieldRow::new("restore", text("settings.general.restore"), theme)
            .hint(Some(text("settings.general.restoreHint").into()))
            .highlighted(mark("restore"))
            .control(
                MonoSwitch::new("settings-restore-workspace", theme)
                    .checked(restore)
                    .accessibility_label(text("settings.general.restore"))
                    .on_click(move |checked, _window, cx| {
                        let checked = *checked;
                        restore_state.update(cx, |state, cx| {
                            state.patch_settings(
                                SettingsPatch {
                                    startup: Some(Some(StartupSettings {
                                        restore_workspace: checked,
                                    })),
                                    ..SettingsPatch::default()
                                },
                                cx,
                            );
                        });
                    }),
            )
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "columns", rows.len());
    rows.push(
        SectionHeader::new("columns", text("library.columns.label"), theme)
            .highlighted(mark("columns"))
            .into_any_element(),
    );
    rows.push(column_group(
        ColumnGroup {
            id: "settings-columns-default",
            title: text("library.columns.defaultGroup"),
            ids: &CORE_COLUMN_IDS,
            visible: &columns,
            locale,
            highlighted: mark("columns"),
        },
        &theme,
        state.clone(),
        cx,
    ));
    rows.push(column_group(
        ColumnGroup {
            id: "settings-columns-optional",
            title: text("library.columns.optionalGroup"),
            ids: &OPTIONAL_COLUMN_IDS,
            visible: &columns,
            locale,
            highlighted: mark("columns"),
        },
        &theme,
        state.clone(),
        cx,
    ));
    let auto_state = state.clone();
    let reset_state = state.clone();
    let auto_label = text("library.columns.autoSizeColumns");
    rows.push(
        FieldRow::new("settings-auto-size-columns-row", auto_label.clone(), theme)
            .highlighted(mark("columns"))
            .control(
                MonoSwitch::new("settings-auto-size-columns", theme)
                    .checked(auto_size)
                    .accessibility_label(auto_label)
                    .on_click(move |checked, _window, cx| {
                        let checked = *checked;
                        auto_state.update(cx, |state, cx| state.set_auto_size_columns(checked, cx));
                    }),
            )
            .into_any_element(),
    );
    rows.push(
        div()
            .flex_row_dir(cx)
            .items_center()
            .justify_end()
            .px(metrics::SPACE_24)
            .py(metrics::SPACE_12)
            .border_b(px(1.))
            .border_color(theme.border)
            .child(
                MonoButton::new(
                    "settings-reset-columns",
                    text("library.columns.resetDefaults"),
                )
                .variant(MonoButtonVariant::Ghost)
                .build(&theme, cx)
                .on_click(move |_event, _window, cx| {
                    reset_state.update(cx, |state, cx| state.reset_columns(cx));
                }),
            )
            .into_any_element(),
    );

    view.reveal_row(&view.scroll, "roots", rows.len());
    rows.push(
        SectionHeader::new("roots", t(locale, "settings.general.managedRoots"), theme)
            .highlighted(mark("roots"))
            .into_any_element(),
    );
    if roots.is_empty() {
        rows.push(
            div()
                .id("settings-roots-empty")
                .px(metrics::SPACE_24)
                .py(metrics::SPACE_14)
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg_3)
                .aria_label(t(locale, "settings.general.noManagedRoots"))
                .child(t(locale, "settings.general.noManagedRoots"))
                .test_support()
                .into_any_element(),
        );
    } else {
        for (index, root) in roots.iter().enumerate() {
            let path = root.path.clone();
            let armed = view
                .armed_root
                .as_ref()
                .is_some_and(|(armed, _)| armed == &path);
            let focus = window
                .use_keyed_state(format!("settings-root-confirm-{path}"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone();
            let item_id = format!("root-{index}");
            view.reveal_row(&view.scroll, &item_id, rows.len());
            rows.push(
                FieldRow::new(item_id, root.path.clone(), theme)
                    .hint(root.last_scan_at.clone().map(SharedString::from))
                    .highlighted(mark(&format!("root-{index}")))
                    .control(
                        InlineConfirm::new(
                            format!("settings-remove-root-{index}"),
                            t(locale, "settings.general.removeRootPrompt"),
                            &focus,
                            theme,
                        )
                        .armed(armed)
                        .trigger(
                            text("settings.general.removeRoot"),
                            Some(format!("{} {path}", text("settings.general.removeRoot")).into()),
                        )
                        .confirm_button(
                            SharedString::from(format!("settings-remove-root-confirm-{index}")),
                            text("shell.confirm"),
                            Some(format!("{} {path}", text("shell.confirm")).into()),
                        )
                        .cancel_button(
                            SharedString::from(format!("settings-remove-root-cancel-{index}")),
                            text("shell.quit.cancel"),
                        )
                        .on_arm({
                            let path = path.clone();
                            cx.listener(move |this, _event, _window, cx| {
                                this.armed_root = Some((path.clone(), focus.clone()));
                                cx.notify();
                            })
                        })
                        .on_confirm(cx.listener(move |this, _event, window, cx| {
                            if this
                                .armed_root
                                .as_ref()
                                .is_some_and(|(armed, _)| armed == &path)
                            {
                                this.armed_root = None;
                                this.focus_tab(window, cx);
                                this.state
                                    .update(cx, |state, cx| state.remove_root(path.clone(), cx));
                                cx.notify();
                            }
                        }))
                        .on_cancel(cx.listener(
                            |this, _event, _window, cx| {
                                this.armed_root = None;
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
            );
        }
    }
    rows
}

struct ColumnGroup<'a> {
    id: &'static str,
    title: String,
    ids: &'a [ColumnId],
    visible: &'a [ColumnId],
    locale: rv_core::Locale,
    highlighted: bool,
}

fn column_group(
    group: ColumnGroup<'_>,
    theme: &MonoTheme,
    state: Entity<WorkbenchState>,
    cx: &App,
) -> AnyElement {
    let ColumnGroup {
        id,
        title,
        ids,
        visible,
        locale,
        highlighted,
    } = group;
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .px(metrics::SPACE_24)
        .py(metrics::SPACE_12)
        .border_b(px(1.))
        .border_color(theme.border)
        .when(highlighted, |this| {
            this.bg(theme.accent_soft).border_color(theme.accent)
        })
        .child(
            div()
                .text_size(metrics::FONT_SIZE_SM)
                .text_color(theme.fg)
                .child(title),
        )
        .child(
            div()
                .flex_row_dir(cx)
                .flex_wrap()
                .gap_1()
                .children(ids.iter().copied().map(|column| {
                    let active = visible.contains(&column);
                    let state = state.clone();
                    MonoToggleChip::new(
                        format!("settings-column-{}", column.as_str()),
                        column_label(locale, column).to_owned(),
                    )
                    .selected(active)
                    .size(MonoButtonSize::Xs)
                    .build_base(theme)
                    .on_click(move |_event, _window, cx| {
                        state.update(cx, |state, cx| state.toggle_column(column, cx));
                    })
                })),
        )
        .test_support()
        .into_any_element()
}
