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

fn submenu(label: &'static str, items: Vec<MenuTemplateEntry>) -> MenuTemplateEntry {
    MenuTemplateEntry::Submenu { label, items }
}

fn checkbox(
    action: MenuAction,
    label: &'static str,
    checked: bool,
    enabled: bool,
) -> MenuTemplateEntry {
    MenuTemplateEntry::Checkbox {
        action,
        label,
        accelerator: None,
        checked,
        enabled,
    }
}

pub fn build_application_menu_template(state: ApplicationMenuState<'_>) -> Vec<MenuTemplateEntry> {
    use MenuAction as A;
    use MenuRole as R;
    use MenuTemplateEntry::Separator as Sep;

    let copy = menu_copy(state.locale);
    let is_mac = state.platform == SupportedPlatform::Darwin;
    let wb = !state.welcome_active;
    let lib = state.library_mounted && wb;
    let mut seen = HashSet::new();
    let unique_active: Vec<ColumnId> = state
        .visible_columns
        .unwrap_or(&CORE_COLUMN_IDS)
        .iter()
        .copied()
        .filter(|col| seen.insert(*col))
        .collect();

    let mut template = Vec::with_capacity(7);
    if is_mac {
        template.push(submenu(
            copy.app_name,
            vec![
                action(A::SettingsAbout, copy.about, None, true),
                Sep,
                action(A::SettingsGeneral, copy.settings, Some("CmdOrCtrl+,"), true),
                action(A::SettingsPlayback, copy.playback_settings, None, true),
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
        action(A::ImportFolder, copy.add_folder, Some("CmdOrCtrl+O"), wb),
        action(
            A::ImportFiles,
            copy.add_files,
            Some("CmdOrCtrl+Shift+O"),
            wb,
        ),
        action(A::ImportCue, copy.add_cue, None, wb),
        Sep,
        action(A::WorklistNew, copy.new_list, Some("CmdOrCtrl+N"), lib),
        action(A::WorklistRename, copy.rename_list, None, lib),
        action(A::WorklistDuplicate, copy.duplicate_list, None, lib),
        action(A::WorklistDelete, copy.delete_list, None, lib),
        Sep,
    ];
    if is_mac {
        file_items.push(role(R::Close, copy.close_window));
    } else {
        file_items.extend([
            action(A::SettingsGeneral, copy.settings, Some("CmdOrCtrl+,"), true),
            action(A::SettingsPlayback, copy.playback_settings, None, true),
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
            action(A::WorklistRemoveSelected, copy.remove_selected, None, lib),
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
        copy.playback,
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
                        A::PlaybackModeRandom,
                        copy.mode_random,
                        PlaybackMode::Random,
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
        ],
    ));

    let mut format_items = vec![
        action(A::ViewFilterFormatAll, copy.filter_all, None, lib),
        Sep,
    ];
    format_items.extend(FORMAT_FILTER_MENU_ITEMS.map(|(label, id)| action(id, label, None, lib)));
    let mut column_items: Vec<_> = COLUMN_MENU_ITEMS
        .into_iter()
        .map(|(column, id)| {
            let checked = unique_active.contains(&column);
            checkbox(
                id,
                copy.column_labels.get(column),
                checked,
                lib && !(checked && unique_active.len() <= 1),
            )
        })
        .collect();
    column_items.extend([
        Sep,
        action(A::ViewColumnReset, copy.reset_columns, None, lib),
    ]);

    let mut view_items = vec![
        checkbox(
            A::ViewToggleEditLayout,
            copy.edit_layout,
            state.editing_layout,
            wb,
        ),
        submenu(
            copy.filter,
            vec![
                submenu(copy.filter_format, format_items),
                submenu(
                    copy.filter_cover,
                    vec![
                        action(A::ViewFilterCoverAll, copy.filter_all, None, lib),
                        action(
                            A::ViewFilterCoverPresent,
                            copy.filter_cover_present,
                            None,
                            lib,
                        ),
                        action(
                            A::ViewFilterCoverMissing,
                            copy.filter_cover_missing,
                            None,
                            lib,
                        ),
                    ],
                ),
                Sep,
                action(A::ViewFilterClear, copy.clear_filters, None, lib),
            ],
        ),
        submenu(copy.columns, column_items),
        action(A::ViewResetLayout, copy.reset_layout, None, wb),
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
