use gpui_kit::{Modifiers, Pixels};

/// Shared precision drag state for `VerticalFader` and `TrackSlider`.
///
/// Preserves thumb-grab offsets (`0 px` initial jump), performs zero-jump incremental `Shift`
/// `0.1×` normalized accumulation, supports `Alt+Click`/`Double-Click` resets, and reverts to
/// `initial_value` on `Escape`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DragPrecisionState {
    pub active: bool,
    pub last_pos: Pixels,
    pub accum_norm: f32,
    pub initial_value: f32,
    pub grab_offset_px: f32,
}

impl DragPrecisionState {
    /// Returns `true` when a pointer gesture (`Alt+Click` or `Double-Click`) requests value reset.
    pub const fn is_reset_gesture(click_count: usize, modifiers: Modifiers) -> bool {
        click_count >= 2 || modifiers.alt
    }

    /// Converts a domain `value` in `min..=max` into a clamped `0.0..=1.0` fraction.
    pub fn value_to_norm(value: f32, min: f32, max: f32) -> f32 {
        let span = max - min;
        if !span.is_finite() || span.abs() <= 1.0e-6 {
            return 0.0;
        }
        ((value - min) / span).clamp(0.0, 1.0)
    }

    /// Maps normalized `0.0..=1.0` position back into `min..=max`, optionally snapped to `step`.
    pub fn quantize_value(norm: f32, min: f32, max: f32, step: f32) -> f32 {
        let clamped_norm = norm.clamp(0.0, 1.0);
        let raw = min + clamped_norm * (max - min);
        let bounded = raw.clamp(min.min(max), min.max(max));
        if step > 0.0 && step.is_finite() {
            ((bounded / step).round() * step).clamp(min.min(max), min.max(max))
        } else {
            bounded
        }
    }

    /// Starts a drag directly on the thumb, preserving `grab_offset_px` with zero jump.
    pub fn begin_thumb_drag(
        &mut self,
        pointer_along: Pixels,
        current_norm: f32,
        current_value: f32,
        thumb_center_along: Pixels,
    ) {
        self.active = true;
        self.last_pos = pointer_along;
        self.accum_norm = current_norm.clamp(0.0, 1.0);
        self.initial_value = current_value;
        self.grab_offset_px = (pointer_along - thumb_center_along).as_f32();
    }

    /// Starts a track press: preserves offset if `pointer_along` hits within `thumb_hit_radius_px`
    /// of the current thumb center, otherwise jumps immediately to the clicked track position.
    /// Returns the resulting initial normalized `0.0..=1.0` value.
    pub fn begin_track_press(
        &mut self,
        pointer_along: Pixels,
        track_start: Pixels,
        usable_px: f32,
        current_norm: f32,
        current_value: f32,
        thumb_hit_radius_px: f32,
        invert_axis: bool,
    ) -> f32 {
        let span = usable_px.max(1.0);
        let norm = current_norm.clamp(0.0, 1.0);
        let frac = if invert_axis { 1.0 - norm } else { norm };
        let thumb_center = track_start.as_f32() + frac * span;
        let ptr = pointer_along.as_f32();

        if (ptr - thumb_center).abs() <= thumb_hit_radius_px {
            self.active = true;
            self.last_pos = pointer_along;
            self.accum_norm = norm;
            self.initial_value = current_value;
            self.grab_offset_px = ptr - thumb_center;
            norm
        } else {
            let clicked_frac = ((ptr - track_start.as_f32()) / span).clamp(0.0, 1.0);
            let next_norm = if invert_axis {
                1.0 - clicked_frac
            } else {
                clicked_frac
            };
            self.active = true;
            self.last_pos = pointer_along;
            self.accum_norm = next_norm;
            self.initial_value = current_value;
            self.grab_offset_px = 0.0;
            next_norm
        }
    }

    /// Advances an active drag incrementally. Toggling `fine` (`Shift`) mid-drag scales only the
    /// incremental delta by `0.1×` so the thumb never jumps.
    pub fn update_drag(
        &mut self,
        pointer_along: Pixels,
        usable_px: f32,
        fine: bool,
        invert_axis: bool,
    ) -> Option<f32> {
        if !self.active {
            return None;
        }
        let raw_delta = (pointer_along - self.last_pos).as_f32();
        let signed_delta = if invert_axis { -raw_delta } else { raw_delta };
        self.last_pos = pointer_along;
        let scale = if fine { 0.1 } else { 1.0 };
        let span = usable_px.max(1.0);
        self.accum_norm = (self.accum_norm + (signed_delta / span) * scale).clamp(0.0, 1.0);
        Some(self.accum_norm)
    }

    /// Cancels an active drag (e.g. `Escape`), returning `Some(initial_value)` to restore.
    pub fn cancel(&mut self) -> Option<f32> {
        if !self.active {
            return None;
        }
        self.active = false;
        self.grab_offset_px = 0.0;
        Some(self.initial_value)
    }

    /// Ends an active drag normally on pointer release.
    pub fn finish(&mut self) {
        self.active = false;
        self.grab_offset_px = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

    use super::*;

    #[test]
    fn drag_precision_preserves_thumb_grab_and_zero_jump_shift_fine_mode() {
        let mut drag = DragPrecisionState::default();
        // Thumb is at 50% on a 100px track starting at x=20 (center = 70), pressed at 74 (+4px grab).
        let initial_norm = drag.begin_track_press(px(74.), px(20.), 100.0, 0.50, 0.0, 8.0, false);
        assert_eq!(initial_norm, 0.50);
        assert_eq!(drag.grab_offset_px, 4.0);

        // Move +10px normally -> +0.10 -> 0.60.
        assert_eq!(drag.update_drag(px(84.), 100.0, false, false), Some(0.60));
        // Toggle Shift mid-drag without jump: move +10px finely -> +0.01 -> 0.61.
        assert!((drag.update_drag(px(94.), 100.0, true, false).unwrap() - 0.61).abs() < 1e-6);
        // Release Shift mid-drag without jump: move +10px -> +0.10 -> 0.71.
        assert!((drag.update_drag(px(104.), 100.0, false, false).unwrap() - 0.71).abs() < 1e-6);

        // Cancel reverts to initial_value (0.0).
        assert_eq!(drag.cancel(), Some(0.0));
        assert!(!drag.active);

        // Empty track press jumps directly with 0 grab offset.
        let jumped = drag.begin_track_press(px(95.), px(20.), 100.0, 0.25, -6.0, 6.0, false);
        assert_eq!(jumped, 0.75);
        assert_eq!(drag.grab_offset_px, 0.0);

        // Vertical / RTL inverted axis: dragging up (-10px) increases normalized value.
        drag.begin_thumb_drag(px(50.), 0.50, 0.0, px(50.));
        assert!((drag.update_drag(px(40.), 100.0, false, true).unwrap() - 0.60).abs() < 1e-6);
    }
}
