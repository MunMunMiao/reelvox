//! Application menu tree mapped from `buildApplicationMenuTemplate`.

use crate::menu_copy::menu_copy;
use rv_core::{
    CORE_COLUMN_IDS, ColumnId, LOCALE_DISPLAY_NAMES, Locale, MenuAction, PlaybackMode,
    SUPPORTED_LOCALES, SupportedPlatform, ThemePreference,
};
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplicationMenuState<'a> {
    pub locale: Locale,
    pub theme: ThemePreference,
    pub playback_mode: PlaybackMode,
    pub visible_columns: Option<&'a [ColumnId]>,
    pub platform: SupportedPlatform,
    pub is_dev: bool,
    pub editing_layout: bool,
    pub library_mounted: bool,
    pub welcome_active: bool,
}

impl Default for ApplicationMenuState<'_> {
    fn default() -> Self {
        Self {
            locale: Locale::EnUs,
            theme: ThemePreference::System,
            playback_mode: PlaybackMode::Sequential,
            visible_columns: None,
            platform: rv_core::current_platform(),
            is_dev: false,
            editing_layout: false,
            library_mounted: true,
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

const COLUMN_MENU_ITEMS: [(ColumnId, MenuAction); 16] = [
    (ColumnId::Title, MenuAction::ViewColumnToggleTitle),
    (ColumnId::Artist, MenuAction::ViewColumnToggleArtist),
    (ColumnId::Album, MenuAction::ViewColumnToggleAlbum),
    (
        ColumnId::AlbumArtist,
        MenuAction::ViewColumnToggleAlbumArtist,
    ),
    (ColumnId::Genre, MenuAction::ViewColumnToggleGenre),
    (ColumnId::TrackNo, MenuAction::ViewColumnToggleTrackNo),
    (ColumnId::DiscNo, MenuAction::ViewColumnToggleDiscNo),
    (ColumnId::Year, MenuAction::ViewColumnToggleYear),
    (ColumnId::Format, MenuAction::ViewColumnToggleFormat),
    (ColumnId::Duration, MenuAction::ViewColumnToggleDuration),
    (ColumnId::Cover, MenuAction::ViewColumnToggleCover),
    (ColumnId::SampleSpec, MenuAction::ViewColumnToggleSampleSpec),
    (ColumnId::Bitrate, MenuAction::ViewColumnToggleBitrate),
    (ColumnId::Size, MenuAction::ViewColumnToggleSize),
    (ColumnId::Path, MenuAction::ViewColumnTogglePath),
    (ColumnId::AddedAt, MenuAction::ViewColumnToggleAddedAt),
];

const FORMAT_FILTER_MENU_ITEMS: [(&str, MenuAction); 8] = [
    ("FLAC", MenuAction::ViewFilterFormatFlac),
    ("MP3", MenuAction::ViewFilterFormatMp3),
    ("M4A", MenuAction::ViewFilterFormatM4a),
    ("AAC", MenuAction::ViewFilterFormatAac),
    ("OPUS", MenuAction::ViewFilterFormatOpus),
    ("WAV", MenuAction::ViewFilterFormatWav),
    ("OGG", MenuAction::ViewFilterFormatOgg),
    ("AIFF", MenuAction::ViewFilterFormatAiff),
];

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

pub fn build_application_menu_template(state: ApplicationMenuState<'_>) -> Vec<MenuTemplateEntry> {
    let copy = menu_copy(state.locale);
    let is_mac = state.platform == SupportedPlatform::Darwin;
    let workbench_enabled = !state.welcome_active;
    let library_enabled = state.library_mounted && !state.welcome_active;
    let listed: Vec<ColumnId> = state
        .visible_columns
        .map(<[ColumnId]>::to_vec)
        .unwrap_or_else(|| CORE_COLUMN_IDS.to_vec());
    let mut seen = HashSet::new();
    let unique_active: Vec<ColumnId> = listed
        .into_iter()
        .filter(|column| seen.insert(*column))
        .collect();

    let mut template = Vec::new();
    if is_mac {
        template.push(MenuTemplateEntry::Submenu {
            label: copy.app_name,
            items: vec![
                action(MenuAction::SettingsAbout, copy.about, None, true),
                MenuTemplateEntry::Separator,
                action(
                    MenuAction::SettingsGeneral,
                    copy.settings,
                    Some("CmdOrCtrl+,"),
                    true,
                ),
                action(
                    MenuAction::SettingsPlayback,
                    copy.playback_settings,
                    None,
                    true,
                ),
                MenuTemplateEntry::Separator,
                role(MenuRole::Services, copy.services),
                MenuTemplateEntry::Separator,
                role(MenuRole::Hide, copy.hide),
                role(MenuRole::HideOthers, copy.hide_others),
                role(MenuRole::Unhide, copy.unhide),
                MenuTemplateEntry::Separator,
                role(MenuRole::Quit, copy.quit),
            ],
        });
    }

    let mut file_items = vec![
        action(
            MenuAction::ImportFolder,
            copy.add_folder,
            Some("CmdOrCtrl+O"),
            workbench_enabled,
        ),
        action(
            MenuAction::ImportFiles,
            copy.add_files,
            Some("CmdOrCtrl+Shift+O"),
            workbench_enabled,
        ),
        action(MenuAction::ImportCue, copy.add_cue, None, workbench_enabled),
        MenuTemplateEntry::Separator,
        action(
            MenuAction::WorklistNew,
            copy.new_list,
            Some("CmdOrCtrl+N"),
            library_enabled,
        ),
        action(
            MenuAction::WorklistRename,
            copy.rename_list,
            None,
            library_enabled,
        ),
        action(
            MenuAction::WorklistDuplicate,
            copy.duplicate_list,
            None,
            library_enabled,
        ),
        action(
            MenuAction::WorklistDelete,
            copy.delete_list,
            None,
            library_enabled,
        ),
        MenuTemplateEntry::Separator,
    ];
    if is_mac {
        file_items.push(role(MenuRole::Close, copy.close_window));
    } else {
        file_items.extend([
            action(
                MenuAction::SettingsGeneral,
                copy.settings,
                Some("CmdOrCtrl+,"),
                true,
            ),
            action(
                MenuAction::SettingsPlayback,
                copy.playback_settings,
                None,
                true,
            ),
            MenuTemplateEntry::Separator,
            role(MenuRole::Quit, copy.quit),
        ]);
    }
    template.push(MenuTemplateEntry::Submenu {
        label: copy.file,
        items: file_items,
    });

    template.push(MenuTemplateEntry::Submenu {
        label: copy.edit,
        items: vec![
            role(MenuRole::Undo, copy.undo),
            role(MenuRole::Redo, copy.redo),
            MenuTemplateEntry::Separator,
            role(MenuRole::Cut, copy.cut),
            role(MenuRole::Copy, copy.copy),
            role(MenuRole::Paste, copy.paste),
            role(MenuRole::SelectAll, copy.select_all),
            MenuTemplateEntry::Separator,
            action(
                MenuAction::EditUndo,
                copy.undo_tag_edit,
                Some("CmdOrCtrl+Shift+Z"),
                workbench_enabled,
            ),
            action(
                MenuAction::WorklistRemoveSelected,
                copy.remove_selected,
                None,
                library_enabled,
            ),
            MenuTemplateEntry::Separator,
            action(
                MenuAction::LibraryFocusSearch,
                copy.find_in_library,
                Some("CmdOrCtrl+F"),
                workbench_enabled,
            ),
            action(
                MenuAction::DialogCommandPalette,
                copy.command_palette,
                Some("CmdOrCtrl+Shift+P"),
                workbench_enabled,
            ),
        ],
    });

    template.push(MenuTemplateEntry::Submenu {
        label: copy.playback,
        items: vec![
            action(
                MenuAction::PlaybackToggle,
                copy.play_pause,
                None,
                workbench_enabled,
            ),
            action(MenuAction::PlaybackStop, copy.stop, None, workbench_enabled),
            action(
                MenuAction::PlaybackPrev,
                copy.prev_track,
                None,
                workbench_enabled,
            ),
            action(
                MenuAction::PlaybackNext,
                copy.next_track,
                None,
                workbench_enabled,
            ),
            MenuTemplateEntry::Separator,
            MenuTemplateEntry::Submenu {
                label: copy.playback_order,
                items: vec![
                    radio(
                        MenuAction::PlaybackModeSequential,
                        copy.mode_sequential,
                        state.playback_mode == PlaybackMode::Sequential,
                    ),
                    radio(
                        MenuAction::PlaybackModeRepeatAll,
                        copy.mode_repeat_all,
                        state.playback_mode == PlaybackMode::RepeatAll,
                    ),
                    radio(
                        MenuAction::PlaybackModeRepeatOne,
                        copy.mode_repeat_one,
                        state.playback_mode == PlaybackMode::RepeatOne,
                    ),
                    radio(
                        MenuAction::PlaybackModeRandom,
                        copy.mode_random,
                        state.playback_mode == PlaybackMode::Random,
                    ),
                    radio(
                        MenuAction::PlaybackModeShuffle,
                        copy.mode_shuffle,
                        state.playback_mode == PlaybackMode::Shuffle,
                    ),
                ],
            },
            MenuTemplateEntry::Separator,
            action(
                MenuAction::PlaybackToggleMute,
                copy.toggle_mute,
                None,
                workbench_enabled,
            ),
        ],
    });

    let mut format_items = vec![
        action(
            MenuAction::ViewFilterFormatAll,
            copy.filter_all,
            None,
            library_enabled,
        ),
        MenuTemplateEntry::Separator,
    ];
    format_items.extend(
        FORMAT_FILTER_MENU_ITEMS.map(|(label, id)| action(id, label, None, library_enabled)),
    );
    let mut column_items = Vec::new();
    for (column, id) in COLUMN_MENU_ITEMS {
        let checked = unique_active.contains(&column);
        column_items.push(MenuTemplateEntry::Checkbox {
            action: id,
            label: copy.column_labels.get(column),
            accelerator: None,
            checked,
            enabled: library_enabled && !(checked && unique_active.len() <= 1),
        });
    }
    column_items.push(MenuTemplateEntry::Separator);
    column_items.push(action(
        MenuAction::ViewColumnReset,
        copy.reset_columns,
        None,
        library_enabled,
    ));

    let mut view_items = vec![
        MenuTemplateEntry::Checkbox {
            action: MenuAction::ViewToggleEditLayout,
            label: copy.edit_layout,
            accelerator: None,
            checked: state.editing_layout,
            enabled: workbench_enabled,
        },
        MenuTemplateEntry::Submenu {
            label: copy.filter,
            items: vec![
                MenuTemplateEntry::Submenu {
                    label: copy.filter_format,
                    items: format_items,
                },
                MenuTemplateEntry::Submenu {
                    label: copy.filter_cover,
                    items: vec![
                        action(
                            MenuAction::ViewFilterCoverAll,
                            copy.filter_all,
                            None,
                            library_enabled,
                        ),
                        action(
                            MenuAction::ViewFilterCoverPresent,
                            copy.filter_cover_present,
                            None,
                            library_enabled,
                        ),
                        action(
                            MenuAction::ViewFilterCoverMissing,
                            copy.filter_cover_missing,
                            None,
                            library_enabled,
                        ),
                    ],
                },
                MenuTemplateEntry::Separator,
                action(
                    MenuAction::ViewFilterClear,
                    copy.clear_filters,
                    None,
                    library_enabled,
                ),
            ],
        },
        MenuTemplateEntry::Submenu {
            label: copy.columns,
            items: column_items,
        },
        action(
            MenuAction::ViewResetLayout,
            copy.reset_layout,
            None,
            workbench_enabled,
        ),
        MenuTemplateEntry::Separator,
        MenuTemplateEntry::Submenu {
            label: copy.appearance,
            items: vec![
                radio(
                    MenuAction::ViewThemeSystem,
                    copy.theme_system,
                    state.theme == ThemePreference::System,
                ),
                radio(
                    MenuAction::ViewThemeLight,
                    copy.theme_light,
                    state.theme == ThemePreference::Light,
                ),
                radio(
                    MenuAction::ViewThemeDark,
                    copy.theme_dark,
                    state.theme == ThemePreference::Dark,
                ),
            ],
        },
        MenuTemplateEntry::Submenu {
            label: copy.language,
            items: SUPPORTED_LOCALES
                .into_iter()
                .map(|locale| {
                    let action_id = match locale {
                        Locale::EnUs => MenuAction::ViewLocaleEnUS,
                        Locale::ZhHans => MenuAction::ViewLocaleZhHans,
                        Locale::ZhHantHk => MenuAction::ViewLocaleZhHantHK,
                        Locale::ZhHantTw => MenuAction::ViewLocaleZhHantTW,
                        Locale::Ja => MenuAction::ViewLocaleJa,
                        Locale::Ko => MenuAction::ViewLocaleKo,
                        Locale::Ar => MenuAction::ViewLocaleAr,
                        Locale::Es => MenuAction::ViewLocaleEs,
                        Locale::Fr => MenuAction::ViewLocaleFr,
                        Locale::Ru => MenuAction::ViewLocaleRu,
                    };
                    let label = LOCALE_DISPLAY_NAMES
                        .iter()
                        .find(|(candidate, _)| *candidate == locale)
                        .map(|(_, name)| *name)
                        .unwrap_or(locale.display_name());
                    radio(action_id, label, state.locale == locale)
                })
                .collect(),
        },
        MenuTemplateEntry::Separator,
    ];
    if state.is_dev {
        view_items.extend([
            role(MenuRole::Reload, copy.reload),
            role(MenuRole::ToggleDevTools, copy.dev_tools),
            MenuTemplateEntry::Separator,
        ]);
    }
    view_items.push(role(MenuRole::ToggleFullscreen, copy.toggle_fullscreen));
    template.push(MenuTemplateEntry::Submenu {
        label: copy.view,
        items: view_items,
    });

    let mut window_items = vec![
        role(MenuRole::Minimize, copy.minimize),
        role(MenuRole::Zoom, copy.zoom),
    ];
    if is_mac {
        window_items.push(MenuTemplateEntry::Separator);
        window_items.push(role(MenuRole::Front, copy.front));
    } else {
        window_items.push(role(MenuRole::Close, copy.close_window));
    }
    template.push(MenuTemplateEntry::Submenu {
        label: copy.window_menu,
        items: window_items,
    });

    let mut help_items = vec![action(
        MenuAction::HelpWelcomeWalkthrough,
        copy.welcome_walkthrough,
        None,
        true,
    )];
    if !is_mac {
        help_items.push(MenuTemplateEntry::Separator);
        help_items.push(action(MenuAction::SettingsAbout, copy.about, None, true));
    }
    template.push(MenuTemplateEntry::Submenu {
        label: copy.help,
        items: help_items,
    });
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
    fn menu_accelerators_and_help_menu_match_canvas_contract() {
        for platform in [
            SupportedPlatform::Darwin,
            SupportedPlatform::Linux,
            SupportedPlatform::Win32,
        ] {
            let template = build_application_menu_template(ApplicationMenuState {
                locale: Locale::EnUs,
                theme: ThemePreference::System,
                playback_mode: PlaybackMode::Sequential,
                visible_columns: None,
                platform,
                is_dev: true,
                editing_layout: true,
                library_mounted: true,
                welcome_active: false,
            });
            for (action, accelerator) in [
                (MenuAction::DialogCommandPalette, Some("CmdOrCtrl+Shift+P")),
                (MenuAction::PlaybackPrev, None),
                (MenuAction::PlaybackNext, None),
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

            match find_checkbox(&template, MenuAction::ViewToggleEditLayout) {
                Some(MenuTemplateEntry::Checkbox {
                    accelerator,
                    checked,
                    enabled,
                    ..
                }) => {
                    assert_eq!(
                        *accelerator, None,
                        "{platform:?} ViewToggleEditLayout must have no accelerator"
                    );
                    assert!(*checked, "{platform:?} ViewToggleEditLayout checked");
                    assert!(*enabled, "{platform:?} ViewToggleEditLayout enabled");
                }
                other => panic!("missing ViewToggleEditLayout on {platform:?}: {other:?}"),
            }

            let help_menu = template.last().expect("top-level Help menu");
            match help_menu {
                MenuTemplateEntry::Submenu { label, items } => {
                    assert_eq!(*label, menu_copy(Locale::EnUs).help);
                    assert!(
                        find_action(items, MenuAction::HelpWelcomeWalkthrough).is_some(),
                        "{platform:?} Help menu missing HelpWelcomeWalkthrough"
                    );
                    if platform != SupportedPlatform::Darwin {
                        assert!(
                            find_action(items, MenuAction::SettingsAbout).is_some(),
                            "{platform:?} Help menu missing SettingsAbout"
                        );
                    }
                }
                other => panic!("expected top-level Help submenu on {platform:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn unmounted_library_and_welcome_mode_disable_dependent_actions() {
        let no_library = build_application_menu_template(ApplicationMenuState {
            library_mounted: false,
            welcome_active: false,
            ..Default::default()
        });
        for action in [
            MenuAction::WorklistRename,
            MenuAction::WorklistNew,
            MenuAction::WorklistDuplicate,
            MenuAction::WorklistDelete,
            MenuAction::WorklistRemoveSelected,
            MenuAction::ViewFilterClear,
            MenuAction::ViewColumnReset,
        ] {
            match find_action(&no_library, action) {
                Some(MenuTemplateEntry::Action { enabled, .. }) => {
                    assert!(!*enabled, "{action:?} must disable when library unmounted");
                }
                other => panic!("missing {action:?}: {other:?}"),
            }
        }
        match find_checkbox(&no_library, MenuAction::ViewColumnToggleTitle) {
            Some(MenuTemplateEntry::Checkbox { enabled, .. }) => {
                assert!(
                    !*enabled,
                    "column toggle must disable when library unmounted"
                );
            }
            other => panic!("missing ViewColumnToggleTitle: {other:?}"),
        }
        for action in [
            MenuAction::PlaybackToggle,
            MenuAction::PlaybackNext,
            MenuAction::DialogCommandPalette,
            MenuAction::LibraryFocusSearch,
            MenuAction::ViewResetLayout,
            MenuAction::HelpWelcomeWalkthrough,
        ] {
            match find_action(&no_library, action) {
                Some(MenuTemplateEntry::Action { enabled, .. }) => {
                    assert!(*enabled, "{action:?} must stay enabled without library");
                }
                other => panic!("missing {action:?}: {other:?}"),
            }
        }
        match find_checkbox(&no_library, MenuAction::ViewToggleEditLayout) {
            Some(MenuTemplateEntry::Checkbox { enabled, .. }) => {
                assert!(
                    *enabled,
                    "ViewToggleEditLayout must stay enabled without library"
                );
            }
            other => panic!("missing ViewToggleEditLayout: {other:?}"),
        }

        let welcome = build_application_menu_template(ApplicationMenuState {
            editing_layout: false,
            library_mounted: true,
            welcome_active: true,
            ..Default::default()
        });
        match find_checkbox(&welcome, MenuAction::ViewToggleEditLayout) {
            Some(MenuTemplateEntry::Checkbox { enabled, .. }) => {
                assert!(!*enabled, "ViewToggleEditLayout must disable on welcome");
            }
            other => panic!("missing ViewToggleEditLayout: {other:?}"),
        }
        for action in [MenuAction::ViewResetLayout, MenuAction::WorklistRename] {
            match find_action(&welcome, action) {
                Some(MenuTemplateEntry::Action { enabled, .. }) => {
                    assert!(!*enabled, "{action:?} must disable on welcome");
                }
                other => panic!("missing {action:?}: {other:?}"),
            }
        }
        for action in [
            MenuAction::SettingsGeneral,
            MenuAction::SettingsAbout,
            MenuAction::HelpWelcomeWalkthrough,
        ] {
            match find_action(&welcome, action) {
                Some(MenuTemplateEntry::Action { enabled, .. }) => {
                    assert!(*enabled, "{action:?} must stay enabled on welcome");
                }
                other => panic!("missing {action:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn duplicate_visible_column_cannot_be_unchecked() {
        let columns = [ColumnId::Title, ColumnId::Title];
        let template = build_application_menu_template(ApplicationMenuState {
            locale: Locale::EnUs,
            theme: ThemePreference::System,
            playback_mode: PlaybackMode::Sequential,
            visible_columns: Some(&columns),
            platform: SupportedPlatform::Linux,
            is_dev: false,
            editing_layout: false,
            library_mounted: true,
            welcome_active: false,
        });
        match find_checkbox(&template, MenuAction::ViewColumnToggleTitle) {
            Some(MenuTemplateEntry::Checkbox {
                checked, enabled, ..
            }) => {
                assert!(*checked);
                assert!(!*enabled);
            }
            other => panic!("missing title checkbox: {other:?}"),
        }
    }
}
