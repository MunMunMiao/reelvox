//! Dual-layer elevation specs and the 3-layer focus halo geometry.
//!
//! Pure data only. `rv-ui-kit` maps each [`ElevationLevel`] onto a contact shadow, an ambient
//! shadow, and (in Dark mode) a 1 px inset rim.

/// Semantic elevation steps from flush with the canvas to a full-bleed viewer stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElevationLevel {
    Flat,
    Card,
    ComposerRest,
    ComposerFocus,
    Popover,
    Modal,
    ViewerStage,
}

/// Resolved shadow geometry for one [`ElevationLevel`] in one theme mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElevationSpec {
    pub contact_y: f32,
    pub contact_blur: f32,
    pub ambient_y: f32,
    pub ambient_blur: f32,
    pub ambient_spread: f32,
    pub inset_rim_px: f32,
}

impl ElevationLevel {
    /// Shadow geometry for this level. Dark mode raises ambient blur slightly and adds the
    /// 1 px inset rim that gives surfaces a lit top edge.
    pub const fn spec(self, is_dark: bool) -> ElevationSpec {
        match (self, is_dark) {
            (Self::Flat, _) => ElevationSpec {
                contact_y: 0.0,
                contact_blur: 0.0,
                ambient_y: 0.0,
                ambient_blur: 0.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Card, false) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 2.0,
                ambient_blur: 6.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Card, true) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 2.0,
                ambient_blur: 8.0,
                ambient_spread: 0.0,
                inset_rim_px: 1.0,
            },
            (Self::ComposerRest, false) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 4.0,
                ambient_blur: 16.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::ComposerRest, true) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 4.0,
                ambient_blur: 18.0,
                ambient_spread: 0.0,
                inset_rim_px: 1.0,
            },
            (Self::ComposerFocus, false) => ElevationSpec {
                contact_y: 2.0,
                contact_blur: 4.0,
                ambient_y: 6.0,
                ambient_blur: 24.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::ComposerFocus, true) => ElevationSpec {
                contact_y: 2.0,
                contact_blur: 4.0,
                ambient_y: 6.0,
                ambient_blur: 24.0,
                ambient_spread: 0.0,
                inset_rim_px: 1.0,
            },
            (Self::Popover, false) => ElevationSpec {
                contact_y: 2.0,
                contact_blur: 6.0,
                ambient_y: 8.0,
                ambient_blur: 24.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Popover, true) => ElevationSpec {
                contact_y: 2.0,
                contact_blur: 6.0,
                ambient_y: 8.0,
                ambient_blur: 24.0,
                ambient_spread: 0.0,
                inset_rim_px: 1.0,
            },
            (Self::Modal, false) => ElevationSpec {
                contact_y: 4.0,
                contact_blur: 8.0,
                ambient_y: 14.0,
                ambient_blur: 36.0,
                ambient_spread: -2.0,
                inset_rim_px: 0.0,
            },
            (Self::Modal, true) => ElevationSpec {
                contact_y: 4.0,
                contact_blur: 8.0,
                ambient_y: 16.0,
                ambient_blur: 40.0,
                ambient_spread: -2.0,
                inset_rim_px: 1.0,
            },
            (Self::ViewerStage, _) => ElevationSpec {
                contact_y: 0.0,
                contact_blur: 0.0,
                ambient_y: 20.0,
                ambient_blur: 48.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
        }
    }
}

/// Geometry of the 3-layer focus treatment: inner gap, ring, and outer halo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusHaloSpec {
    pub inner_gap_px: f32,
    pub ring_spread_px: f32,
    pub halo_blur_px: f32,
    pub halo_spread_px: f32,
}

/// 1 px gap, 1 px ring, 6 px blur, 1 px halo spread.
pub const FOCUS_HALO_SPEC: FocusHaloSpec = FocusHaloSpec {
    inner_gap_px: 1.0,
    ring_spread_px: 1.0,
    halo_blur_px: 6.0,
    halo_spread_px: 1.0,
};
