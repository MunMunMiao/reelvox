//! GPUI actions for every [`rv_core::MenuAction`] plus shell window commands.
//!
//! Handlers live on [`crate::state::WorkbenchState`]. This module only names the
//! actions, binds keys, and forwards them.

use crate::plugins::PluginRegistry;
use crate::state::{Modal, WorkbenchState};
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{Action, App, Entity, Global, KeyBinding, MenuItem, SharedString, Window};
use serde::Deserialize;

gpui_kit::actions!(
    rv_ui,
    [
        SettingsGeneral,
        SettingsPlayback,
        SettingsAbout,
        ImportFolder,
        ImportFiles,
        ImportCue,
        WorklistNew,
        WorklistRename,
        WorklistDuplicate,
        WorklistDelete,
        WorklistRemoveSelected,
        EditUndo,
        DialogCommandPalette,
        LibraryFocusSearch,
        PlaybackToggle,
        SpacebarPlaybackToggle,
        PlaybackStop,
        PlaybackPrev,
        PlaybackNext,
        MenuPlaybackPrev,
        MenuPlaybackNext,
        PlaybackToggleMute,
        PlaybackModeSequential,
        PlaybackModeRepeatAll,
        PlaybackModeRepeatOne,
        PlaybackModeRandom,
        PlaybackModeShuffle,
        ViewToggleEditLayout,
        ViewResetLayout,
        ViewColumnReset,
        ViewColumnToggleTitle,
        ViewColumnToggleArtist,
        ViewColumnToggleAlbum,
        ViewColumnToggleAlbumArtist,
        ViewColumnToggleGenre,
        ViewColumnToggleTrackNo,
        ViewColumnToggleDiscNo,
        ViewColumnToggleYear,
        ViewColumnToggleFormat,
        ViewColumnToggleDuration,
        ViewColumnToggleCover,
        ViewColumnToggleSampleSpec,
        ViewColumnToggleBitrate,
        ViewColumnToggleSize,
        ViewColumnTogglePath,
        ViewColumnToggleAddedAt,
        ViewFilterClear,
        ViewFilterCoverAll,
        ViewFilterCoverPresent,
        ViewFilterCoverMissing,
        ViewFilterFormatAll,
        ViewFilterFormatFlac,
        ViewFilterFormatMp3,
        ViewFilterFormatM4a,
        ViewFilterFormatAac,
        ViewFilterFormatOpus,
        ViewFilterFormatWav,
        ViewFilterFormatOgg,
        ViewFilterFormatAiff,
        ViewThemeSystem,
        ViewThemeLight,
        ViewThemeDark,
        ViewLocaleEnUS,
        ViewLocaleZhHans,
        ViewLocaleZhHantHK,
        ViewLocaleZhHantTW,
        ViewLocaleJa,
        ViewLocaleKo,
        ViewLocaleAr,
        ViewLocaleEs,
        ViewLocaleFr,
        ViewLocaleRu,
        HelpWelcomeWalkthrough,
        QuitApp,
        CloseWindow,
        ToggleTheme,
        HideApp,
        HideOthers,
        UnhideOthers,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullscreen,
        FrontApp,
        CutText,
        CopyText,
        PasteText,
        SelectAllText,
        UndoText,
        RedoText,
        ReloadWindow,
        ToggleDevTools,
    ]
);

/// Run a command contributed by a built-in plugin.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, gpui_kit::Action)]
#[action(namespace = rv_ui, no_json)]
pub struct RunPluginCommand {
    pub plugin: String,
    pub command: String,
}

/// Run a plugin's new-tab command.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, gpui_kit::Action)]
#[action(namespace = rv_ui, no_json)]
pub struct OpenPlugin {
    pub plugin: String,
}

/// Installed workbench the global action handlers update.
#[derive(Debug)]
pub struct InstalledWorkbench(pub Entity<WorkbenchState>);

impl Global for InstalledWorkbench {}

/// Remember the entity global actions should update.
pub fn install_workbench(state: &Entity<WorkbenchState>, cx: &mut App) {
    cx.set_global(InstalledWorkbench(state.clone()));
}

/// The installed workbench, when the shell has started.
pub fn installed_workbench(cx: &App) -> Option<Entity<WorkbenchState>> {
    cx.try_global::<InstalledWorkbench>()
        .map(|installed| installed.0.clone())
}

fn ensure_main_window_open_on_macos(cx: &mut App) {
    if !crate::app::main_window_close_quits_app(rv_core::current_platform())
        && crate::app::main_window(cx).is_none()
    {
        crate::app::focus_main_window(cx);
    }
}

fn is_headless_playback_menu_action(action: rv_core::MenuAction) -> bool {
    matches!(
        action,
        rv_core::MenuAction::PlaybackToggle
            | rv_core::MenuAction::PlaybackStop
            | rv_core::MenuAction::PlaybackPrev
            | rv_core::MenuAction::PlaybackNext
            | rv_core::MenuAction::PlaybackToggleMute
            | rv_core::MenuAction::PlaybackModeSequential
            | rv_core::MenuAction::PlaybackModeRepeatAll
            | rv_core::MenuAction::PlaybackModeRepeatOne
            | rv_core::MenuAction::PlaybackModeRandom
            | rv_core::MenuAction::PlaybackModeShuffle
    )
}

/// Register a global handler for every menu and shell action.
pub fn register_app_actions(cx: &mut App) {
    register_menu_handlers(cx);
    cx.on_action(|action: &RunPluginCommand, cx| {
        run_plugin_action(&action.plugin, &action.command, cx);
    });
    cx.on_action(|action: &OpenPlugin, cx| {
        if cx
            .try_global::<PluginRegistry>()
            .and_then(|registry| registry.entry(&action.plugin))
            .is_some_and(|entry| entry.manifest().launcher.is_some())
            && let Some(state) = installed_workbench(cx)
        {
            ensure_main_window_open_on_macos(cx);
            state.update(cx, |state, cx| {
                if state.allows_modal(Modal::CloseDirtyTab) && !state.is_welcome_active() {
                    state.launch_default_entry(&action.plugin, None, cx);
                }
            });
        }
    });
    cx.on_action(|_: &MenuPlaybackPrev, cx| {
        if let Some(state) = installed_workbench(cx) {
            dispatch_menu_action(&state, rv_core::MenuAction::PlaybackPrev, None, cx);
        }
    });
    cx.on_action(|_: &MenuPlaybackNext, cx| {
        if let Some(state) = installed_workbench(cx) {
            dispatch_menu_action(&state, rv_core::MenuAction::PlaybackNext, None, cx);
        }
    });
    cx.on_action(|_: &QuitApp, cx| {
        let Some(state) = installed_workbench(cx) else {
            return;
        };
        let allow = state.update(cx, |state, cx| state.request_quit(cx));
        if allow {
            if state.read(cx).auto_quit_on_confirm() {
                crate::app::close_auxiliary_windows(cx);
                cx.quit();
            }
        } else {
            ensure_main_window_open_on_macos(cx);
        }
    });
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(window_id) = crate::app::active_tool_window_id(cx) {
            if !crate::app::request_close_active_tool_window(&window_id, cx)
                && let Some(state) = installed_workbench(cx)
            {
                state.update(cx, |state, cx| {
                    state.request_close_tool_window(&window_id, false, cx);
                });
            }
            return;
        }
        if crate::app::active_image_viewer(cx) {
            if let Some(state) = installed_workbench(cx) {
                state.update(cx, |state, cx| state.close_image_viewer(cx));
            }
            return;
        }
        let Some(state) = installed_workbench(cx) else {
            return;
        };
        let Some(main) = crate::app::main_window(cx) else {
            return;
        };
        if crate::app::request_main_window_close(&state, cx) {
            let _ = main.update(cx, |_, window, _| window.remove_window());
        }
    });
    cx.on_action(|_: &SpacebarPlaybackToggle, cx| {
        if let Some(state) = installed_workbench(cx) {
            state.update(cx, |state, cx| state.toggle_spacebar_playback(cx));
        }
    });
    cx.on_action(|_: &ToggleTheme, cx| dispatch_shell(ShellCommand::ToggleTheme, cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &UnhideOthers, cx| cx.unhide_other_apps());
    cx.on_action(|_: &FrontApp, cx| {
        if cx.windows().is_empty()
            && !crate::app::main_window_close_quits_app(rv_core::current_platform())
        {
            crate::app::focus_main_window(cx);
        } else {
            cx.activate(true);
        }
    });
    cx.on_action(|_: &MinimizeWindow, cx| {
        with_active_window(cx, |window| window.minimize_window())
    });
    cx.on_action(|_: &ZoomWindow, cx| with_active_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullscreen, cx| {
        with_active_window(cx, |window| window.toggle_fullscreen());
    });
    cx.on_action(|_: &ReloadWindow, cx| dispatch_shell(ShellCommand::Reload, cx));
    cx.on_action(|_: &ToggleDevTools, cx| dispatch_shell(ShellCommand::DevTools, cx));
    cx.on_action(|_: &CutText, cx| dispatch_editor_action(Cut, cx));
    cx.on_action(|_: &CopyText, cx| dispatch_editor_action(Copy, cx));
    cx.on_action(|_: &PasteText, cx| dispatch_editor_action(Paste, cx));
    cx.on_action(|_: &SelectAllText, cx| dispatch_editor_action(SelectAll, cx));
    cx.on_action(|_: &UndoText, cx| dispatch_editor_action(Undo, cx));
    cx.on_action(|_: &RedoText, cx| dispatch_editor_action(Redo, cx));
}

fn run_plugin_action(plugin: &str, command: &str, cx: &mut App) {
    if let Some(state) = installed_workbench(cx) {
        state.update(cx, |state, cx| {
            if state.allows_modal(Modal::CloseDirtyTab) && !state.is_welcome_active() {
                state.run_plugin_command(plugin, command, state.selection_invocation(), None, cx);
            }
        });
    }
}

/// Bind the workbench shortcuts and the current platform's plugin shortcuts.
pub fn bind_global_keys(cx: &mut App) {
    // The shell action forwards to Kit's inspector when compiled; keep one effective shortcut.
    #[cfg(any(feature = "devtools", debug_assertions))]
    cx.bind_keys([
        KeyBinding::new(
            "cmd-alt-i",
            gpui_kit::Unbind(gpui_kit::component::ToggleInspector.name().into()),
            None,
        ),
        KeyBinding::new(
            "ctrl-shift-i",
            gpui_kit::Unbind(gpui_kit::component::ToggleInspector.name().into()),
            None,
        ),
    ]);
    cx.bind_keys([
        KeyBinding::new("cmd-,", SettingsGeneral, None),
        KeyBinding::new("ctrl-,", SettingsGeneral, None),
        KeyBinding::new("cmd-o", ImportFolder, None),
        KeyBinding::new("ctrl-o", ImportFolder, None),
        KeyBinding::new("cmd-shift-o", ImportFiles, None),
        KeyBinding::new("ctrl-shift-o", ImportFiles, None),
        KeyBinding::new("cmd-n", WorklistNew, None),
        KeyBinding::new("ctrl-n", WorklistNew, None),
        KeyBinding::new("cmd-shift-z", EditUndo, None),
        KeyBinding::new("ctrl-shift-z", EditUndo, None),
        KeyBinding::new("cmd-f", LibraryFocusSearch, None),
        KeyBinding::new("ctrl-f", LibraryFocusSearch, None),
        KeyBinding::new("cmd-k", LibraryFocusSearch, None),
        KeyBinding::new("ctrl-k", LibraryFocusSearch, None),
        KeyBinding::new("cmd-shift-p", DialogCommandPalette, None),
        KeyBinding::new("ctrl-shift-p", DialogCommandPalette, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, None),
        KeyBinding::new("f11", ToggleFullscreen, None),
        KeyBinding::new("cmd-left", PlaybackPrev, Some("!Input && !Textarea")),
        KeyBinding::new("ctrl-left", PlaybackPrev, Some("!Input && !Textarea")),
        KeyBinding::new("cmd-right", PlaybackNext, Some("!Input && !Textarea")),
        KeyBinding::new("ctrl-right", PlaybackNext, Some("!Input && !Textarea")),
        KeyBinding::new("cmd-alt-i", ToggleDevTools, None),
        KeyBinding::new("ctrl-shift-i", ToggleDevTools, None),
        KeyBinding::new("cmd-q", QuitApp, None),
        KeyBinding::new("ctrl-q", QuitApp, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("ctrl-w", CloseWindow, None),
        KeyBinding::new("cmd-w", CloseWindow, Some("ToolWindow")),
        KeyBinding::new("ctrl-w", CloseWindow, Some("ToolWindow")),
        // GPUI resolves Root traversal and textarea indentation before raw key events.
        KeyBinding::new("tab", gpui_kit::NoAction, Some("FocusTrap")),
        KeyBinding::new("shift-tab", gpui_kit::NoAction, Some("FocusTrap")),
        KeyBinding::new("tab", gpui_kit::NoAction, Some("FocusTrap > Input")),
        KeyBinding::new("shift-tab", gpui_kit::NoAction, Some("FocusTrap > Input")),
    ]);
    let platform = rv_core::current_platform();
    let bindings: Vec<_> = PluginRegistry::global(cx)
        .commands()
        .into_iter()
        .filter(|(_, command)| !command.hidden)
        .flat_map(|(plugin, command)| {
            command.shortcuts.iter().map(move |shortcut| {
                KeyBinding::new(
                    if platform == rv_core::SupportedPlatform::Darwin {
                        shortcut.mac
                    } else {
                        shortcut.other
                    },
                    RunPluginCommand {
                        plugin: plugin.to_owned(),
                        command: command.id.to_owned(),
                    },
                    None,
                )
            })
        })
        .collect();
    cx.bind_keys(bindings);
}

/// Forward one menu action to the installed workbench.
pub fn dispatch_menu_action(
    state: &Entity<WorkbenchState>,
    action: rv_core::MenuAction,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let _ = window;
    if !is_headless_playback_menu_action(action) {
        ensure_main_window_open_on_macos(cx);
    }
    state.update(cx, |state, cx| state.apply_menu_action(action, cx));
}

/// Map a GPUI action to its corresponding [`rv_core::MenuAction`].
pub fn menu_action_of(action: &dyn Action) -> Option<rv_core::MenuAction> {
    menu_action_of_impl(action)
}

/// Build the menu row for one [`rv_core::MenuAction`].
pub fn menu_item_for(
    action: rv_core::MenuAction,
    label: impl Into<SharedString>,
    checked: bool,
    enabled: bool,
) -> MenuItem {
    menu_item_for_impl(action, label.into(), checked, enabled)
}

#[derive(Clone, Copy)]
enum ShellCommand {
    ToggleTheme,
    Reload,
    DevTools,
}

fn dispatch_shell(command: ShellCommand, cx: &mut App) {
    let Some(state) = installed_workbench(cx) else {
        return;
    };
    if matches!(command, ShellCommand::Reload) || cx.windows().is_empty() {
        ensure_main_window_open_on_macos(cx);
    }
    state.update(cx, |state, cx| {
        state.apply_shell_command(command_name(command), cx)
    });
}

fn command_name(command: ShellCommand) -> &'static str {
    match command {
        ShellCommand::ToggleTheme => "toggle-theme",
        ShellCommand::Reload => "reload",
        ShellCommand::DevTools => "devtools",
    }
}

fn with_active_window(cx: &mut App, f: impl FnOnce(&mut Window)) {
    if let Some(handle) = cx.active_window() {
        let _ = handle.update(cx, |_, window, _| f(window));
    }
}

fn dispatch_editor_action(action: impl Action + 'static, cx: &mut App) {
    cx.defer(move |cx| {
        if let Some(handle) = cx.active_window() {
            let _ = handle.update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(action), cx)
            });
        }
    });
}

macro_rules! each_menu_action {
    ($macro:ident) => {
        $macro! {
            SettingsGeneral,
            SettingsPlayback,
            SettingsAbout,
            ImportFolder,
            ImportFiles,
            ImportCue,
            WorklistNew,
            WorklistRename,
            WorklistDuplicate,
            WorklistDelete,
            WorklistRemoveSelected,
            EditUndo,
            DialogCommandPalette,
            LibraryFocusSearch,
            PlaybackToggle,
            PlaybackStop,
            PlaybackPrev,
            PlaybackNext,
            PlaybackToggleMute,
            PlaybackModeSequential,
            PlaybackModeRepeatAll,
            PlaybackModeRepeatOne,
            PlaybackModeRandom,
            PlaybackModeShuffle,
            ViewToggleEditLayout,
            ViewResetLayout,
            ViewColumnReset,
            ViewColumnToggleTitle,
            ViewColumnToggleArtist,
            ViewColumnToggleAlbum,
            ViewColumnToggleAlbumArtist,
            ViewColumnToggleGenre,
            ViewColumnToggleTrackNo,
            ViewColumnToggleDiscNo,
            ViewColumnToggleYear,
            ViewColumnToggleFormat,
            ViewColumnToggleDuration,
            ViewColumnToggleCover,
            ViewColumnToggleSampleSpec,
            ViewColumnToggleBitrate,
            ViewColumnToggleSize,
            ViewColumnTogglePath,
            ViewColumnToggleAddedAt,
            ViewFilterClear,
            ViewFilterCoverAll,
            ViewFilterCoverPresent,
            ViewFilterCoverMissing,
            ViewFilterFormatAll,
            ViewFilterFormatFlac,
            ViewFilterFormatMp3,
            ViewFilterFormatM4a,
            ViewFilterFormatAac,
            ViewFilterFormatOpus,
            ViewFilterFormatWav,
            ViewFilterFormatOgg,
            ViewFilterFormatAiff,
            ViewThemeSystem,
            ViewThemeLight,
            ViewThemeDark,
            ViewLocaleEnUS,
            ViewLocaleZhHans,
            ViewLocaleZhHantHK,
            ViewLocaleZhHantTW,
            ViewLocaleJa,
            ViewLocaleKo,
            ViewLocaleAr,
            ViewLocaleEs,
            ViewLocaleFr,
            ViewLocaleRu,
            HelpWelcomeWalkthrough
        }
    };
}

fn register_menu_handlers(cx: &mut App) {
    macro_rules! register {
        ($($name:ident),*) => {
            $(
                cx.on_action(|_: &$name, cx: &mut App| {
                    if matches!(rv_core::MenuAction::$name, rv_core::MenuAction::PlaybackPrev | rv_core::MenuAction::PlaybackNext) {
                        dispatch_keyboard_playback(rv_core::MenuAction::$name, cx);
                        return;
                    }
                    if let Some(state) = installed_workbench(cx) {
                        dispatch_menu_action(&state, rv_core::MenuAction::$name, None, cx);
                    }
                });
            )*
        };
    }
    each_menu_action!(register);
}

fn dispatch_keyboard_playback(action: rv_core::MenuAction, cx: &mut App) {
    // Global handlers run with the window borrowed; inspect focus after dispatch unwinds.
    cx.defer(move |cx| {
        if cx.active_window().and_then(|handle| {
            handle
                .update(cx, |_, window, cx| {
                    window.is_action_available(&gpui_kit::component::input::MoveHome, cx)
                })
                .ok()
        }) == Some(true)
        {
            return;
        }
        if let Some(state) = installed_workbench(cx) {
            dispatch_menu_action(&state, action, None, cx);
        }
    });
}

fn menu_action_of_impl(action: &dyn Action) -> Option<rv_core::MenuAction> {
    if action.as_any().is::<MenuPlaybackPrev>() {
        return Some(rv_core::MenuAction::PlaybackPrev);
    }
    if action.as_any().is::<MenuPlaybackNext>() {
        return Some(rv_core::MenuAction::PlaybackNext);
    }
    macro_rules! identify {
        ($($name:ident),*) => {
            $(
                if action.as_any().is::<$name>() {
                    return Some(rv_core::MenuAction::$name);
                }
            )*
        };
    }
    each_menu_action!(identify);
    None
}

fn menu_item_for_impl(
    action: rv_core::MenuAction,
    label: SharedString,
    checked: bool,
    enabled: bool,
) -> MenuItem {
    macro_rules! item {
        ($($name:ident),*) => {
            match action {
                $(
                    rv_core::MenuAction::$name => MenuItem::action(label, $name),
                )*
            }
        };
    }
    // Unbound menu actions prevent AppKit key equivalents from bypassing input contexts.
    let item = match action {
        rv_core::MenuAction::PlaybackPrev => MenuItem::action(label, MenuPlaybackPrev),
        rv_core::MenuAction::PlaybackNext => MenuItem::action(label, MenuPlaybackNext),
        _ => each_menu_action!(item),
    };
    item.checked(checked).disabled(!enabled)
}
