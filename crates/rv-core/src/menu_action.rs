//! Native menu actions. Wire strings match `MenuActionSchema` exactly.
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MenuAction {
    #[serde(rename = "settings:general")]
    SettingsGeneral,
    #[serde(rename = "settings:playback")]
    SettingsPlayback,
    #[serde(rename = "settings:about")]
    SettingsAbout,
    #[serde(rename = "import:folder")]
    ImportFolder,
    #[serde(rename = "import:files")]
    ImportFiles,
    #[serde(rename = "import:cue")]
    ImportCue,
    #[serde(rename = "worklist:new")]
    WorklistNew,
    #[serde(rename = "worklist:rename")]
    WorklistRename,
    #[serde(rename = "worklist:duplicate")]
    WorklistDuplicate,
    #[serde(rename = "worklist:delete")]
    WorklistDelete,
    #[serde(rename = "worklist:removeSelected")]
    WorklistRemoveSelected,
    #[serde(rename = "edit:undo")]
    EditUndo,
    #[serde(rename = "dialog:commandPalette")]
    DialogCommandPalette,
    #[serde(rename = "library:focusSearch")]
    LibraryFocusSearch,
    #[serde(rename = "playback:toggle")]
    PlaybackToggle,
    #[serde(rename = "playback:stop")]
    PlaybackStop,
    #[serde(rename = "playback:prev")]
    PlaybackPrev,
    #[serde(rename = "playback:next")]
    PlaybackNext,
    #[serde(rename = "playback:toggleMute")]
    PlaybackToggleMute,
    #[serde(rename = "playback:mode:sequential")]
    PlaybackModeSequential,
    #[serde(rename = "playback:mode:repeat-all")]
    PlaybackModeRepeatAll,
    #[serde(rename = "playback:mode:repeat-one")]
    PlaybackModeRepeatOne,
    #[serde(rename = "playback:mode:random")]
    PlaybackModeRandom,
    #[serde(rename = "playback:mode:shuffle")]
    PlaybackModeShuffle,
    #[serde(rename = "view:toggleEditLayout")]
    ViewToggleEditLayout,
    #[serde(rename = "view:resetLayout")]
    ViewResetLayout,
    #[serde(rename = "view:column:reset")]
    ViewColumnReset,
    #[serde(rename = "view:column:toggle:title")]
    ViewColumnToggleTitle,
    #[serde(rename = "view:column:toggle:artist")]
    ViewColumnToggleArtist,
    #[serde(rename = "view:column:toggle:album")]
    ViewColumnToggleAlbum,
    #[serde(rename = "view:column:toggle:albumArtist")]
    ViewColumnToggleAlbumArtist,
    #[serde(rename = "view:column:toggle:genre")]
    ViewColumnToggleGenre,
    #[serde(rename = "view:column:toggle:trackNo")]
    ViewColumnToggleTrackNo,
    #[serde(rename = "view:column:toggle:discNo")]
    ViewColumnToggleDiscNo,
    #[serde(rename = "view:column:toggle:year")]
    ViewColumnToggleYear,
    #[serde(rename = "view:column:toggle:format")]
    ViewColumnToggleFormat,
    #[serde(rename = "view:column:toggle:duration")]
    ViewColumnToggleDuration,
    #[serde(rename = "view:column:toggle:cover")]
    ViewColumnToggleCover,
    #[serde(rename = "view:column:toggle:sampleSpec")]
    ViewColumnToggleSampleSpec,
    #[serde(rename = "view:column:toggle:bitrate")]
    ViewColumnToggleBitrate,
    #[serde(rename = "view:column:toggle:size")]
    ViewColumnToggleSize,
    #[serde(rename = "view:column:toggle:path")]
    ViewColumnTogglePath,
    #[serde(rename = "view:column:toggle:added-at")]
    ViewColumnToggleAddedAt,
    #[serde(rename = "view:filter:clear")]
    ViewFilterClear,
    #[serde(rename = "view:filter:cover:all")]
    ViewFilterCoverAll,
    #[serde(rename = "view:filter:cover:present")]
    ViewFilterCoverPresent,
    #[serde(rename = "view:filter:cover:missing")]
    ViewFilterCoverMissing,
    #[serde(rename = "view:filter:format:all")]
    ViewFilterFormatAll,
    #[serde(rename = "view:filter:format:flac")]
    ViewFilterFormatFlac,
    #[serde(rename = "view:filter:format:mp3")]
    ViewFilterFormatMp3,
    #[serde(rename = "view:filter:format:m4a")]
    ViewFilterFormatM4a,
    #[serde(rename = "view:filter:format:aac")]
    ViewFilterFormatAac,
    #[serde(rename = "view:filter:format:opus")]
    ViewFilterFormatOpus,
    #[serde(rename = "view:filter:format:wav")]
    ViewFilterFormatWav,
    #[serde(rename = "view:filter:format:ogg")]
    ViewFilterFormatOgg,
    #[serde(rename = "view:filter:format:aiff")]
    ViewFilterFormatAiff,
    #[serde(rename = "view:theme:system")]
    ViewThemeSystem,
    #[serde(rename = "view:theme:light")]
    ViewThemeLight,
    #[serde(rename = "view:theme:dark")]
    ViewThemeDark,
    #[serde(rename = "view:locale:en-US")]
    ViewLocaleEnUS,
    #[serde(rename = "view:locale:zh-Hans")]
    ViewLocaleZhHans,
    #[serde(rename = "view:locale:zh-Hant-HK")]
    ViewLocaleZhHantHK,
    #[serde(rename = "view:locale:zh-Hant-TW")]
    ViewLocaleZhHantTW,
    #[serde(rename = "view:locale:ja")]
    ViewLocaleJa,
    #[serde(rename = "view:locale:ko")]
    ViewLocaleKo,
    #[serde(rename = "view:locale:ar")]
    ViewLocaleAr,
    #[serde(rename = "view:locale:es")]
    ViewLocaleEs,
    #[serde(rename = "view:locale:fr")]
    ViewLocaleFr,
    #[serde(rename = "view:locale:ru")]
    ViewLocaleRu,
    #[serde(rename = "help:welcomeWalkthrough")]
    HelpWelcomeWalkthrough,
}

impl MenuAction {
    pub const ALL: [Self; 70] = [
        Self::SettingsGeneral,
        Self::SettingsPlayback,
        Self::SettingsAbout,
        Self::ImportFolder,
        Self::ImportFiles,
        Self::ImportCue,
        Self::WorklistNew,
        Self::WorklistRename,
        Self::WorklistDuplicate,
        Self::WorklistDelete,
        Self::WorklistRemoveSelected,
        Self::EditUndo,
        Self::DialogCommandPalette,
        Self::LibraryFocusSearch,
        Self::PlaybackToggle,
        Self::PlaybackStop,
        Self::PlaybackPrev,
        Self::PlaybackNext,
        Self::PlaybackToggleMute,
        Self::PlaybackModeSequential,
        Self::PlaybackModeRepeatAll,
        Self::PlaybackModeRepeatOne,
        Self::PlaybackModeRandom,
        Self::PlaybackModeShuffle,
        Self::ViewToggleEditLayout,
        Self::ViewResetLayout,
        Self::ViewColumnReset,
        Self::ViewColumnToggleTitle,
        Self::ViewColumnToggleArtist,
        Self::ViewColumnToggleAlbum,
        Self::ViewColumnToggleAlbumArtist,
        Self::ViewColumnToggleGenre,
        Self::ViewColumnToggleTrackNo,
        Self::ViewColumnToggleDiscNo,
        Self::ViewColumnToggleYear,
        Self::ViewColumnToggleFormat,
        Self::ViewColumnToggleDuration,
        Self::ViewColumnToggleCover,
        Self::ViewColumnToggleSampleSpec,
        Self::ViewColumnToggleBitrate,
        Self::ViewColumnToggleSize,
        Self::ViewColumnTogglePath,
        Self::ViewColumnToggleAddedAt,
        Self::ViewFilterClear,
        Self::ViewFilterCoverAll,
        Self::ViewFilterCoverPresent,
        Self::ViewFilterCoverMissing,
        Self::ViewFilterFormatAll,
        Self::ViewFilterFormatFlac,
        Self::ViewFilterFormatMp3,
        Self::ViewFilterFormatM4a,
        Self::ViewFilterFormatAac,
        Self::ViewFilterFormatOpus,
        Self::ViewFilterFormatWav,
        Self::ViewFilterFormatOgg,
        Self::ViewFilterFormatAiff,
        Self::ViewThemeSystem,
        Self::ViewThemeLight,
        Self::ViewThemeDark,
        Self::ViewLocaleEnUS,
        Self::ViewLocaleZhHans,
        Self::ViewLocaleZhHantHK,
        Self::ViewLocaleZhHantTW,
        Self::ViewLocaleJa,
        Self::ViewLocaleKo,
        Self::ViewLocaleAr,
        Self::ViewLocaleEs,
        Self::ViewLocaleFr,
        Self::ViewLocaleRu,
        Self::HelpWelcomeWalkthrough,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SettingsGeneral => "settings:general",
            Self::SettingsPlayback => "settings:playback",
            Self::SettingsAbout => "settings:about",
            Self::ImportFolder => "import:folder",
            Self::ImportFiles => "import:files",
            Self::ImportCue => "import:cue",
            Self::WorklistNew => "worklist:new",
            Self::WorklistRename => "worklist:rename",
            Self::WorklistDuplicate => "worklist:duplicate",
            Self::WorklistDelete => "worklist:delete",
            Self::WorklistRemoveSelected => "worklist:removeSelected",
            Self::EditUndo => "edit:undo",
            Self::DialogCommandPalette => "dialog:commandPalette",
            Self::LibraryFocusSearch => "library:focusSearch",
            Self::PlaybackToggle => "playback:toggle",
            Self::PlaybackStop => "playback:stop",
            Self::PlaybackPrev => "playback:prev",
            Self::PlaybackNext => "playback:next",
            Self::PlaybackToggleMute => "playback:toggleMute",
            Self::PlaybackModeSequential => "playback:mode:sequential",
            Self::PlaybackModeRepeatAll => "playback:mode:repeat-all",
            Self::PlaybackModeRepeatOne => "playback:mode:repeat-one",
            Self::PlaybackModeRandom => "playback:mode:random",
            Self::PlaybackModeShuffle => "playback:mode:shuffle",
            Self::ViewToggleEditLayout => "view:toggleEditLayout",
            Self::ViewResetLayout => "view:resetLayout",
            Self::ViewColumnReset => "view:column:reset",
            Self::ViewColumnToggleTitle => "view:column:toggle:title",
            Self::ViewColumnToggleArtist => "view:column:toggle:artist",
            Self::ViewColumnToggleAlbum => "view:column:toggle:album",
            Self::ViewColumnToggleAlbumArtist => "view:column:toggle:albumArtist",
            Self::ViewColumnToggleGenre => "view:column:toggle:genre",
            Self::ViewColumnToggleTrackNo => "view:column:toggle:trackNo",
            Self::ViewColumnToggleDiscNo => "view:column:toggle:discNo",
            Self::ViewColumnToggleYear => "view:column:toggle:year",
            Self::ViewColumnToggleFormat => "view:column:toggle:format",
            Self::ViewColumnToggleDuration => "view:column:toggle:duration",
            Self::ViewColumnToggleCover => "view:column:toggle:cover",
            Self::ViewColumnToggleSampleSpec => "view:column:toggle:sampleSpec",
            Self::ViewColumnToggleBitrate => "view:column:toggle:bitrate",
            Self::ViewColumnToggleSize => "view:column:toggle:size",
            Self::ViewColumnTogglePath => "view:column:toggle:path",
            Self::ViewColumnToggleAddedAt => "view:column:toggle:added-at",
            Self::ViewFilterClear => "view:filter:clear",
            Self::ViewFilterCoverAll => "view:filter:cover:all",
            Self::ViewFilterCoverPresent => "view:filter:cover:present",
            Self::ViewFilterCoverMissing => "view:filter:cover:missing",
            Self::ViewFilterFormatAll => "view:filter:format:all",
            Self::ViewFilterFormatFlac => "view:filter:format:flac",
            Self::ViewFilterFormatMp3 => "view:filter:format:mp3",
            Self::ViewFilterFormatM4a => "view:filter:format:m4a",
            Self::ViewFilterFormatAac => "view:filter:format:aac",
            Self::ViewFilterFormatOpus => "view:filter:format:opus",
            Self::ViewFilterFormatWav => "view:filter:format:wav",
            Self::ViewFilterFormatOgg => "view:filter:format:ogg",
            Self::ViewFilterFormatAiff => "view:filter:format:aiff",
            Self::ViewThemeSystem => "view:theme:system",
            Self::ViewThemeLight => "view:theme:light",
            Self::ViewThemeDark => "view:theme:dark",
            Self::ViewLocaleEnUS => "view:locale:en-US",
            Self::ViewLocaleZhHans => "view:locale:zh-Hans",
            Self::ViewLocaleZhHantHK => "view:locale:zh-Hant-HK",
            Self::ViewLocaleZhHantTW => "view:locale:zh-Hant-TW",
            Self::ViewLocaleJa => "view:locale:ja",
            Self::ViewLocaleKo => "view:locale:ko",
            Self::ViewLocaleAr => "view:locale:ar",
            Self::ViewLocaleEs => "view:locale:es",
            Self::ViewLocaleFr => "view:locale:fr",
            Self::ViewLocaleRu => "view:locale:ru",
            Self::HelpWelcomeWalkthrough => "help:welcomeWalkthrough",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.as_str() == code)
    }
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
