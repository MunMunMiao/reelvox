//! Shared pure-Rust interaction state machines and geometry helpers for `rv-ui-kit`.
//!
//! Centralizes keyboard typeahead, submenu grace corridors, layout-measured sliding indicators,
//! fine-precision fader/slider drags, normalized press activation, hold-to-spin repeat tasks,
//! and UTF-8 fuzzy command scoring so every component shares one tested implementation.

mod drag_precision;
mod fuzzy_score;
mod hold_spin;
mod press;
mod safe_polygon;
mod sliding_indicator;
mod typeahead;

pub use drag_precision::DragPrecisionState;
pub use fuzzy_score::{CommandMatch, fuzzy_score};
pub use hold_spin::{HoldSpinSession, step_multiplier};
pub use press::{MonoPressState, PressActivation, PressActivationProfile};
pub use safe_polygon::{SafePolygon, SafePolygonVerdict};
pub use sliding_indicator::{IndicatorLayoutCache, IndicatorSample, LayoutSig, SlidingIndicator};
pub use typeahead::{TypeaheadBuffer, TypeaheadOutcome, is_editable_context};
