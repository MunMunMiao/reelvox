//! CDS-calibrated motion primitives: durations, cubic-bezier easing, springs, and slide offsets.
//!
//! Pure data only. `rv-ui-kit` projects these onto GPUI animations; nothing here touches a
//! rendering context.

// ---------------------------------------------------------------------------
// Durations (ms).
// ---------------------------------------------------------------------------

/// 60 ms — press feedback and hover tint changes.
pub const DURATION_FAST_MS: u64 = 60;
/// 120 ms — snapping affordances: switches, chips, tiny reveals.
pub const DURATION_SNAP_MS: u64 = 120;
/// 200 ms — default enter/exit for popovers, tooltips, and row reveals.
pub const DURATION_BASE_MS: u64 = 200;
/// 300 ms — full sheets, dialogs, and disclosure expansion.
pub const DURATION_SHEET_MS: u64 = 300;
/// 100 ms — hover dwell before a reveal action set appears.
pub const DELAY_HOVER_REVEAL_MS: u64 = 100;
/// 1400 ms — one indeterminate progress sweep.
pub const DURATION_INDETERMINATE_MS: u64 = 1400;
/// 3000 ms — one skeleton shimmer pass.
pub const DURATION_SHIMMER_MS: u64 = 3000;
/// 2000 ms — one status pulse cycle.
pub const DURATION_PULSE_MS: u64 = 2000;
/// 9000 ms — one full reel emblem rotation.
pub const DURATION_REEL_SPIN_MS: u64 = 9000;
/// 180 ms — dwell before a dragged springboard tile locks into a merge target.
pub const DELAY_SPRINGBOARD_MERGE_DWELL_MS: u64 = 180;
/// 110 ms — debounce before an edge-drag springboard reflow animates.
pub const DELAY_SPRINGBOARD_REFLOW_MS: u64 = 110;
/// 16 ms — one springboard interaction tick (~60 Hz pointer sampling).
pub const INTERVAL_SPRINGBOARD_TICK_MS: u64 = 16;

// ---------------------------------------------------------------------------
// Easing.
// ---------------------------------------------------------------------------

/// A CSS-style cubic-bezier timing function with implicit endpoints `(0, 0)` and `(1, 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BezierSpec {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

/// Decelerating ease for elements arriving on screen.
pub const EASE_OUT: BezierSpec = BezierSpec {
    x1: 0.165,
    y1: 0.84,
    x2: 0.44,
    y2: 1.0,
};
/// Fast-start snap with a short settle, for small state changes.
pub const EASE_SNAP: BezierSpec = BezierSpec {
    x1: 0.32,
    y1: 0.72,
    x2: 0.0,
    y2: 1.0,
};
/// Playful overshoot for confirmations and toggles.
pub const EASE_OVERSHOOT: BezierSpec = BezierSpec {
    x1: 0.34,
    y1: 1.30,
    x2: 0.64,
    y2: 1.0,
};
/// Symmetric standard ease for moving elements between two resting positions.
pub const EASE_STANDARD: BezierSpec = BezierSpec {
    x1: 0.40,
    y1: 0.0,
    x2: 0.20,
    y2: 1.0,
};
/// Linear-ish sweep timing for shimmer gradients.
pub const EASE_SHIMMER: BezierSpec = BezierSpec {
    x1: 0.714,
    y1: 0.121,
    x2: 0.211,
    y2: 0.888,
};

// ---------------------------------------------------------------------------
// Springs.
// ---------------------------------------------------------------------------

/// A mass-spring-damper spec in SI-ish units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSpec {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

/// Stiff, quick spring for switches and toggles.
pub const SPRING_SNAP: SpringSpec = SpringSpec {
    stiffness: 460.0,
    damping: 28.0,
    mass: 1.0,
};
/// Softer spring for panel and drawer travel.
pub const SPRING_PANEL: SpringSpec = SpringSpec {
    stiffness: 320.0,
    damping: 32.0,
    mass: 1.0,
};

// ---------------------------------------------------------------------------
// Slide offsets (px).
// ---------------------------------------------------------------------------

/// 4 px — compact reveal and hover-action travel.
pub const MOTION_SLIDE_SM_PX: f32 = 4.0;
/// 6 px — dialog and popover entrance travel.
pub const MOTION_SLIDE_MD_PX: f32 = 6.0;
