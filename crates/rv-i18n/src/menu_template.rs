//! Application menu tree for native OS menu bars (macOS) and in-window `MonoAppMenuBar` (Windows/Linux).

use crate::menu_copy::menu_copy;
use rv_core::{
    LOCALE_DISPLAY_NAMES, Locale, MenuAction, PlaybackMode, SUPPORTED_LOCALES, SupportedPlatform,
    ThemePreference,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplicationMenuState {
    pub locale: Locale,
    pub theme: ThemePreference,
    pub playback_mode: PlaybackMode,
    pub dsp_enabled: bool,
    pub platform: SupportedPlatform,
    pub is_dev: bool,
    pub editing_layout: bool,
    pub library_mounted: bool,
    pub active_worklist_is_watched: bool,
    pub welcome_active: bool,
}

impl Default for ApplicationMenuState {
    fn default() -> Self {
        Self {
            locale: Locale::EnUs,
            theme: ThemePreference::System,
            playback_mode: PlaybackMode::Sequential,
            dsp_enabled: true,
            platform: rv_core::current_platform(),
            is_dev: false,
            editing_layout: false,
            library_mounted: true,
            active_worklist_is_watched: false,
            welcome_active: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuRole {
    Services,
    Hide,
    HideOthers,
    Unhide,
    Quit,
    Close,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Reload,
    ToggleDevTools,
    ToggleFullscreen,
    Minimize,
    Zoom,
    Front,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTemplateEntry {
    Action {
        action: MenuAction,
        label: &'static str,
        accelerator: Option<&'static str>,
        enabled: bool,
    },
    Radio {
        action: MenuAction,
        label: &'static str,
        checked: bool,
    },
    Checkbox {
        action: MenuAction,
        label: &'static str,
        accelerator: Option<&'static str>,
        checked: bool,
        enabled: bool,
    },
    Role {
        role: MenuRole,
        label: &'static str,
    },
    Separator,
    Submenu {
        label: &'static str,
        items: Vec<MenuTemplateEntry>,
    },
}

fn action(
    action: MenuAction,
    label: &'static str,
    accelerator: Option<&'static str>,
    enabled: bool,
) -> MenuTemplateEntry {
    MenuTemplateEntry::Action {
        action,
        label,
        accelerator,
        enabled,
    }
}

fn radio(action: MenuAction, label: &'static str, checked: bool) -> MenuTemplateEntry {
    MenuTemplateEntry::Radio {
        action,
        label,
        checked,
    }
}

fn role(role: MenuRole, label: &'static str) -> MenuTemplateEntry {
    MenuTemplateEntry::Role { role, label }
}

fn submenu(label: &'static str, items: Vec<MenuTemplateEntry>) -> MenuTemplateEntry {
    MenuTemplateEntry::Submenu { label, items }
}

fn checkbox(
    action: MenuAction,
    label: &'static str,
    accelerator: Option<&'static str>,
    checked: bool,
    enabled: bool,
) -> MenuTemplateEntry {
    MenuTemplateEntry::Checkbox {
        action,
        label,
        accelerator,
        checked,
        enabled,
    }
}

pub fn build_application_menu_template(state: ApplicationMenuState) -> Vec<MenuTemplateEntry> {
    use MenuAction as A;
    use MenuRole as R;
    use MenuTemplateEntry::Separator as Sep;

    let copy = menu_copy(state.locale);
    let is_mac = state.platform == SupportedPlatform::Darwin;
    let wb = !state.welcome_active;
    let lib = state.library_mounted && wb;
    let custom_lib = lib && !state.active_worklist_is_watched;

    let mut template = Vec::with_capacity(7);
    if is_mac {
        template.push(submenu(
            copy.app_name,
            vec![
                action(A::SettingsAbout, copy.about, None, true),
                Sep,
                action(A::SettingsGeneral, copy.settings, Some("CmdOrCtrl+,"), true),
                Sep,
                role(R::Services, copy.services),
                Sep,
                role(R::Hide, copy.hide),
                role(R::HideOthers, copy.hide_others),
                role(R::Unhide, copy.unhide),
                Sep,
                role(R::Quit, copy.quit),
            ],
        ));
    }

    let mut file_items = vec![
        action(
            A::ImportFolder,
            copy.add_folder,
            Some("CmdOrCtrl+O"),
            custom_lib,
        ),
        action(
            A::ImportFiles,
            copy.add_files,
            Some("CmdOrCtrl+Shift+O"),
            custom_lib,
        ),
        action(A::ImportCue, copy.add_cue, None, custom_lib),
        Sep,
        action(A::WorklistNew, copy.new_list, Some("CmdOrCtrl+N"), lib),
        action(A::WorklistNewWatched, copy.new_watched_list, None, lib),
        action(A::WorklistRename, copy.rename_list, None, lib),
        action(A::WorklistDuplicate, copy.duplicate_list, None, custom_lib),
        action(A::WorklistDelete, copy.delete_list, None, lib),
        Sep,
    ];
    if is_mac {
        file_items.push(role(R::Close, copy.close_window));
    } else {
        file_items.extend([
            action(A::SettingsGeneral, copy.settings, Some("CmdOrCtrl+,"), true),
            Sep,
            role(R::Quit, copy.quit),
        ]);
    }
    template.push(submenu(copy.file, file_items));

    template.push(submenu(
        copy.edit,
        vec![
            role(R::Undo, copy.undo),
            role(R::Redo, copy.redo),
            Sep,
            role(R::Cut, copy.cut),
            role(R::Copy, copy.copy),
            role(R::Paste, copy.paste),
            role(R::SelectAll, copy.select_all),
            Sep,
            action(
                A::EditUndo,
                copy.undo_tag_edit,
                Some("CmdOrCtrl+Shift+Z"),
                wb,
            ),
            action(
                A::WorklistRemoveSelected,
                copy.remove_selected,
                None,
                custom_lib,
            ),
            Sep,
            action(
                A::LibraryFocusSearch,
                copy.find_in_library,
                Some("CmdOrCtrl+F"),
                wb,
            ),
            action(
                A::DialogCommandPalette,
                copy.command_palette,
                Some("CmdOrCtrl+Shift+P"),
                wb,
            ),
        ],
    ));

    template.push(submenu(
        copy.audio,
        vec![
            action(A::PlaybackToggle, copy.play_pause, None, wb),
            action(A::PlaybackStop, copy.stop, None, wb),
            action(A::PlaybackPrev, copy.prev_track, None, wb),
            action(A::PlaybackNext, copy.next_track, None, wb),
            Sep,
            submenu(
                copy.playback_order,
                [
                    (
                        A::PlaybackModeSequential,
                        copy.mode_sequential,
                        PlaybackMode::Sequential,
                    ),
                    (
                        A::PlaybackModeRepeatAll,
                        copy.mode_repeat_all,
                        PlaybackMode::RepeatAll,
                    ),
                    (
                        A::PlaybackModeRepeatOne,
                        copy.mode_repeat_one,
                        PlaybackMode::RepeatOne,
                    ),
                    (
                        A::PlaybackModeShuffle,
                        copy.mode_shuffle,
                        PlaybackMode::Shuffle,
                    ),
                ]
                .map(|(act, lbl, mode)| radio(act, lbl, state.playback_mode == mode))
                .into(),
            ),
            Sep,
            action(A::PlaybackToggleMute, copy.toggle_mute, None, wb),
            Sep,
            action(A::AudioDspWindow, copy.dsp_window, Some("CmdOrCtrl+D"), wb),
            checkbox(
                A::AudioToggleDsp,
                copy.enable_dsp,
                Some("CmdOrCtrl+Alt+D"),
                state.dsp_enabled,
                wb,
            ),
        ],
    ));

    let mut view_items = vec![
        checkbox(
            A::ViewToggleEditLayout,
            copy.edit_layout,
            None,
            state.editing_layout,
            wb,
        ),
        action(
            A::ViewResetLayout,
            copy.reset_layout,
            None,
            wb && state.editing_layout,
        ),
        Sep,
        submenu(
            copy.appearance,
            [
                (
                    A::ViewThemeSystem,
                    copy.theme_system,
                    ThemePreference::System,
                ),
                (A::ViewThemeLight, copy.theme_light, ThemePreference::Light),
                (A::ViewThemeDark, copy.theme_dark, ThemePreference::Dark),
            ]
            .map(|(act, lbl, theme)| radio(act, lbl, state.theme == theme))
            .into(),
        ),
        submenu(
            copy.language,
            SUPPORTED_LOCALES
                .into_iter()
                .map(|locale| {
                    let act = match locale {
                        Locale::EnUs => A::ViewLocaleEnUS,
                        Locale::ZhHans => A::ViewLocaleZhHans,
                        Locale::ZhHantHk => A::ViewLocaleZhHantHK,
                        Locale::ZhHantTw => A::ViewLocaleZhHantTW,
                        Locale::Ja => A::ViewLocaleJa,
                        Locale::Ko => A::ViewLocaleKo,
                        Locale::Ar => A::ViewLocaleAr,
                        Locale::Es => A::ViewLocaleEs,
                        Locale::Fr => A::ViewLocaleFr,
                        Locale::Ru => A::ViewLocaleRu,
                    };
                    let label = LOCALE_DISPLAY_NAMES
                        .iter()
                        .find_map(|&(c, name)| (c == locale).then_some(name))
                        .unwrap_or(locale.display_name());
                    radio(act, label, state.locale == locale)
                })
                .collect(),
        ),
        Sep,
    ];
    if state.is_dev {
        view_items.extend([
            role(R::Reload, copy.reload),
            role(R::ToggleDevTools, copy.dev_tools),
            Sep,
        ]);
    }
    view_items.push(role(R::ToggleFullscreen, copy.toggle_fullscreen));
    template.push(submenu(copy.view, view_items));

    let mut window_items = vec![role(R::Minimize, copy.minimize), role(R::Zoom, copy.zoom)];
    if is_mac {
        window_items.extend([Sep, role(R::Front, copy.front)]);
    } else {
        window_items.push(role(R::Close, copy.close_window));
    }
    template.push(submenu(copy.window_menu, window_items));

    let mut help_items = vec![action(
        A::HelpWelcomeWalkthrough,
        copy.welcome_walkthrough,
        None,
        true,
    )];
    if !is_mac {
        help_items.extend([Sep, action(A::SettingsAbout, copy.about, None, true)]);
    }
    template.push(submenu(copy.help, help_items));
    template
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_action(items: &[MenuTemplateEntry], wanted: MenuAction) -> Option<&MenuTemplateEntry> {
        for item in items {
            match item {
                MenuTemplateEntry::Action { action, .. } if *action == wanted => return Some(item),
                MenuTemplateEntry::Submenu { items, .. } => {
                    if let Some(found) = find_action(items, wanted) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn find_checkbox(
        items: &[MenuTemplateEntry],
        action: MenuAction,
    ) -> Option<&MenuTemplateEntry> {
        for item in items {
            match item {
                MenuTemplateEntry::Checkbox { action: id, .. } if *id == action => {
                    return Some(item);
                }
                MenuTemplateEntry::Submenu { items, .. } => {
                    if let Some(found) = find_checkbox(items, action) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn audio_dsp_menu_and_cross_platform_top_level_fork_hold() {
        for platform in [
            SupportedPlatform::Darwin,
            SupportedPlatform::Linux,
            SupportedPlatform::Win32,
        ] {
            let template = build_application_menu_template(ApplicationMenuState {
                locale: Locale::ZhHans,
                theme: ThemePreference::System,
                playback_mode: PlaybackMode::Sequential,
                dsp_enabled: true,
                platform,
                is_dev: true,
                editing_layout: true,
                library_mounted: true,
                active_worklist_is_watched: false,
                welcome_active: false,
            });
            for (action, accelerator) in [
                (MenuAction::DialogCommandPalette, Some("CmdOrCtrl+Shift+P")),
                (MenuAction::AudioDspWindow, Some("CmdOrCtrl+D")),
                (MenuAction::HelpWelcomeWalkthrough, None),
            ] {
                match find_action(&template, action) {
                    Some(MenuTemplateEntry::Action {
                        accelerator: actual,
                        enabled,
                        ..
                    }) => {
                        assert_eq!(*actual, accelerator, "{platform:?} {action:?}");
                        assert!(*enabled, "{platform:?} {action:?} enabled");
                    }
                    other => panic!("missing action {action:?} on {platform:?}: {other:?}"),
                }
            }
            match find_checkbox(&template, MenuAction::AudioToggleDsp) {
                Some(MenuTemplateEntry::Checkbox {
                    accelerator,
                    checked,
                    enabled,
                    ..
                }) => {
                    assert_eq!(*accelerator, Some("CmdOrCtrl+Alt+D"));
                    assert!(*checked);
                    assert!(*enabled);
                }
                other => panic!("missing AudioToggleDsp on {platform:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn watched_folder_worklist_locks_manual_add_and_remove_in_menu() {
        let watched = build_application_menu_template(ApplicationMenuState {
            active_worklist_is_watched: true,
            ..Default::default()
        });
        for locked in [
            MenuAction::ImportFolder,
            MenuAction::ImportFiles,
            MenuAction::ImportCue,
            MenuAction::WorklistRemoveSelected,
        ] {
            match find_action(&watched, locked) {
                Some(MenuTemplateEntry::Action { enabled, .. }) => {
                    assert!(
                        !*enabled,
                        "{locked:?} must be disabled on watched-folder playlist"
                    );
                }
                other => panic!("missing {locked:?}: {other:?}"),
            }
        }
    }
}
