use std::time::Instant;

use gpui_kit::base::Placement;
use gpui_kit::{Bounds, Pixels, Point};

use crate::motion;

const SAFE_POLY_BUFFER_PX: f32 = 2.0;
const SAFE_POLY_SEAM_PX: f32 = 1.0;
const MIN_INTENT_SPEED_PX_PER_MS: f32 = 0.1;

/// Decision returned by [`SafePolygon::evaluate`] on pointer movement inside a parent menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafePolygonVerdict {
    /// Pointer landed inside the child submenu bounds; keep submenu open.
    LandedInSubmenu,
    /// Pointer is inside the diagonal corridor (`rectPoly ∪ cursor_cone`).
    KeepOpen {
        /// `true` when pointer velocity stalled below `0.1 px/ms`; arm/keep `40 ms` grace timer.
        needs_grace_timer: bool,
    },
    /// Pointer exited the corridor or stalled past the `40 ms` grace window; close immediately.
    Close,
}

/// Dual-zone diagonal submenu grace corridor (`rectPoly` bridge + cursor-anchored cone) with
/// even-odd ray-casting, `>= 0.1 px/ms` directional intent, and `40 ms` stall fallback.
#[derive(Clone, Debug, PartialEq)]
pub struct SafePolygon {
    pub trigger_bounds: Bounds<Pixels>,
    pub submenu_bounds: Bounds<Pixels>,
    pub resolved_side: Placement,
    pub exit_point: Option<Point<Pixels>>,
    pub last_sample: Option<(Point<Pixels>, Instant)>,
    pub has_landed: bool,
    stalled_since: Option<Instant>,
}

impl SafePolygon {
    pub fn new(
        trigger_bounds: Bounds<Pixels>,
        submenu_bounds: Bounds<Pixels>,
        resolved_side: Placement,
    ) -> Self {
        Self {
            trigger_bounds,
            submenu_bounds,
            resolved_side,
            exit_point: None,
            last_sample: None,
            has_landed: false,
            stalled_since: None,
        }
    }

    /// Records the pointer coordinates when leaving `trigger_bounds` toward the submenu.
    pub fn record_exit(&mut self, point: Point<Pixels>, now: Instant) {
        self.exit_point = Some(point);
        self.last_sample = Some((point, now));
        self.stalled_since = None;
    }

    /// Returns `true` when `point` falls inside the submenu, the `rectPoly` gap bridge, or the
    /// cursor-anchored diagonal cone.
    pub fn contains_point(&self, point: Point<Pixels>) -> bool {
        if self.submenu_bounds.contains(&point) {
            return true;
        }
        let px_pt = (point.x.as_f32(), point.y.as_f32());
        if self.rect_bridge_contains(px_pt) {
            return true;
        }
        if let Some(exit) = self.exit_point {
            let cone = self.cursor_cone_vertices(exit);
            return point_in_polygon(px_pt, &cone);
        }
        false
    }

    /// Evaluates pointer movement at `point` and `now`, returning whether the open submenu should
    /// remain open, wait for the `40 ms` grace timer, or switch immediately.
    pub fn evaluate(&mut self, point: Point<Pixels>, now: Instant) -> SafePolygonVerdict {
        if self.submenu_bounds.contains(&point) {
            self.has_landed = true;
            self.stalled_since = None;
            self.last_sample = Some((point, now));
            return SafePolygonVerdict::LandedInSubmenu;
        }

        if self.exit_point.is_none() {
            self.exit_point = Some(point);
        }

        let has_intent = if let Some((prev, prev_at)) = self.last_sample {
            let dx = point.x.as_f32() - prev.x.as_f32();
            let dy = point.y.as_f32() - prev.y.as_f32();
            let dist = dx.hypot(dy);
            let dt_ms = now.saturating_duration_since(prev_at).as_secs_f32() * 1000.0;
            let speed = if dt_ms > 1.0e-4 {
                dist / dt_ms
            } else if dist > 0.0 {
                MIN_INTENT_SPEED_PX_PER_MS
            } else {
                0.0
            };
            let sub_center = self.submenu_bounds.center();
            let to_sub_x = sub_center.x.as_f32() - prev.x.as_f32();
            let to_sub_y = sub_center.y.as_f32() - prev.y.as_f32();
            let dot = dx * to_sub_x + dy * to_sub_y;
            speed >= MIN_INTENT_SPEED_PX_PER_MS && dot > 0.0
        } else {
            true
        };

        self.last_sample = Some((point, now));

        if !self.contains_point(point) {
            self.stalled_since = None;
            return SafePolygonVerdict::Close;
        }

        if has_intent {
            self.stalled_since = None;
            SafePolygonVerdict::KeepOpen {
                needs_grace_timer: false,
            }
        } else {
            let since = *self.stalled_since.get_or_insert(now);
            if self.is_grace_expired(now) && now >= since {
                SafePolygonVerdict::Close
            } else {
                SafePolygonVerdict::KeepOpen {
                    needs_grace_timer: true,
                }
            }
        }
    }

    /// Returns `true` when a stalled pointer inside the corridor has exceeded `40 ms`.
    pub fn is_grace_expired(&self, now: Instant) -> bool {
        self.stalled_since.is_some_and(|since| {
            now.saturating_duration_since(since) >= motion::dur_submenu_grace()
        })
    }

    fn rect_bridge_contains(&self, (px, py): (f32, f32)) -> bool {
        let t = self.trigger_bounds;
        let s = self.submenu_bounds;
        match self.resolved_side {
            Placement::Right => {
                let x0 = t.right().as_f32() - SAFE_POLY_SEAM_PX;
                let x1 = s.left().as_f32() + SAFE_POLY_SEAM_PX;
                let (min_x, max_x) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
                let min_y = t.top().as_f32().min(s.top().as_f32()) - SAFE_POLY_BUFFER_PX;
                let max_y = t.bottom().as_f32().max(s.bottom().as_f32()) + SAFE_POLY_BUFFER_PX;
                (min_x..=max_x).contains(&px) && (min_y..=max_y).contains(&py)
            }
            Placement::Left => {
                let x0 = s.right().as_f32() - SAFE_POLY_SEAM_PX;
                let x1 = t.left().as_f32() + SAFE_POLY_SEAM_PX;
                let (min_x, max_x) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
                let min_y = t.top().as_f32().min(s.top().as_f32()) - SAFE_POLY_BUFFER_PX;
                let max_y = t.bottom().as_f32().max(s.bottom().as_f32()) + SAFE_POLY_BUFFER_PX;
                (min_x..=max_x).contains(&px) && (min_y..=max_y).contains(&py)
            }
            Placement::Bottom => {
                let y0 = t.bottom().as_f32() - SAFE_POLY_SEAM_PX;
                let y1 = s.top().as_f32() + SAFE_POLY_SEAM_PX;
                let (min_y, max_y) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
                let min_x = t.left().as_f32().min(s.left().as_f32()) - SAFE_POLY_BUFFER_PX;
                let max_x = t.right().as_f32().max(s.right().as_f32()) + SAFE_POLY_BUFFER_PX;
                (min_x..=max_x).contains(&px) && (min_y..=max_y).contains(&py)
            }
            Placement::Top => {
                let y0 = s.bottom().as_f32() - SAFE_POLY_SEAM_PX;
                let y1 = t.top().as_f32() + SAFE_POLY_SEAM_PX;
                let (min_y, max_y) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
                let min_x = t.left().as_f32().min(s.left().as_f32()) - SAFE_POLY_BUFFER_PX;
                let max_x = t.right().as_f32().max(s.right().as_f32()) + SAFE_POLY_BUFFER_PX;
                (min_x..=max_x).contains(&px) && (min_y..=max_y).contains(&py)
            }
        }
    }

    fn cursor_cone_vertices(&self, exit: Point<Pixels>) -> [(f32, f32); 4] {
        let ex = exit.x.as_f32();
        let ey = exit.y.as_f32();
        let s = self.submenu_bounds;
        match self.resolved_side {
            Placement::Right => {
                let edge_x = s.left().as_f32() + SAFE_POLY_SEAM_PX;
                [
                    (ex, ey - SAFE_POLY_BUFFER_PX),
                    (edge_x, s.top().as_f32() - SAFE_POLY_BUFFER_PX),
                    (edge_x, s.bottom().as_f32() + SAFE_POLY_BUFFER_PX),
                    (ex, ey + SAFE_POLY_BUFFER_PX),
                ]
            }
            Placement::Left => {
                let edge_x = s.right().as_f32() - SAFE_POLY_SEAM_PX;
                [
                    (ex, ey - SAFE_POLY_BUFFER_PX),
                    (edge_x, s.top().as_f32() - SAFE_POLY_BUFFER_PX),
                    (edge_x, s.bottom().as_f32() + SAFE_POLY_BUFFER_PX),
                    (ex, ey + SAFE_POLY_BUFFER_PX),
                ]
            }
            Placement::Bottom => {
                let edge_y = s.top().as_f32() + SAFE_POLY_SEAM_PX;
                [
                    (ex - SAFE_POLY_BUFFER_PX, ey),
                    (s.left().as_f32() - SAFE_POLY_BUFFER_PX, edge_y),
                    (s.right().as_f32() + SAFE_POLY_BUFFER_PX, edge_y),
                    (ex + SAFE_POLY_BUFFER_PX, ey),
                ]
            }
            Placement::Top => {
                let edge_y = s.bottom().as_f32() - SAFE_POLY_SEAM_PX;
                [
                    (ex - SAFE_POLY_BUFFER_PX, ey),
                    (s.left().as_f32() - SAFE_POLY_BUFFER_PX, edge_y),
                    (s.right().as_f32() + SAFE_POLY_BUFFER_PX, edge_y),
                    (ex + SAFE_POLY_BUFFER_PX, ey),
                ]
            }
        }
    }
}

/// Even-odd ray-cast point-in-polygon check.
fn point_in_polygon((px, py): (f32, f32), vertices: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let n = vertices.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = vertices[i];
        let (xj, yj) = vertices[j];
        let crosses_y = (yi > py) != (yj > py);
        if crosses_y {
            let x_intersect = (xj - xi) * (py - yi) / (yj - yi) + xi;
            if px < x_intersect {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::{point, px, size};

    use super::*;

    #[test]
    fn safe_polygon_allows_diagonal_travel_and_closes_on_vertical_or_stall() {
        let trigger = Bounds::new(point(px(20.), px(60.)), size(px(140.), px(28.)));
        let submenu = Bounds::new(point(px(164.), px(40.)), size(px(160.), px(120.)));
        let mut poly = SafePolygon::new(trigger, submenu, Placement::Right);

        let t0 = Instant::now();
        poly.record_exit(point(px(150.), px(74.)), t0);

        // Fast diagonal move toward submenu stays open without needing grace timer.
        let t1 = t0 + Duration::from_millis(20);
        assert_eq!(
            poly.evaluate(point(px(160.), px(86.)), t1),
            SafePolygonVerdict::KeepOpen {
                needs_grace_timer: false
            }
        );

        // Stalling inside corridor arms grace timer for < 40 ms, then closes at >= 40 ms.
        let t2 = t1 + Duration::from_millis(10);
        assert_eq!(
            poly.evaluate(point(px(160.), px(86.)), t2),
            SafePolygonVerdict::KeepOpen {
                needs_grace_timer: true
            }
        );
        assert!(!poly.is_grace_expired(t2 + Duration::from_millis(30)));
        assert!(poly.is_grace_expired(t2 + Duration::from_millis(45)));
        assert_eq!(
            poly.evaluate(point(px(160.), px(86.)), t2 + Duration::from_millis(45)),
            SafePolygonVerdict::Close
        );

        // Straight vertical drop onto sibling row below trigger exits cone immediately in 0 ms.
        let mut poly2 = SafePolygon::new(trigger, submenu, Placement::Right);
        poly2.record_exit(point(px(100.), px(74.)), t0);
        assert_eq!(
            poly2.evaluate(point(px(100.), px(96.)), t0 + Duration::from_millis(15)),
            SafePolygonVerdict::Close
        );

        // Landing inside submenu marks has_landed = true.
        assert_eq!(
            poly2.evaluate(point(px(190.), px(90.)), t0 + Duration::from_millis(25)),
            SafePolygonVerdict::LandedInSubmenu
        );
        assert!(poly2.has_landed);

        // Mirrored RTL Placement::Left works identically.
        let rtl_sub = Bounds::new(point(px(0.), px(40.)), size(px(120.), px(120.)));
        let rtl_trig = Bounds::new(point(px(124.), px(60.)), size(px(140.), px(28.)));
        let mut rtl_poly = SafePolygon::new(rtl_trig, rtl_sub, Placement::Left);
        rtl_poly.record_exit(point(px(132.), px(74.)), t0);
        assert_eq!(
            rtl_poly.evaluate(point(px(121.), px(88.)), t0 + Duration::from_millis(15)),
            SafePolygonVerdict::KeepOpen {
                needs_grace_timer: false
            }
        );
    }
}
