//! Application-menu state and the menu/shell command dispatch.

use rv_plugin_api::HostEvent;

use super::*;

impl WorkbenchState {
    /// Menu template inputs for the current workbench route, canvas, and settings.
    pub fn menu_state(&self) -> ApplicationMenuState<'_> {
        ApplicationMenuState {
            locale: self.settings.locale,
            theme: self.settings.theme,
            playback_mode: self.playback_snapshot.player_state.mode,
            visible_columns: Some(self.settings.library.columns.as_slice()),
            platform: current_platform(),
            is_dev: cfg!(any(feature = "devtools", debug_assertions)),
            editing_layout: self.is_editing_layout(),
            library_mounted: self.is_entry_mounted("library"),
            welcome_active: self.is_welcome_active(),
        }
    }

    /// Whether `action` is permitted in the active shell/canvas state.
    pub fn is_menu_action_enabled(&self, action: rv_core::MenuAction) -> bool {
        use rv_core::MenuAction::*;
        if self.is_welcome_active() {
            return matches!(
                action,
                SettingsGeneral
                    | SettingsPlayback
                    | SettingsAbout
                    | ViewThemeSystem
                    | ViewThemeLight
                    | ViewThemeDark
                    | ViewLocaleEnUS
                    | ViewLocaleZhHans
                    | ViewLocaleZhHantHK
                    | ViewLocaleZhHantTW
                    | ViewLocaleJa
                    | ViewLocaleKo
                    | ViewLocaleAr
                    | ViewLocaleEs
                    | ViewLocaleFr
                    | ViewLocaleRu
                    | HelpWelcomeWalkthrough
            );
        }
        if !self.is_entry_mounted("library")
            && matches!(
                action,
                WorklistNew
                    | WorklistRename
                    | WorklistDuplicate
                    | WorklistDelete
                    | WorklistRemoveSelected
                    | EditUndo
                    | ViewColumnReset
                    | ViewColumnToggleTitle
                    | ViewColumnToggleArtist
                    | ViewColumnToggleAlbum
                    | ViewColumnToggleAlbumArtist
                    | ViewColumnToggleGenre
                    | ViewColumnToggleTrackNo
                    | ViewColumnToggleDiscNo
                    | ViewColumnToggleYear
                    | ViewColumnToggleFormat
                    | ViewColumnToggleDuration
                    | ViewColumnToggleCover
                    | ViewColumnToggleSampleSpec
                    | ViewColumnToggleBitrate
                    | ViewColumnToggleSize
                    | ViewColumnTogglePath
                    | ViewColumnToggleAddedAt
                    | ViewFilterClear
                    | ViewFilterCoverAll
                    | ViewFilterCoverPresent
                    | ViewFilterCoverMissing
                    | ViewFilterFormatAll
                    | ViewFilterFormatFlac
                    | ViewFilterFormatMp3
                    | ViewFilterFormatM4a
                    | ViewFilterFormatAac
                    | ViewFilterFormatOpus
                    | ViewFilterFormatWav
                    | ViewFilterFormatOgg
                    | ViewFilterFormatAiff
            )
        {
            return false;
        }
        true
    }

    /// Apply a menu action.
    pub fn apply_menu_action(&mut self, action: rv_core::MenuAction, cx: &mut Context<Self>) {
        if self.quit_guard_request_id.is_some() || !self.is_menu_action_enabled(action) {
            return;
        }
        use rv_core::MenuAction::*;
        match action {
            SettingsGeneral => self.open_settings(SettingsTab::General, cx),
            SettingsPlayback => self.open_settings(SettingsTab::Playback, cx),
            SettingsAbout => self.open_settings(SettingsTab::About, cx),
            ImportFolder => self.open_import_dialog(ImportDialogMode::Folder, cx),
            ImportFiles => self.open_import_dialog(ImportDialogMode::Files, cx),
            ImportCue => self.open_import_dialog(ImportDialogMode::Cue, cx),
            WorklistNew
            | WorklistRename
            | WorklistDuplicate
            | WorklistDelete
            | WorklistRemoveSelected
            | EditUndo
            | ViewColumnReset
            | ViewColumnToggleTitle
            | ViewColumnToggleArtist
            | ViewColumnToggleAlbum
            | ViewColumnToggleAlbumArtist
            | ViewColumnToggleGenre
            | ViewColumnToggleTrackNo
            | ViewColumnToggleDiscNo
            | ViewColumnToggleYear
            | ViewColumnToggleFormat
            | ViewColumnToggleDuration
            | ViewColumnToggleCover
            | ViewColumnToggleSampleSpec
            | ViewColumnToggleBitrate
            | ViewColumnToggleSize
            | ViewColumnTogglePath
            | ViewColumnToggleAddedAt
            | ViewFilterClear
            | ViewFilterCoverAll
            | ViewFilterCoverPresent
            | ViewFilterCoverMissing
            | ViewFilterFormatAll
            | ViewFilterFormatFlac
            | ViewFilterFormatMp3
            | ViewFilterFormatM4a
            | ViewFilterFormatAac
            | ViewFilterFormatOpus
            | ViewFilterFormatWav
            | ViewFilterFormatOgg
            | ViewFilterFormatAiff => {
                self.plugin_services.emit(HostEvent::MenuAction(action), cx);
            }
            DialogCommandPalette => self.open_command_center(CommandCenterMode::Command, cx),
            LibraryFocusSearch => self.open_command_center(CommandCenterMode::Search, cx),
            PlaybackToggle => self.toggle_play_pause(cx),
            PlaybackStop => self.stop_playback(cx),
            PlaybackPrev => self.play_previous(cx),
            PlaybackNext => self.play_next(cx),
            PlaybackToggleMute => self.toggle_mute(cx),
            PlaybackModeSequential => self.set_playback_mode(PlaybackMode::Sequential, cx),
            PlaybackModeRepeatAll => self.set_playback_mode(PlaybackMode::RepeatAll, cx),
            PlaybackModeRepeatOne => self.set_playback_mode(PlaybackMode::RepeatOne, cx),
            PlaybackModeRandom => self.set_playback_mode(PlaybackMode::Random, cx),
            PlaybackModeShuffle => self.set_playback_mode(PlaybackMode::Shuffle, cx),
            ViewToggleEditLayout => self.toggle_edit_layout(cx),
            ViewResetLayout => self.reset_workspace_layout(cx),
            HelpWelcomeWalkthrough => self.open_welcome_walkthrough(cx),
            ViewThemeSystem => self.set_theme(ThemePreference::System, cx),
            ViewThemeLight => self.set_theme(ThemePreference::Light, cx),
            ViewThemeDark => self.set_theme(ThemePreference::Dark, cx),
            ViewLocaleEnUS => self.set_locale(rv_core::Locale::EnUs, cx),
            ViewLocaleZhHans => self.set_locale(rv_core::Locale::ZhHans, cx),
            ViewLocaleZhHantHK => self.set_locale(rv_core::Locale::ZhHantHk, cx),
            ViewLocaleZhHantTW => self.set_locale(rv_core::Locale::ZhHantTw, cx),
            ViewLocaleJa => self.set_locale(rv_core::Locale::Ja, cx),
            ViewLocaleKo => self.set_locale(rv_core::Locale::Ko, cx),
            ViewLocaleAr => self.set_locale(rv_core::Locale::Ar, cx),
            ViewLocaleEs => self.set_locale(rv_core::Locale::Es, cx),
            ViewLocaleFr => self.set_locale(rv_core::Locale::Fr, cx),
            ViewLocaleRu => self.set_locale(rv_core::Locale::Ru, cx),
        }
    }

    /// Apply a shell command.
    pub fn apply_shell_command(&mut self, command: &str, cx: &mut Context<Self>) {
        match command {
            "quit" => {
                let _ = self.request_quit(cx);
            }
            "close-window" => cx.defer(|cx| cx.dispatch_action(&crate::actions::CloseWindow)),
            "toggle-edit-layout" => self.toggle_edit_layout(cx),
            "welcome-walkthrough" => self.open_welcome_walkthrough(cx),
            "toggle-theme" => self.toggle_theme(cx),
            "reload" => self.reload_library(cx),
            #[cfg(any(feature = "devtools", debug_assertions))]
            "devtools" => cx.defer(|cx| cx.dispatch_action(&gpui_kit::component::ToggleInspector)),
            _ => {}
        }
    }
}
