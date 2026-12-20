//! Application-menu state and the menu/shell command dispatch.

use rv_plugin_api::HostEvent;

use super::*;

enum MenuActionRoute {
    Library,
    WatchedWorklist,
    Settings(SettingsTab),
    Import(ImportDialogMode),
    CommandCenter(CommandCenterMode),
    PlaybackToggle,
    PlaybackStop,
    PlaybackPrev,
    PlaybackNext,
    PlaybackToggleMute,
    PlaybackMode(PlaybackMode),
    AudioDspWindow,
    AudioToggleDsp,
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
        | EditUndo => Route::Library,
        WorklistNewWatched => Route::WatchedWorklist,
        SettingsGeneral => Route::Settings(SettingsTab::Appearance),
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
        PlaybackModeShuffle => Route::PlaybackMode(PlaybackMode::Shuffle),
        AudioDspWindow => Route::AudioDspWindow,
        AudioToggleDsp => Route::AudioToggleDsp,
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
    /// Whether the DSP workspace master switch is enabled.
    pub fn is_dsp_enabled(&self) -> bool {
        self.app.dsp_workspace_settings().enabled
    }

    /// Toggle the DSP workspace master enabled state.
    pub fn toggle_dsp_master(&mut self, cx: &mut Context<Self>) {
        let next_enabled = !self.app.dsp_workspace_settings().enabled;
        if let Err(error) = self.app.set_dsp_master_enabled(next_enabled) {
            self.push_toast(error.to_string(), ToastTone::Err, cx);
            return;
        }
        self.plugin_services.emit(HostEvent::DspSettingsChanged, cx);
        self.reapply_appearance(cx);
    }

    /// Menu template inputs for the current workbench route, canvas, and settings.
    pub fn menu_state(&self) -> ApplicationMenuState {
        let active_watched = self
            .active_worklist()
            .is_some_and(rv_core::WorklistSummary::is_watched_folder);
        ApplicationMenuState {
            locale: self.settings.locale,
            theme: self.settings.theme,
            playback_mode: self.playback_snapshot.player_state.mode,
            dsp_enabled: self.is_dsp_enabled(),
            platform: self.app.app_capabilities().platform,
            is_dev: cfg!(any(feature = "devtools", debug_assertions)),
            editing_layout: self.is_editing_layout(),
            library_mounted: self.is_entry_mounted("library"),
            active_worklist_is_watched: active_watched,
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
        if matches!(
            action,
            rv_core::MenuAction::WorklistRemoveSelected
                | rv_core::MenuAction::ImportFolder
                | rv_core::MenuAction::ImportFiles
                | rv_core::MenuAction::ImportCue
        ) && self
            .active_worklist()
            .is_some_and(rv_core::WorklistSummary::is_watched_folder)
        {
            return false;
        }
        if matches!(route, MenuActionRoute::ViewResetLayout) && !self.is_editing_layout() {
            return false;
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
            MenuActionRoute::WatchedWorklist => self.open_watched_folder_dialog(cx),
            MenuActionRoute::Settings(tab) => self.open_settings(tab, cx),
            MenuActionRoute::Import(mode) => self.open_import_dialog(mode, cx),
            MenuActionRoute::CommandCenter(mode) => self.open_command_center(mode, cx),
            MenuActionRoute::PlaybackToggle => self.toggle_play_pause(cx),
            MenuActionRoute::PlaybackStop => self.stop_playback(cx),
            MenuActionRoute::PlaybackPrev => self.play_previous(cx),
            MenuActionRoute::PlaybackNext => self.play_next(cx),
            MenuActionRoute::PlaybackToggleMute => self.toggle_mute(cx),
            MenuActionRoute::PlaybackMode(mode) => self.set_playback_mode(mode, cx),
            MenuActionRoute::AudioDspWindow => {
                let _ = self.launch_default_entry("dsp.window", None, cx);
            }
            MenuActionRoute::AudioToggleDsp => self.toggle_dsp_master(cx),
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
            "devtools" => cx.defer(|cx| {
                if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
                    let _ = window.update(cx, |_, window, cx| window.toggle_inspector(cx));
                }
            }),
            _ => {}
        }
    }
}
