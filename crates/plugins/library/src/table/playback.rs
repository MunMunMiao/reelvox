use rv_app::PlayerStatus;

use crate::state::LibraryState;

pub(super) fn is_track_currently_active(state: &LibraryState, track_id: i64) -> bool {
    state.player().track_id() == Some(track_id)
        && !matches!(
            state.player().status,
            PlayerStatus::Idle | PlayerStatus::Error
        )
}

pub(super) fn is_track_currently_playing(state: &LibraryState, track_id: i64) -> bool {
    state.player().track_id() == Some(track_id) && state.player().status == PlayerStatus::Playing
}

pub(super) fn play_or_toggle_track_by_id(state: &LibraryState, track_id: i64) {
    let query = state.query().clone();
    state
        .app()
        .playback()
        .play_or_toggle_track(track_id, Some(query));
}

pub(super) fn toggle_play_pause_or_active(state: &LibraryState) {
    let snapshot = state.player();
    if snapshot.track_id().is_some()
        && !matches!(snapshot.status, PlayerStatus::Idle | PlayerStatus::Error)
    {
        state.app().playback().toggle_play_pause();
    } else if let Some(active) = state
        .active_track_id()
        .or_else(|| state.selected_track_ids().first().copied())
        .or_else(|| state.track_row_ids().first().copied())
    {
        play_or_toggle_track_by_id(state, active);
    }
}
