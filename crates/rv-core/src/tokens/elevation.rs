//! Matte architectural elevation specs and crisp `1.5px` zero-blur focus ring geometry.
//!
//! Pure data only. `rv-ui-kit` maps each [`ElevationLevel`] onto tight matte contact/ambient
//! depth shadows with zero artificial top-edge specular gloss (`inset_rim_px == 0.0`), and
//! renders `Focus-Visible` as a sharp `1.5px` solid mineral outline without neon blur.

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
    /// Kept at `0.0` across all levels in UI v2 (pure matte surfaces, zero top-edge gloss).
    pub inset_rim_px: f32,
}

impl ElevationLevel {
    /// Matte shadow geometry for this level (zero top specular rim in both Light and Dark).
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
                ambient_blur: 5.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Card, true) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 2.0,
                ambient_blur: 6.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::ComposerRest, _) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 2.0,
                ambient_y: 3.0,
                ambient_blur: 10.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::ComposerFocus, _) => ElevationSpec {
                contact_y: 1.0,
                contact_blur: 3.0,
                ambient_y: 4.0,
                ambient_blur: 14.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Popover, _) => ElevationSpec {
                contact_y: 2.0,
                contact_blur: 5.0,
                ambient_y: 8.0,
                ambient_blur: 20.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
            (Self::Modal, false) => ElevationSpec {
                contact_y: 3.0,
                contact_blur: 8.0,
                ambient_y: 12.0,
                ambient_blur: 32.0,
                ambient_spread: -2.0,
                inset_rim_px: 0.0,
            },
            (Self::Modal, true) => ElevationSpec {
                contact_y: 4.0,
                contact_blur: 8.0,
                ambient_y: 14.0,
                ambient_blur: 36.0,
                ambient_spread: -2.0,
                inset_rim_px: 0.0,
            },
            (Self::ViewerStage, _) => ElevationSpec {
                contact_y: 0.0,
                contact_blur: 0.0,
                ambient_y: 18.0,
                ambient_blur: 44.0,
                ambient_spread: 0.0,
                inset_rim_px: 0.0,
            },
        }
    }
}

/// Geometry of the matte `Focus-Visible` outline: `1.5px` inner surface gap + `1.5px` crisp solid ring (`0px` blur).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusHaloSpec {
    pub inner_gap_px: f32,
    pub ring_spread_px: f32,
    pub halo_blur_px: f32,
    pub halo_spread_px: f32,
}

/// Crisp `1.5px` gap + `1.5px` matte solid mineral outline with zero blur (`Page 01 · 03`).
pub const FOCUS_HALO_SPEC: FocusHaloSpec = FocusHaloSpec {
    inner_gap_px: 1.5,
    ring_spread_px: 1.5,
    halo_blur_px: 0.0,
    halo_spread_px: 0.0,
};
