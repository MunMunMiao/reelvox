//! Native menu actions. Wire strings match `MenuActionSchema` exactly.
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
    SettingsPlayback => "settings:playback",
    SettingsAbout => "settings:about",
    ImportFolder => "import:folder",
    ImportFiles => "import:files",
    ImportCue => "import:cue",
    WorklistNew => "worklist:new",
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
    PlaybackModeRandom => "playback:mode:random",
    PlaybackModeShuffle => "playback:mode:shuffle",
    ViewToggleEditLayout => "view:toggleEditLayout",
    ViewResetLayout => "view:resetLayout",
    ViewColumnReset => "view:column:reset",
    ViewColumnToggleTitle => "view:column:toggle:title",
    ViewColumnToggleArtist => "view:column:toggle:artist",
    ViewColumnToggleAlbum => "view:column:toggle:album",
    ViewColumnToggleAlbumArtist => "view:column:toggle:albumArtist",
    ViewColumnToggleGenre => "view:column:toggle:genre",
    ViewColumnToggleTrackNo => "view:column:toggle:trackNo",
    ViewColumnToggleDiscNo => "view:column:toggle:discNo",
    ViewColumnToggleYear => "view:column:toggle:year",
    ViewColumnToggleFormat => "view:column:toggle:format",
    ViewColumnToggleDuration => "view:column:toggle:duration",
    ViewColumnToggleCover => "view:column:toggle:cover",
    ViewColumnToggleSampleSpec => "view:column:toggle:sampleSpec",
    ViewColumnToggleBitrate => "view:column:toggle:bitrate",
    ViewColumnToggleSize => "view:column:toggle:size",
    ViewColumnTogglePath => "view:column:toggle:path",
    ViewColumnToggleAddedAt => "view:column:toggle:added-at",
    ViewFilterClear => "view:filter:clear",
    ViewFilterCoverAll => "view:filter:cover:all",
    ViewFilterCoverPresent => "view:filter:cover:present",
    ViewFilterCoverMissing => "view:filter:cover:missing",
    ViewFilterFormatAll => "view:filter:format:all",
    ViewFilterFormatFlac => "view:filter:format:flac",
    ViewFilterFormatMp3 => "view:filter:format:mp3",
    ViewFilterFormatM4a => "view:filter:format:m4a",
    ViewFilterFormatAac => "view:filter:format:aac",
    ViewFilterFormatOpus => "view:filter:format:opus",
    ViewFilterFormatWav => "view:filter:format:wav",
    ViewFilterFormatOgg => "view:filter:format:ogg",
    ViewFilterFormatAiff => "view:filter:format:aiff",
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
    fn removed_actions_do_not_deserialize_and_new_canvas_actions_round_trip() {
        for raw in [
            "\"dialog:organize\"",
            "\"dialog:duplicates\"",
            "\"view:toggleLeftDock\"",
            "\"view:toggleRightDock\"",
            "\"view:toggleBottomDock\"",
        ] {
            assert!(
                serde_json::from_str::<MenuAction>(raw).is_err(),
                "{raw} must be unknown"
            );
        }
        assert_eq!(MenuAction::ALL.len(), 70);
        assert!(
            MenuAction::ALL
                .iter()
                .all(|action| !matches!(action.as_str(), "dialog:organize" | "dialog:duplicates"))
        );

        for (action, wire) in [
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
