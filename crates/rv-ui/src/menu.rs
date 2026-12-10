//! Application menus built from [`rv_i18n::build_application_menu_template`].

use crate::actions::{self, CloseWindow, OpenPlugin, QuitApp, RunPluginCommand};
use crate::plugins::PluginRegistry;
use crate::state::WorkbenchState;
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{App, Menu, MenuItem, OsAction, SharedString, SystemMenuType};
use rv_core::{MenuAction, current_platform};
use rv_i18n::{
    ApplicationMenuState, MenuRole, MenuTemplateEntry, build_application_menu_template, menu_copy,
    t,
};
use rv_plugin_api::NativeMenuSlot;

/// Height reserved for the in-window menu bar on non-macOS platforms (0 on macOS).
pub const IN_WINDOW_MENU_HEIGHT: f32 = if cfg!(target_os = "macos") { 0. } else { 28. };

/// Convert the i18n menu template into GPUI menus for the current workbench.
pub(crate) fn build_gpui_menus(state: ApplicationMenuState<'_>, cx: &App) -> Vec<Menu> {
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
                .position(|item| match item {
                    MenuTemplateEntry::Action {
                        action: MenuAction::WorklistRemoveSelected,
                        ..
                    } => label == copy.edit,
                    MenuTemplateEntry::Submenu { label: child, .. } => {
                        label == copy.view && *child == copy.filter
                    }
                    _ => false,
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
                let submenu = Menu::new(copy.plugins).items(plugins);
                if !submenu.items.is_empty() {
                    menu.items.insert(index, MenuItem::submenu(submenu));
                }
            }
            Some(menu)
        })
        .collect()
}

/// Replace the process menu bar from the workbench's locale, theme, and columns.
pub fn sync_app_menus(state: &WorkbenchState, cx: &mut App) {
    let menus = build_gpui_menus(state.menu_state(), cx);
    cx.set_menus(menus);
    #[cfg(not(target_os = "macos"))]
    if let Some(menus) = cx.get_menus() {
        gpui_kit::base::GlobalState::global_mut(cx).set_app_menus(menus);
        cx.set_global(InWindowMenusChanged);
    }
}

#[cfg(not(target_os = "macos"))]
struct InWindowMenusChanged;

#[cfg(not(target_os = "macos"))]
impl gpui_kit::Global for InWindowMenusChanged {}

#[cfg(not(target_os = "macos"))]
pub(crate) fn in_window_menu(
    window: &mut gpui_kit::Window,
    cx: &mut App,
) -> impl gpui_kit::IntoElement {
    use gpui_kit::component::menu::AppMenuBar;
    use gpui_kit::prelude::*;
    use gpui_kit::{Entity, Subscription, TestSupportExt, div, px};

    struct WindowMenu {
        bar: Entity<AppMenuBar>,
        _menus: Subscription,
    }

    let menu = window.use_keyed_state("workbench-menu-bar", cx, |_, cx| WindowMenu {
        bar: AppMenuBar::new(cx),
        _menus: cx.observe_global::<InWindowMenusChanged>(|this: &mut WindowMenu, cx| {
            this.bar.update(cx, |bar, cx| bar.reload(cx));
        }),
    });
    div()
        .id("app-menu-frame")
        .h(px(IN_WINDOW_MENU_HEIGHT))
        .flex_shrink_0()
        .child(menu.read(cx).bar.clone())
        .test_support()
}

/// Menu snapshot the shell uses for the current platform.
pub fn menu_state_for(state: &WorkbenchState) -> ApplicationMenuState<'_> {
    state.menu_state()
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

/// Platform the menu builder should use when the caller does not override it.
pub fn host_platform() -> rv_core::SupportedPlatform {
    current_platform()
}
