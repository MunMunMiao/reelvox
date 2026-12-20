//! Image sizing, bounded cursor-anchored zoom, and frame-rate-independent zoom smoothing
//! shared by the lightbox and cover viewer.

use std::time::Instant;

use gpui_kit::{Pixels, ScrollDelta};

pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 8.0;
pub const DOUBLE_CLICK_ZOOM: f32 = 2.2;

/// Exponential zoom sensitivity per pixel for unmodified precise scroll (trackpad / Magic Mouse).
/// Calibrated so a typical ~200 px macOS trackpad swipe zooms ~1.5x and a ~50 px smooth mouse
/// notch matches the discrete 1.12x wheel step.
pub const PRECISE_SCROLL_ZOOM_SENSITIVITY: f32 = 0.0022;
/// Exponential zoom sensitivity per pixel for Ctrl+scroll gestures.
pub const MODIFIED_SCROLL_ZOOM_SENSITIVITY: f32 = 0.005;
/// Soft per-event pixel ceiling (`tanh` compression) so sudden velocity spikes stay controlled.
const MAX_PRECISE_EVENT_PX: f32 = 48.0;
/// Soft per-event pixel ceiling for modified (`Ctrl`+pixel scroll) streams.
const MAX_MODIFIED_EVENT_PX: f32 = 64.0;
/// Discrete wheel-notch multiplier for notched mouse wheels (`ScrollDelta::Lines`).
const DISCRETE_WHEEL_STEP: f32 = 1.12;
/// Exponential zoom sensitivity per pixel for Ctrl+discrete-line wheel gestures.
const DISCRETE_MODIFIED_SENSITIVITY: f32 = 0.01;
/// Time constant (seconds) for smoothing continuous trackpad pixel-scroll bursts.
pub const PRECISE_ZOOM_SMOOTH_TAU_SECS: f32 = 0.028;
/// Time constant (seconds) for smoothing discrete zoom steps (notched wheel, buttons, double-click).
pub const DISCRETE_ZOOM_SMOOTH_TAU_SECS: f32 = 0.055;
/// Minimum sliver of artwork kept inside the viewport during unconstrained fallback pans.
const MIN_VISIBLE_PAN_MARGIN_PX: f32 = 48.0;

/// Fit inside 90% width / 78% height, upscaling at most 2.5x, then apply `zoom`.
pub fn fitted_image_box(
    image_w: f32,
    image_h: f32,
    viewport_w: f32,
    viewport_h: f32,
    zoom: f32,
) -> (f32, f32) {
    let max_w = (viewport_w * 0.90).max(1.0);
    let max_h = (viewport_h * 0.78).max(1.0);
    let image_w = image_w.max(1.0);
    let image_h = image_h.max(1.0);
    let fit = (max_w / image_w).min(max_h / image_h).min(2.5);
    let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    (image_w * fit * zoom, image_h * fit * zoom)
}

/// Cursor-anchored zoom. Point gestures always clear pan at 1:1 or below;
/// factor zooms clear it only on zoom-out, even when clamped at MIN_ZOOM.
#[expect(
    clippy::too_many_arguments,
    reason = "pure geometry over scalar zoom, pan, cursor and centre coordinates, tested directly"
)]
pub fn anchor_zoom(
    scale: f32,
    pan_x: f32,
    pan_y: f32,
    target: f32,
    cursor_x: f32,
    cursor_y: f32,
    center_x: f32,
    center_y: f32,
    reset_any_subunit: bool,
) -> (f32, f32, f32) {
    let next = target.clamp(MIN_ZOOM, MAX_ZOOM);
    if next <= 1.001 && (reset_any_subunit || target < scale) {
        return (next, 0.0, 0.0);
    }
    let current = if scale <= f32::EPSILON { 1.0 } else { scale };
    let dx = cursor_x - center_x;
    let dy = cursor_y - center_y;
    let ratio = next / current;
    (next, dx - (dx - pan_x) * ratio, dy - (dy - pan_y) * ratio)
}

/// Clamps a pointer position into the currently rendered image rectangle so zooming while
/// hovering over the surrounding backdrop anchors to the nearest artwork edge rather than empty
/// space.
pub fn clamp_anchor_to_image(
    cursor_x: f32,
    cursor_y: f32,
    image_w: f32,
    image_h: f32,
    pan_x: f32,
    pan_y: f32,
    center_x: f32,
    center_y: f32,
) -> (f32, f32) {
    let half_w = image_w.max(0.0) * 0.5;
    let half_h = image_h.max(0.0) * 0.5;
    let img_cx = center_x + pan_x;
    let img_cy = center_y + pan_y;
    (
        cursor_x.clamp(img_cx - half_w, img_cx + half_w),
        cursor_y.clamp(img_cy - half_h, img_cy + half_h),
    )
}

/// Viewport-fit pan bounds for zoom: keeps an axis centered while the artwork fits inside the
/// viewport (`image <= viewport`), and keeps artwork edges flush with or beyond the viewport
/// edges once it overflows (`image > viewport`).
///
/// Because `((image - viewport) * 0.5).max(0.0)` varies continuously to `0.0` as the image
/// shrinks to fit, zooming back out never teleports when crossing `100%` and zooming in never
/// exposes dead voids on one side while clipping the opposite edge.
pub fn clamp_viewport_pan(
    pan_x: f32,
    pan_y: f32,
    image_w: f32,
    image_h: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32) {
    if viewport_w <= 0.0 || viewport_h <= 0.0 {
        return (pan_x, pan_y);
    }
    let max_x = ((image_w.max(0.0) - viewport_w) * 0.5).max(0.0);
    let max_y = ((image_h.max(0.0) - viewport_h) * 0.5).max(0.0);
    (pan_x.clamp(-max_x, max_x), pan_y.clamp(-max_y, max_y))
}

/// Cursor-anchored zoom bounded to the rendered artwork and viewport edges.
///
/// Prevents zooming in from `< 100%` (or with the cursor over empty backdrop) from flinging the
/// image off-screen, eliminates dead black margins while zoomed past viewport bounds, and smoothly
/// glides pan back to `(0, 0)` before crossing `100%` on zoom-out.
#[expect(
    clippy::too_many_arguments,
    reason = "pure geometry helper combining image fit, anchor clamping, and viewport pan clamping"
)]
pub fn anchor_zoom_in_viewport(
    scale: f32,
    pan_x: f32,
    pan_y: f32,
    target: f32,
    cursor_x: f32,
    cursor_y: f32,
    source_w: f32,
    source_h: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32, f32) {
    let clamped_target = target.clamp(MIN_ZOOM, MAX_ZOOM);
    if target >= scale && (clamped_target - scale).abs() <= f32::EPSILON {
        return (scale, pan_x, pan_y);
    }
    let center_x = viewport_w * 0.5;
    let center_y = viewport_h * 0.5;
    let (cur_w, cur_h) = fitted_image_box(source_w, source_h, viewport_w, viewport_h, scale);
    let (anchor_x, anchor_y) = clamp_anchor_to_image(
        cursor_x, cursor_y, cur_w, cur_h, pan_x, pan_y, center_x, center_y,
    );
    let (next_zoom, raw_x, raw_y) = anchor_zoom(
        scale, pan_x, pan_y, target, anchor_x, anchor_y, center_x, center_y, true,
    );
    let (next_w, next_h) = fitted_image_box(source_w, source_h, viewport_w, viewport_h, next_zoom);
    let (clamped_x, clamped_y) =
        clamp_viewport_pan(raw_x, raw_y, next_w, next_h, viewport_w, viewport_h);
    (next_zoom, clamped_x, clamped_y)
}

/// Wheel zoom factor for a DOM-signed vertical delta (negative zooms in).
/// Ctrl-wheel uses an exponential step; other discrete wheels step by 1.12.
pub fn wheel_zoom_factor(delta_y: f32, modified: bool) -> f32 {
    if delta_y.abs() < f32::EPSILON {
        return 1.0;
    }
    if modified {
        (-delta_y * DISCRETE_MODIFIED_SENSITIVITY).exp()
    } else if delta_y < 0.0 {
        DISCRETE_WHEEL_STEP
    } else {
        1.0 / DISCRETE_WHEEL_STEP
    }
}

/// Soft-compressed pixel zoom factor for precise `ScrollDelta::Pixels` streams.
pub fn precise_pixel_zoom_factor(dy: f32, modified: bool) -> f32 {
    if dy.abs() < f32::EPSILON {
        return 1.0;
    }
    let (sensitivity, max_event_px) = if modified {
        (MODIFIED_SCROLL_ZOOM_SENSITIVITY, MAX_MODIFIED_EVENT_PX)
    } else {
        (PRECISE_SCROLL_ZOOM_SENSITIVITY, MAX_PRECISE_EVENT_PX)
    };
    let effective_dy = max_event_px * (dy / max_event_px).tanh();
    (effective_dy * sensitivity).exp()
}

/// Zoom factor for a GPUI [`ScrollDelta`], distinguishing smooth trackpad/Magic Mouse pixel
/// streams (`ScrollDelta::Pixels`) from notched mouse wheels (`ScrollDelta::Lines`).
///
/// Precise pixel streams scale smoothly with `tanh`-compressed `delta.y` (so 60-120 Hz trackpad
/// micro-deltas stay linear while sudden velocity spikes cannot explode zoom in one event) and
/// ignore horizontal-dominant swipes.
pub fn scroll_zoom_factor(delta: ScrollDelta, line_height: Pixels, modified: bool) -> f32 {
    let pixels = delta.pixel_delta(line_height);
    let dy = pixels.y.as_f32();
    if dy.abs() < f32::EPSILON || pixels.x.as_f32().abs() > dy.abs() {
        return 1.0;
    }
    if delta.precise() {
        precise_pixel_zoom_factor(dy, modified)
    } else {
        wheel_zoom_factor(-dy, modified)
    }
}

/// Keeps dragged artwork cleanly bounded inside the viewport:
/// - when `image > viewport`, stops at the artwork edges so dragging cannot reveal dead black void;
/// - when `image <= viewport`, keeps the full artwork within the viewport (or at least a 48 px
///   grabbable margin for tiny images/panes).
pub fn clamp_pan(
    pan_x: f32,
    pan_y: f32,
    image_w: f32,
    image_h: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> (f32, f32) {
    if viewport_w <= 0.0 || viewport_h <= 0.0 {
        return (pan_x, pan_y);
    }
    let axis_max = |img: f32, vp: f32| {
        let img = img.max(0.0);
        if img > vp {
            (img - vp) * 0.5
        } else {
            let inside = (vp - img) * 0.5;
            let margin = MIN_VISIBLE_PAN_MARGIN_PX.min(img * 0.5).min(vp * 0.5);
            inside.min(((vp + img) * 0.5 - margin).max(0.0)).max(0.0)
        }
    };
    let max_x = axis_max(image_w, viewport_w);
    let max_y = axis_max(image_h, viewport_h);
    (pan_x.clamp(-max_x, max_x), pan_y.clamp(-max_y, max_y))
}

/// Frame-rate-independent visual transform smoother operating in log-zoom space with
/// scale-proportional pan interpolation so the anchored cursor point stays stationary on every
/// intermediate frame.
#[derive(Debug, Clone, Copy)]
pub struct ZoomSmoother {
    display_zoom: f32,
    display_pan_x: f32,
    display_pan_y: f32,
    tau_secs: f32,
    last_tick: Option<Instant>,
}

impl Default for ZoomSmoother {
    fn default() -> Self {
        Self::new(1.0, 0.0, 0.0)
    }
}

impl ZoomSmoother {
    pub const fn new(zoom: f32, pan_x: f32, pan_y: f32) -> Self {
        Self {
            display_zoom: zoom,
            display_pan_x: pan_x,
            display_pan_y: pan_y,
            tau_secs: PRECISE_ZOOM_SMOOTH_TAU_SECS,
            last_tick: None,
        }
    }

    /// Immediately aligns the visual transform with the target (used on drag, pinch, reset on
    /// new image, and `reduce_motion`).
    pub fn snap(&mut self, zoom: f32, pan_x: f32, pan_y: f32) {
        self.display_zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.display_pan_x = pan_x;
        self.display_pan_y = pan_y;
        self.last_tick = None;
    }

    /// Arms or updates the smoothing time constant when a new target arrives.
    pub fn arm(&mut self, tau_secs: f32, now: Instant) {
        self.tau_secs = tau_secs.max(0.001);
        if self.last_tick.is_none() {
            self.last_tick = Some(now);
        }
    }

    /// Advances the rendered `(zoom, pan_x, pan_y)` toward `(target_zoom, target_pan_x,
    /// target_pan_y)` and returns `(zoom, pan_x, pan_y, still_animating)`.
    #[expect(
        clippy::too_many_arguments,
        reason = "pure frame-step integration over target transform, image/viewport geometry, and clock"
    )]
    pub fn step(
        &mut self,
        target_zoom: f32,
        target_pan_x: f32,
        target_pan_y: f32,
        source_w: f32,
        source_h: f32,
        viewport_w: f32,
        viewport_h: f32,
        now: Instant,
    ) -> (f32, f32, f32, bool) {
        let tz = target_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if self.is_settled(tz, target_pan_x, target_pan_y) {
            self.snap(tz, target_pan_x, target_pan_y);
            return (tz, target_pan_x, target_pan_y, false);
        }
        let dt = self
            .last_tick
            .map_or(0.0, |prev| {
                now.saturating_duration_since(prev).as_secs_f32()
            })
            .clamp(0.0, 0.05);
        self.last_tick = Some(now);
        if dt <= f32::EPSILON {
            return (
                self.display_zoom,
                self.display_pan_x,
                self.display_pan_y,
                true,
            );
        }

        let alpha = 1.0 - (-dt / self.tau_secs).exp();
        let z0 = self.display_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let next_z = (z0.ln() + (tz.ln() - z0.ln()) * alpha)
            .exp()
            .clamp(MIN_ZOOM, MAX_ZOOM);
        // Scale-proportional pan interpolation keeps `anchor_zoom` points mathematically locked
        // on every frame (`pan(z) = pan0 + (pan1 - pan0) * (z - z0) / (z1 - z0)`).
        let pan_t = if (tz - z0).abs() > 1e-4 {
            ((next_z - z0) / (tz - z0)).clamp(0.0, 1.0)
        } else {
            alpha
        };
        let mut next_x = self.display_pan_x + (target_pan_x - self.display_pan_x) * pan_t;
        let mut next_y = self.display_pan_y + (target_pan_y - self.display_pan_y) * pan_t;

        if viewport_w > 0.0 && viewport_h > 0.0 {
            let (target_w, target_h) =
                fitted_image_box(source_w, source_h, viewport_w, viewport_h, tz);
            let target_max_x = ((target_w - viewport_w) * 0.5).max(0.0);
            let target_max_y = ((target_h - viewport_h) * 0.5).max(0.0);
            if target_pan_x.abs() <= target_max_x + 0.5 && target_pan_y.abs() <= target_max_y + 0.5
            {
                let (cur_w, cur_h) =
                    fitted_image_box(source_w, source_h, viewport_w, viewport_h, next_z);
                (next_x, next_y) =
                    clamp_viewport_pan(next_x, next_y, cur_w, cur_h, viewport_w, viewport_h);
            }
        }

        self.display_zoom = next_z;
        self.display_pan_x = next_x;
        self.display_pan_y = next_y;

        if self.is_settled(tz, target_pan_x, target_pan_y) {
            self.snap(tz, target_pan_x, target_pan_y);
            (tz, target_pan_x, target_pan_y, false)
        } else {
            (next_z, next_x, next_y, true)
        }
    }

    fn is_settled(&self, target_zoom: f32, target_pan_x: f32, target_pan_y: f32) -> bool {
        (self.display_zoom - target_zoom).abs() < 0.0005
            && (self.display_pan_x - target_pan_x).abs() < 0.25
            && (self.display_pan_y - target_pan_y).abs() < 0.25
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use gpui_kit::{point, px};

    #[test]
    fn precise_pixel_scroll_scales_smoothly_soft_caps_spikes_and_ignores_horizontal_swipes() {
        let line_h = px(16.0);
        // 20 tiny 0.5px macOS trackpad events total 10px -> ~1.022x (smooth, not explosive).
        let mut zoom = 1.0_f32;
        for _ in 0..20 {
            zoom *= scroll_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(0.5))), line_h, false);
        }
        let expected_micro = precise_pixel_zoom_factor(0.5, false).powi(20);
        assert!(
            (zoom - expected_micro).abs() < 0.001,
            "20x0.5px trackpad scroll must zoom smoothly (~{expected_micro:.4}), got {zoom:.4}"
        );
        assert!(zoom > 1.015 && zoom < 1.03);

        // Opposite sign zooms out smoothly by the reciprocal factor.
        let out = scroll_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(-0.5))), line_h, false)
            .powi(20);
        assert!((zoom * out - 1.0).abs() < 0.001);

        // A huge single-event spike (200px) is smoothly soft-capped to <= ~11.5% rather than 2x.
        let spike = scroll_zoom_factor(
            ScrollDelta::Pixels(point(px(0.0), px(200.0))),
            line_h,
            false,
        );
        assert!(
            spike > 1.08 && spike < 1.12,
            "single extreme pixel spike must be soft-capped, got {spike}"
        );

        // Horizontal-dominant trackpad swipe must not trigger accidental zoom.
        assert_eq!(
            scroll_zoom_factor(ScrollDelta::Pixels(point(px(12.0), px(1.5))), line_h, false),
            1.0
        );

        // Ctrl+pixel scroll uses the modified sensitivity.
        let ctrl = scroll_zoom_factor(ScrollDelta::Pixels(point(px(0.0), px(16.0))), line_h, true);
        let expected_ctrl = precise_pixel_zoom_factor(16.0, true);
        assert!((ctrl - expected_ctrl).abs() < 0.0001);
    }

    #[test]
    fn discrete_line_scroll_preserves_notched_step_and_ctrl_exponential() {
        let line_h = px(16.0);
        assert!(
            (scroll_zoom_factor(ScrollDelta::Lines(point(0.0, 2.0)), line_h, false) - 1.12).abs()
                < 0.001
        );
        assert!(
            (scroll_zoom_factor(ScrollDelta::Lines(point(0.0, -2.0)), line_h, false) - 1.0 / 1.12)
                .abs()
                < 0.001
        );
        assert!(
            (scroll_zoom_factor(ScrollDelta::Lines(point(0.0, 2.0)), line_h, true)
                - (32.0_f32 * 0.01).exp())
            .abs()
                < 0.001
        );
        assert_eq!(
            scroll_zoom_factor(ScrollDelta::Lines(point(3.0, 0.0)), line_h, false),
            1.0
        );
    }

    #[test]
    fn anchor_zoom_in_viewport_prevents_subunit_flyaway_dead_voids_and_100_percent_teleport() {
        // Exact screen-recording geometry: 1670x1080 viewport, 1000x1000 square cover,
        // cursor sitting at bottom-left (635, 760) which falls outside the cover at 39%.
        let (vp_w, vp_h) = (1670.0, 1080.0);
        let (src_w, src_h) = (1000.0, 1000.0);
        let (cx, cy) = (635.0, 760.0);

        // 1. Zoom out 100% -> 39%: stays centered.
        let (mut z, mut px_off, mut py_off) = (1.0, 0.0, 0.0);
        for _ in 0..20 {
            (z, px_off, py_off) = anchor_zoom_in_viewport(
                z,
                px_off,
                py_off,
                z * 0.95,
                cx,
                cy,
                src_w,
                src_h,
                vp_w,
                vp_h,
            );
            assert_eq!((px_off, py_off), (0.0, 0.0));
        }
        assert!(z < 0.40);

        // 2. Reverse and zoom IN from 39% -> 340% with cursor still at bottom-left:
        //    must NEVER expose dead void on left/bottom while clipping top/right.
        while z < 3.4 {
            (z, px_off, py_off) = anchor_zoom_in_viewport(
                z,
                px_off,
                py_off,
                z * 1.08,
                cx,
                cy,
                src_w,
                src_h,
                vp_w,
                vp_h,
            );
            let (w, h) = fitted_image_box(src_w, src_h, vp_w, vp_h, z);
            let left = (vp_w - w) * 0.5 + px_off;
            let right = left + w;
            let top = (vp_h - h) * 0.5 + py_off;
            let bottom = top + h;
            if w <= vp_w {
                assert!(
                    px_off.abs() < 0.01,
                    "centered horizontally while w={w} <= {vp_w} at z={z}: pan_x={px_off}"
                );
            } else {
                assert!(
                    left <= 0.5 && right >= vp_w - 0.5,
                    "no horizontal dead void at z={z}: left={left}, right={right}"
                );
            }
            if h <= vp_h {
                assert!(
                    py_off.abs() < 0.01,
                    "centered vertically while h={h} <= {vp_h} at z={z}: pan_y={py_off}"
                );
            } else {
                assert!(
                    top <= 0.5 && bottom >= vp_h - 0.5,
                    "no vertical dead void at z={z}: top={top}, bottom={bottom}"
                );
            }
        }

        // 3. Zoom back OUT 340% -> 60%: pan must glide continuously with ZERO single-step
        //    teleport when crossing 100%.
        let mut prev_pan = (px_off, py_off);
        while z > 0.6 {
            let prev_z = z;
            (z, px_off, py_off) = anchor_zoom_in_viewport(
                z,
                px_off,
                py_off,
                z * 0.94,
                cx,
                cy,
                src_w,
                src_h,
                vp_w,
                vp_h,
            );
            if prev_z <= 1.25 {
                let jump = ((px_off - prev_pan.0).hypot(py_off - prev_pan.1)).abs();
                assert!(
                    jump < 5.0,
                    "crossing 100% must never teleport pan: {prev_z:.2}->{z:.2}, jump={jump:.1}px"
                );
            }
            prev_pan = (px_off, py_off);
        }
        assert_eq!((px_off, py_off), (0.0, 0.0));
    }

    #[test]
    fn clamp_pan_bounds_drag_inside_viewport_and_stops_dead_void_when_zoomed() {
        // Unzoomed 400x400 inside 540x560: small nudge stays intact, extreme drag stops at edges.
        assert_eq!(
            clamp_pan(24.0, -16.0, 400.0, 400.0, 540.0, 560.0),
            (24.0, -16.0)
        );
        assert_eq!(
            clamp_pan(5000.0, -5000.0, 400.0, 400.0, 540.0, 560.0),
            (70.0, -80.0)
        );

        // Zoomed 1200x1200 inside 540x560: stops flush with viewport edges, zero dead void.
        assert_eq!(
            clamp_pan(5000.0, -5000.0, 1200.0, 1200.0, 540.0, 560.0),
            (330.0, -320.0)
        );
    }

    #[test]
    fn zoom_smoother_interpolates_monotonically_in_log_space_and_settles() {
        let mut smoother = ZoomSmoother::new(1.0, 0.0, 0.0);
        let t0 = Instant::now();
        smoother.arm(DISCRETE_ZOOM_SMOOTH_TAU_SECS, t0);

        let (vp_w, vp_h) = (1000.0, 800.0);
        let (src_w, src_h) = (1000.0, 1000.0);
        let (tz, tpx, tpy) =
            anchor_zoom_in_viewport(1.0, 0.0, 0.0, 3.0, 350.0, 260.0, src_w, src_h, vp_w, vp_h);

        let mut prev_z = 1.0_f32;
        let mut settled = false;
        for step in 1..=60 {
            let now = t0 + Duration::from_millis(step * 16);
            let (z, px_cur, py_cur, animating) =
                smoother.step(tz, tpx, tpy, src_w, src_h, vp_w, vp_h, now);
            assert!(
                z >= prev_z - 1e-5 && z <= tz + 1e-5,
                "smoothed zoom must advance monotonically: {prev_z} -> {z} (target {tz})"
            );
            let (w, h) = fitted_image_box(src_w, src_h, vp_w, vp_h, z);
            let (cx, cy) = clamp_viewport_pan(px_cur, py_cur, w, h, vp_w, vp_h);
            assert!((px_cur - cx).abs() < 0.1 && (py_cur - cy).abs() < 0.1);
            prev_z = z;
            if !animating {
                settled = true;
                assert!((z - tz).abs() < 0.001);
                assert!((px_cur - tpx).abs() < 0.5);
                assert!((py_cur - tpy).abs() < 0.5);
                break;
            }
        }
        assert!(settled, "ZoomSmoother must settle within 1s");
    }
}
