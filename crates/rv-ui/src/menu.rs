//! Application menus built from [`rv_i18n::build_application_menu_template`].

use crate::actions::{self, CloseWindow, OpenPlugin, QuitApp, RunPluginCommand};
use crate::plugins::PluginRegistry;
use crate::state::WorkbenchState;
use gpui_kit::base::TestSupportExt;
use gpui_kit::base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Entity, IntoElement, Menu, MenuItem, OsAction, Pixels, SharedString, SystemMenuType,
    Window, div, px,
};
use rv_components::{MonoAppMenu, MonoAppMenuBar, MonoPopupMenuItem, MonoSubmenu};
use rv_core::MenuAction;
use rv_i18n::{
    ApplicationMenuState, MenuRole, MenuTemplateEntry, build_application_menu_template, menu_copy,
    t,
};
use rv_plugin_api::NativeMenuSlot;

/// Height of the cross-platform `MonoAppMenuBar` when mounted in-window (Win32 / Linux).
pub const IN_WINDOW_MENU_BAR_HEIGHT_PX: f32 = 28.;
/// Compile-time default height reserved for the in-window menu bar (0 on macOS, 28 on Win/Linux).
pub const IN_WINDOW_MENU_HEIGHT: f32 = if cfg!(target_os = "macos") {
    0.
} else {
    IN_WINDOW_MENU_BAR_HEIGHT_PX
};
const IN_WINDOW_MENU_H: Pixels = px(IN_WINDOW_MENU_BAR_HEIGHT_PX);

/// Convert the i18n menu template into GPUI menus for the current workbench.
pub(crate) fn build_gpui_menus(state: ApplicationMenuState, cx: &App) -> Vec<Menu> {
    let copy = menu_copy(state.locale);
    let registry = PluginRegistry::global(cx);
    build_application_menu_template(state)
        .into_iter()
        .filter_map(|entry| {
            let MenuTemplateEntry::Submenu { label, items } = entry else {
                return None;
            };
            let index = items
                .iter()
                .position(|item| {
                    matches!(
                        item,
                        MenuTemplateEntry::Action {
                            action: MenuAction::WorklistRemoveSelected,
                            ..
                        } if label == copy.edit
                    )
                })
                .unwrap_or(items.len());
            let mut menu = Menu::new(label).items(items.into_iter().map(menu_item));
            if label == copy.edit {
                let commands = registry.commands();
                let commands = commands
                    .into_iter()
                    .filter(|(_, command)| {
                        !command.hidden && command.native_menu == Some(NativeMenuSlot::Edit)
                    })
                    .map(|(plugin, command)| {
                        MenuItem::action(
                            t(state.locale, command.label_key),
                            RunPluginCommand {
                                plugin: plugin.to_owned(),
                                command: command.id.to_owned(),
                            },
                        )
                        .disabled(state.welcome_active)
                    });
                menu.items.splice(index..index, commands);
            } else if label == copy.view {
                let plugins = registry.all_launchers().into_iter().map(|entry| {
                    let manifest = entry.manifest();
                    MenuItem::action(
                        t(state.locale, manifest.name_key),
                        OpenPlugin {
                            plugin: manifest.id.to_owned(),
                        },
                    )
                    .disabled(state.welcome_active)
                });
                let submenu = Menu::new(t(state.locale, "shell.dock.emptyHint")).items(plugins);
                if !submenu.items.is_empty() {
                    let insert_at = menu
                        .items
                        .iter()
                        .position(|item| matches!(item, MenuItem::Separator))
                        .map_or(menu.items.len(), |sep| sep + 1);
                    menu.items.insert(insert_at, MenuItem::submenu(submenu));
                }
            }
            Some(menu)
        })
        .collect()
}

/// Replace the process menu bar from the workbench's locale, theme, and DSP state.
pub fn sync_app_menus(state: &WorkbenchState, cx: &mut App) {
    let menus = build_gpui_menus(state.menu_state(), cx);
    cx.set_menus(menus);
    if let Some(menus) = cx.get_menus() {
        gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(menus);
        cx.set_global(InWindowMenusChanged);
    }
}

struct InWindowMenusChanged;

impl gpui_kit::Global for InWindowMenusChanged {}

pub(crate) fn in_window_menu(
    state: &Entity<WorkbenchState>,
    _window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let theme = state.read(cx).mono_theme();
    let menus: Vec<MonoAppMenu> = cx
        .get_menus()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(idx, menu)| {
            let prefix = format!("app-menu-{idx}");
            let mut app_menu = MonoAppMenu::new(prefix.clone(), menu.name);
            for (item_idx, item) in menu.items.into_iter().enumerate() {
                let id = format!("{prefix}-item-{item_idx}");
                app_menu = match item {
                    gpui_kit::OwnedMenuItem::Separator => app_menu.separator(),
                    gpui_kit::OwnedMenuItem::SystemMenu(_) => app_menu,
                    gpui_kit::OwnedMenuItem::Submenu(sub) => {
                        app_menu.submenu(build_owned_submenu(&id, sub, theme))
                    }
                    gpui_kit::OwnedMenuItem::Action {
                        name,
                        action,
                        checked,
                        disabled,
                        ..
                    } => app_menu.item(
                        MonoPopupMenuItem::new(id, name, theme)
                            .checked(checked)
                            .disabled(disabled)
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(action.boxed_clone(), cx);
                            }),
                    ),
                };
            }
            app_menu
        })
        .collect();
    div()
        .id("app-menu-frame")
        .h(IN_WINDOW_MENU_H)
        .w_full()
        .flex_shrink_0()
        .child(MonoAppMenuBar::new("app-menu-bar", theme).menus(menus))
        .test_support()
}

fn build_owned_submenu(
    prefix: &str,
    sub: gpui_kit::OwnedMenu,
    theme: rv_ui_kit::theme::MonoTheme,
) -> MonoSubmenu {
    let mut sub_menu = MonoSubmenu::new(sub.name);
    for (idx, item) in sub.items.into_iter().enumerate() {
        let id = format!("{prefix}-item-{idx}");
        sub_menu = match item {
            gpui_kit::OwnedMenuItem::Separator => sub_menu.separator(),
            gpui_kit::OwnedMenuItem::SystemMenu(_) => sub_menu,
            gpui_kit::OwnedMenuItem::Submenu(child) => {
                sub_menu.submenu(build_owned_submenu(&id, child, theme))
            }
            gpui_kit::OwnedMenuItem::Action {
                name,
                action,
                checked,
                disabled,
                ..
            } => sub_menu.item(
                MonoPopupMenuItem::new(id, name, theme)
                    .checked(checked)
                    .disabled(disabled)
                    .on_click(move |_, window, cx| {
                        window.dispatch_action(action.boxed_clone(), cx);
                    }),
            ),
        };
    }
    sub_menu
}

fn menu_item(entry: MenuTemplateEntry) -> MenuItem {
    match entry {
        MenuTemplateEntry::Separator => MenuItem::separator(),
        MenuTemplateEntry::Submenu { label, items } => {
            MenuItem::submenu(Menu::new(label).items(items.into_iter().map(menu_item)))
        }
        MenuTemplateEntry::Action {
            action,
            label,
            enabled,
            ..
        } => actions::menu_item_for(action, label, false, enabled),
        MenuTemplateEntry::Radio {
            action,
            label,
            checked,
            ..
        } => actions::menu_item_for(action, label, checked, true),
        MenuTemplateEntry::Checkbox {
            action,
            label,
            checked,
            enabled,
            ..
        } => actions::menu_item_for(action, label, checked, enabled),
        MenuTemplateEntry::Role { role, label } => role_item(role, label),
    }
}

fn role_item(role: MenuRole, label: &'static str) -> MenuItem {
    let label: SharedString = label.into();
    match role {
        MenuRole::Quit => MenuItem::action(label, QuitApp),
        MenuRole::Close => MenuItem::action(label, CloseWindow),
        MenuRole::Services => MenuItem::os_submenu(label, SystemMenuType::Services),
        MenuRole::Hide => MenuItem::action(label, actions::HideApp),
        MenuRole::HideOthers => MenuItem::action(label, actions::HideOthers),
        MenuRole::Unhide => MenuItem::action(label, actions::UnhideOthers),
        MenuRole::Minimize => MenuItem::action(label, actions::MinimizeWindow),
        MenuRole::Zoom => MenuItem::action(label, actions::ZoomWindow),
        MenuRole::ToggleFullscreen => MenuItem::action(label, actions::ToggleFullscreen),
        MenuRole::Front => MenuItem::action(label, actions::FrontApp),
        MenuRole::Reload => MenuItem::action(label, actions::ReloadWindow),
        MenuRole::ToggleDevTools => MenuItem::action(label, actions::ToggleDevTools),
        MenuRole::Cut => MenuItem::os_action(label, Cut, OsAction::Cut),
        MenuRole::Copy => MenuItem::os_action(label, Copy, OsAction::Copy),
        MenuRole::Paste => MenuItem::os_action(label, Paste, OsAction::Paste),
        MenuRole::SelectAll => MenuItem::os_action(label, SelectAll, OsAction::SelectAll),
        MenuRole::Undo => MenuItem::os_action(label, Undo, OsAction::Undo),
        MenuRole::Redo => MenuItem::os_action(label, Redo, OsAction::Redo),
    }
}

/// Every [`MenuAction`] reachable from a built menu.
pub fn collect_menu_actions(menus: &[Menu]) -> Vec<MenuAction> {
    let mut found = Vec::new();
    for menu in menus {
        collect_items(&menu.items, &mut found);
    }
    found
}

fn collect_items(items: &[MenuItem], found: &mut Vec<MenuAction>) {
    for item in items {
        match item {
            MenuItem::Separator | MenuItem::SystemMenu(_) => {}
            MenuItem::Submenu(menu) => collect_items(&menu.items, found),
            MenuItem::Action { action, .. } => {
                if let Some(menu_action) = actions::menu_action_of(action.as_ref()) {
                    found.push(menu_action);
                }
            }
        }
    }
}
