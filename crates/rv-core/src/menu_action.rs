//! Native OS & in-window (`MonoAppMenuBar`) menu actions.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! define_menu_actions {
    ($($variant:ident => $wire:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum MenuAction {
            $(
                #[serde(rename = $wire)]
                $variant,
            )*
        }

        impl MenuAction {
            pub const ALL: [Self; [$(Self::$variant,)*].len()] = [$(Self::$variant,)*];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }

            pub fn from_code(code: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|action| action.as_str() == code)
            }
        }
    };
}

define_menu_actions! {
    SettingsGeneral => "settings:general",
    SettingsAbout => "settings:about",
    ImportFolder => "import:folder",
    ImportFiles => "import:files",
    ImportCue => "import:cue",
    WorklistNew => "worklist:new",
    WorklistNewWatched => "worklist:newWatched",
    WorklistRename => "worklist:rename",
    WorklistDuplicate => "worklist:duplicate",
    WorklistDelete => "worklist:delete",
    WorklistRemoveSelected => "worklist:removeSelected",
    EditUndo => "edit:undo",
    DialogCommandPalette => "dialog:commandPalette",
    LibraryFocusSearch => "library:focusSearch",
    PlaybackToggle => "playback:toggle",
    PlaybackStop => "playback:stop",
    PlaybackPrev => "playback:prev",
    PlaybackNext => "playback:next",
    PlaybackToggleMute => "playback:toggleMute",
    PlaybackModeSequential => "playback:mode:sequential",
    PlaybackModeRepeatAll => "playback:mode:repeat-all",
    PlaybackModeRepeatOne => "playback:mode:repeat-one",
    PlaybackModeShuffle => "playback:mode:shuffle",
    AudioDspWindow => "audio:dspWindow",
    AudioToggleDsp => "audio:toggleDsp",
    ViewToggleEditLayout => "view:toggleEditLayout",
    ViewResetLayout => "view:resetLayout",
    ViewThemeSystem => "view:theme:system",
    ViewThemeLight => "view:theme:light",
    ViewThemeDark => "view:theme:dark",
    ViewLocaleEnUS => "view:locale:en-US",
    ViewLocaleZhHans => "view:locale:zh-Hans",
    ViewLocaleZhHantHK => "view:locale:zh-Hant-HK",
    ViewLocaleZhHantTW => "view:locale:zh-Hant-TW",
    ViewLocaleJa => "view:locale:ja",
    ViewLocaleKo => "view:locale:ko",
    ViewLocaleAr => "view:locale:ar",
    ViewLocaleEs => "view:locale:es",
    ViewLocaleFr => "view:locale:fr",
    ViewLocaleRu => "view:locale:ru",
    HelpWelcomeWalkthrough => "help:welcomeWalkthrough",
}

impl fmt::Display for MenuAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::MenuAction;

    #[test]
    fn removed_actions_do_not_deserialize_and_audio_dsp_actions_round_trip() {
        for raw in [
            "\"dialog:organize\"",
            "\"dialog:duplicates\"",
            "\"view:toggleLeftDock\"",
            "\"view:toggleRightDock\"",
            "\"view:toggleBottomDock\"",
            "\"settings:playback\"",
            "\"playback:mode:random\"",
            "\"view:filter:clear\"",
            "\"view:column:reset\"",
        ] {
            assert!(
                serde_json::from_str::<MenuAction>(raw).is_err(),
                "{raw} must be unknown"
            );
        }

        for (action, wire) in [
            (MenuAction::AudioDspWindow, "audio:dspWindow"),
            (MenuAction::AudioToggleDsp, "audio:toggleDsp"),
            (MenuAction::ViewToggleEditLayout, "view:toggleEditLayout"),
            (
                MenuAction::HelpWelcomeWalkthrough,
                "help:welcomeWalkthrough",
            ),
        ] {
            assert_eq!(action.as_str(), wire);
            assert_eq!(MenuAction::from_code(wire), Some(action));
            let json = serde_json::to_string(&action).unwrap();
            assert_eq!(json, format!("\"{wire}\""));
            assert_eq!(serde_json::from_str::<MenuAction>(&json).unwrap(), action);
        }
    }
}
