//! Names of the built-in library tools.
//!
//! The UI keys write receipts, undo actions and trace rows on these, and history
//! compaction keys its summaries on them, so every crate reads the names from here.

pub const LIST_WORKLISTS: &str = "list_worklists";
pub const LIBRARY_OVERVIEW: &str = "library_overview";
pub const SEARCH_TRACKS: &str = "search_tracks";
pub const GET_TRACKS: &str = "get_tracks";
pub const LIST_ALBUMS: &str = "list_albums";
pub const ALBUM_TRACKS: &str = "album_tracks";
pub const LIST_VALUES: &str = "list_values";
pub const LIST_ARTIST_VARIANTS: &str = "list_artist_variants";
pub const UPDATE_TAGS: &str = "update_tags";
pub const SET_COVER: &str = "set_cover";
pub const UNDO_EDIT: &str = "undo_edit";
pub const IMPORT_PATHS: &str = "import_paths";
pub const REMOVE_FROM_WORKLIST: &str = "remove_from_worklist";
pub const TRANSCODE_TRACKS: &str = "transcode_tracks";
pub const ANALYZE_AUDIO_FORENSICS: &str = "analyze_audio_forensics";
pub const COMPARE_TRACK_MASTERINGS: &str = "compare_track_masterings";
pub const GET_DSP_CHAIN: &str = "get_dsp_chain";
pub const APPLY_DSP_PRESET: &str = "apply_dsp_preset";

/// Every built-in library tool, in registration order.
pub const ALL: [&str; 18] = [
    LIST_WORKLISTS,
    LIBRARY_OVERVIEW,
    SEARCH_TRACKS,
    GET_TRACKS,
    LIST_ALBUMS,
    ALBUM_TRACKS,
    LIST_VALUES,
    LIST_ARTIST_VARIANTS,
    UPDATE_TAGS,
    SET_COVER,
    UNDO_EDIT,
    IMPORT_PATHS,
    REMOVE_FROM_WORKLIST,
    TRANSCODE_TRACKS,
    ANALYZE_AUDIO_FORENSICS,
    COMPARE_TRACK_MASTERINGS,
    GET_DSP_CHAIN,
    APPLY_DSP_PRESET,
];

/// Tools that change the library or DSP state. The UI renders their results as write receipts.
pub const WRITES: [&str; 6] = [
    UPDATE_TAGS,
    SET_COVER,
    TRANSCODE_TRACKS,
    IMPORT_PATHS,
    REMOVE_FROM_WORKLIST,
    APPLY_DSP_PRESET,
];

/// Writes whose result carries an edit batch id that can be diffed and undone.
pub const UNDOABLE_WRITES: [&str; 2] = [UPDATE_TAGS, SET_COVER];
