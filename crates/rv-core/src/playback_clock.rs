//! Lock-free monotonic millisecond playback clock interpolation.

/// Interpolates the current playback position from the most recent player sync
/// using a caller-supplied monotonic millisecond timestamp (`now_ms`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlaybackClock {
    track_id: Option<i64>,
    base_position_sec: f64,
    duration_sec: f64,
    playing: bool,
    anchor_ms: u64,
}

impl PlaybackClock {
    /// Creates an idle clock with no loaded track.
    pub const fn new() -> Self {
        Self {
            track_id: None,
            base_position_sec: 0.0,
            duration_sec: 0.0,
            playing: false,
            anchor_ms: 0,
        }
    }

    /// Snapshots player state at `now_ms`, clamping negative or out-of-range inputs.
    pub fn sync(
        &mut self,
        track_id: Option<i64>,
        position_sec: f64,
        duration_sec: f64,
        playing: bool,
        now_ms: u64,
    ) {
        if track_id.is_none() {
            self.track_id = None;
            self.base_position_sec = 0.0;
            self.duration_sec = 0.0;
            self.playing = false;
            self.anchor_ms = now_ms;
            return;
        }
        let duration = if duration_sec.is_finite() && duration_sec > 0.0 {
            duration_sec
        } else {
            0.0
        };
        let position = if position_sec.is_finite() && position_sec > 0.0 {
            if duration > 0.0 {
                position_sec.min(duration)
            } else {
                position_sec
            }
        } else {
            0.0
        };
        self.track_id = track_id;
        self.base_position_sec = position;
        self.duration_sec = duration;
        self.playing = playing;
        self.anchor_ms = now_ms;
    }

    /// Returns `(track_id, position_sec)` interpolated at `now_ms`.
    pub fn position_at(&self, now_ms: u64) -> (Option<i64>, f64) {
        let Some(track_id) = self.track_id else {
            return (None, 0.0);
        };
        if !self.playing {
            return (Some(track_id), self.base_position_sec);
        }
        let elapsed_ms = now_ms.saturating_sub(self.anchor_ms);
        let advanced = self.base_position_sec + (elapsed_ms as f64) / 1000.0;
        let clamped = if self.duration_sec > 0.0 {
            advanced.clamp(0.0, self.duration_sec)
        } else {
            advanced.max(0.0)
        };
        (Some(track_id), clamped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_clock_interpolates_only_while_playing_and_clamps_to_duration() {
        let mut clock = PlaybackClock::new();
        clock.sync(Some(7), 12.0, 15.0, true, 1_000);
        assert_eq!(clock.position_at(2_500), (Some(7), 13.5));
        assert_eq!(clock.position_at(9_000), (Some(7), 15.0));
        clock.sync(Some(7), 13.5, 15.0, false, 2_500);
        assert_eq!(clock.position_at(5_000), (Some(7), 13.5));
    }

    #[test]
    fn playback_clock_handles_idle_non_finite_and_backward_timestamps() {
        let mut clock = PlaybackClock::new();
        assert_eq!(clock.position_at(500), (None, 0.0));

        clock.sync(Some(9), f64::NAN, f64::INFINITY, true, 2_000);
        assert_eq!(clock.position_at(1_500), (Some(9), 0.0));
        assert_eq!(clock.position_at(3_250), (Some(9), 1.25));

        clock.sync(None, 5.0, 10.0, true, 4_000);
        assert_eq!(clock.position_at(5_000), (None, 0.0));
    }
}
