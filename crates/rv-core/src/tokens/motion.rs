//! CDS-calibrated motion primitives: durations, cubic-bezier easing, springs, and slide offsets.
//!
//! Pure data only. `rv-ui-kit` projects these onto GPUI animations; nothing here touches a
//! rendering context.

// ---------------------------------------------------------------------------
// Durations (ms).
// ---------------------------------------------------------------------------

/// 60 ms — press feedback and hover tint changes.
pub const DURATION_FAST_MS: u64 = 60;
/// 100 ms — asymmetric exit for popovers, tooltips, disclosures, and armed confirmations.
pub const DURATION_EXIT_MS: u64 = 100;
/// 120 ms — snapping affordances: switches, chips, tiny reveals, tooltip switch glides.
pub const DURATION_SNAP_MS: u64 = 120;
/// 140 ms — asymmetric non-blocking modal dialog exit.
pub const DURATION_MODAL_EXIT_MS: u64 = 140;
/// 160 ms — micro-popover (`AnchoredPopover`) enter and modal backdrop fade.
pub const DURATION_MICRO_MS: u64 = 160;
/// 200 ms — default enter/exit for modal cards, toasts, and collapsible reveals.
pub const DURATION_BASE_MS: u64 = 200;
/// 300 ms — full sheets and drawers.
pub const DURATION_SHEET_MS: u64 = 300;
/// 320 ms — one-shot damped 2-cycle validation error shake (`MonoInput`).
pub const DURATION_ERROR_SHAKE_MS: u64 = 320;
/// 850 ms — full rotation period of a vector loading spinner (`MonoSpinner`).
pub const DURATION_SPINNER_MS: u64 = 850;
/// 1200 ms — inline green check cooldown after copying to the OS clipboard (`MonoClipboard`).
pub const DURATION_CLIPBOARD_FEEDBACK_MS: u64 = 1200;
/// 40 ms — `SafePolygon` fallback timer when pointer stalls inside diagonal submenu corridor.
pub const DELAY_SUBMENU_GRACE_MS: u64 = 40;
/// 60 ms — `HoldSpinSession` repeat tick interval after `DELAY_STEP_HOLD_MS`.
pub const INTERVAL_STEP_HOLD_MS: u64 = 60;
/// 100 ms — hover dwell before a reveal action set or submenu intent appears.
pub const DELAY_HOVER_REVEAL_MS: u64 = 100;
/// 250 ms — opt-in anti-flicker spinner delay on `MonoButton::loading_delay`.
pub const DELAY_LOADING_REVEAL_MS: u64 = 250;
/// 300 ms — consecutive tooltip switch grace window (`TooltipDefaults::grace_period`).
pub const DELAY_TOOLTIP_SKIP_MS: u64 = 300;
/// 400 ms — `HoldSpinSession` initial press hold before continuous repeat.
pub const DELAY_STEP_HOLD_MS: u64 = 400;
/// 500 ms — initial dwell before opening a tooltip from idle (`TooltipDefaults::show_delay`).
pub const DELAY_TOOLTIP_WARMUP_MS: u64 = 500;
/// 500 ms — `TypeaheadBuffer` inactivity reset window.
pub const DELAY_TYPEAHEAD_RESET_MS: u64 = 500;
/// 800 ms — overlay scrollbar idle hold before fading out (`ScrollbarMotion::with_idle`).
pub const DELAY_SCROLLBAR_HIDE_MS: u64 = 800;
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

/// Exponential snap-out curve for popovers, cards, and active states (zero overshoot).
pub const EASE_CRISP: BezierSpec = BezierSpec {
    x1: 0.16,
    y1: 1.00,
    x2: 0.30,
    y2: 1.00,
};
/// Accelerating ease-in curve for exiting overlays so leaving surfaces clear the stage swiftly.
pub const EASE_EXIT: BezierSpec = BezierSpec {
    x1: 0.40,
    y1: 0.00,
    x2: 1.00,
    y2: 1.00,
};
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

impl SpringSpec {
    /// Builds a unit-mass spring from perceptual `(duration_secs, bounce)` parameters:
    /// `ω₀ = 2π / D`, `k = ω₀²`, `ζ = 1 - B` (`B >= 0`) or `1 / (1 + B)` (`B < 0`), `c = 2ζω₀`.
    pub const fn from_duration_bounce(duration_secs: f32, bounce: f32) -> Self {
        let omega0 = core::f32::consts::TAU / duration_secs;
        let zeta = if bounce >= 0.0 {
            1.0 - bounce
        } else {
            1.0 / (1.0 + bounce)
        };
        Self {
            stiffness: omega0 * omega0,
            damping: 2.0 * zeta * omega0,
            mass: 1.0,
        }
    }
}

/// Restrained single pop (`220 ms`, `+0.20` bounce) strictly for unbounded glyph scales.
pub const SPRING_MICRO_POP: SpringSpec = SpringSpec::from_duration_bounce(0.22, 0.20);
/// Critically damped zero-overshoot spring (`240 ms`, `0.0` bounce) for bounded tracks and shared cursors.
pub const SPRING_INDICATOR: SpringSpec = SpringSpec::from_duration_bounce(0.24, 0.0);
/// Stiff, quick, damped spring for legacy snap surfaces.
pub const SPRING_SNAP: SpringSpec = SpringSpec {
    stiffness: 460.0,
    damping: 34.0,
    mass: 1.0,
};
/// Critically damped zero-overshoot spring for panel and drawer travel.
pub const SPRING_PANEL: SpringSpec = SpringSpec {
    stiffness: 320.0,
    damping: 36.0,
    mass: 1.0,
};

// ---------------------------------------------------------------------------
// Slide offsets (px).
// ---------------------------------------------------------------------------

/// 4 px — compact reveal and hover-action travel.
pub const MOTION_SLIDE_SM_PX: f32 = 4.0;
/// 6 px — dialog and popover entrance travel.
pub const MOTION_SLIDE_MD_PX: f32 = 6.0;
