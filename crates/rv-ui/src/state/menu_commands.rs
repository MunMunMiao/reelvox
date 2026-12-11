//! Application-menu state and the menu/shell command dispatch.

use rv_plugin_api::HostEvent;

use super::*;

enum MenuActionRoute {
    Library,
    Settings(SettingsTab),
    Import(ImportDialogMode),
    CommandCenter(CommandCenterMode),
    PlaybackToggle,
    PlaybackStop,
    PlaybackPrev,
    PlaybackNext,
    PlaybackToggleMute,
    PlaybackMode(PlaybackMode),
    ViewToggleEditLayout,
    ViewResetLayout,
    HelpWelcomeWalkthrough,
    Theme(ThemePreference),
    Locale(rv_core::Locale),
}

fn classify_menu_action(action: rv_core::MenuAction) -> MenuActionRoute {
    use MenuActionRoute as Route;
    use rv_core::MenuAction::*;
    match action {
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
        | ViewFilterFormatAiff => Route::Library,
        SettingsGeneral => Route::Settings(SettingsTab::General),
        SettingsPlayback => Route::Settings(SettingsTab::Playback),
        SettingsAbout => Route::Settings(SettingsTab::About),
        ImportFolder => Route::Import(ImportDialogMode::Folder),
        ImportFiles => Route::Import(ImportDialogMode::Files),
        ImportCue => Route::Import(ImportDialogMode::Cue),
        DialogCommandPalette => Route::CommandCenter(CommandCenterMode::Command),
        LibraryFocusSearch => Route::CommandCenter(CommandCenterMode::Search),
        PlaybackToggle => Route::PlaybackToggle,
        PlaybackStop => Route::PlaybackStop,
        PlaybackPrev => Route::PlaybackPrev,
        PlaybackNext => Route::PlaybackNext,
        PlaybackToggleMute => Route::PlaybackToggleMute,
        PlaybackModeSequential => Route::PlaybackMode(PlaybackMode::Sequential),
        PlaybackModeRepeatAll => Route::PlaybackMode(PlaybackMode::RepeatAll),
        PlaybackModeRepeatOne => Route::PlaybackMode(PlaybackMode::RepeatOne),
        PlaybackModeRandom => Route::PlaybackMode(PlaybackMode::Random),
        PlaybackModeShuffle => Route::PlaybackMode(PlaybackMode::Shuffle),
        ViewToggleEditLayout => Route::ViewToggleEditLayout,
        ViewResetLayout => Route::ViewResetLayout,
        HelpWelcomeWalkthrough => Route::HelpWelcomeWalkthrough,
        ViewThemeSystem => Route::Theme(ThemePreference::System),
        ViewThemeLight => Route::Theme(ThemePreference::Light),
        ViewThemeDark => Route::Theme(ThemePreference::Dark),
        ViewLocaleEnUS => Route::Locale(rv_core::Locale::EnUs),
        ViewLocaleZhHans => Route::Locale(rv_core::Locale::ZhHans),
        ViewLocaleZhHantHK => Route::Locale(rv_core::Locale::ZhHantHk),
        ViewLocaleZhHantTW => Route::Locale(rv_core::Locale::ZhHantTw),
        ViewLocaleJa => Route::Locale(rv_core::Locale::Ja),
        ViewLocaleKo => Route::Locale(rv_core::Locale::Ko),
        ViewLocaleAr => Route::Locale(rv_core::Locale::Ar),
        ViewLocaleEs => Route::Locale(rv_core::Locale::Es),
        ViewLocaleFr => Route::Locale(rv_core::Locale::Fr),
        ViewLocaleRu => Route::Locale(rv_core::Locale::Ru),
    }
}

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
        let route = classify_menu_action(action);
        if self.is_welcome_active() {
            return matches!(
                route,
                MenuActionRoute::Settings(_)
                    | MenuActionRoute::Theme(_)
                    | MenuActionRoute::Locale(_)
                    | MenuActionRoute::HelpWelcomeWalkthrough
            );
        }
        self.is_entry_mounted("library") || !matches!(route, MenuActionRoute::Library)
    }

    /// Apply a menu action.
    pub fn apply_menu_action(&mut self, action: rv_core::MenuAction, cx: &mut Context<Self>) {
        if self.quit_guard_request_id.is_some() || !self.is_menu_action_enabled(action) {
            return;
        }
        match classify_menu_action(action) {
            MenuActionRoute::Library => {
                self.plugin_services.emit(HostEvent::MenuAction(action), cx)
            }
            MenuActionRoute::Settings(tab) => self.open_settings(tab, cx),
            MenuActionRoute::Import(mode) => self.open_import_dialog(mode, cx),
            MenuActionRoute::CommandCenter(mode) => self.open_command_center(mode, cx),
            MenuActionRoute::PlaybackToggle => self.toggle_play_pause(cx),
            MenuActionRoute::PlaybackStop => self.stop_playback(cx),
            MenuActionRoute::PlaybackPrev => self.play_previous(cx),
            MenuActionRoute::PlaybackNext => self.play_next(cx),
            MenuActionRoute::PlaybackToggleMute => self.toggle_mute(cx),
            MenuActionRoute::PlaybackMode(mode) => self.set_playback_mode(mode, cx),
            MenuActionRoute::ViewToggleEditLayout => self.toggle_edit_layout(cx),
            MenuActionRoute::ViewResetLayout => self.reset_workspace_layout(cx),
            MenuActionRoute::HelpWelcomeWalkthrough => self.open_welcome_walkthrough(cx),
            MenuActionRoute::Theme(pref) => self.set_theme(pref, cx),
            MenuActionRoute::Locale(locale) => self.set_locale(locale, cx),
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
