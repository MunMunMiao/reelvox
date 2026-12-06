//! Amber Warm-Neutral semantic colors for the native desktop workspace.

use serde::{Deserialize, Serialize};

use crate::ids::ThemePreference;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl RgbaColor {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn to_hex(&self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_rgba_f32(&self) -> (f32, f32, f32, f32) {
        (
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
            self.a,
        )
    }

    /// Multiply alpha by `factor` (clamped to `0.0..=1.0`), exactly like GPUI's
    /// `Hsla::opacity`, so a derivation gives the same colour before or after projection.
    pub fn opacity(self, factor: f32) -> Self {
        Self {
            a: self.a * factor.clamp(0.0, 1.0),
            ..self
        }
    }

    /// Alpha-reduced hover tint: [`HOVER_SHADE_OPACITY`] of its alpha.
    pub fn hover_shade(self) -> Self {
        self.opacity(HOVER_SHADE_OPACITY)
    }

    /// Alpha-reduced pressed tint: [`ACTIVE_SHADE_OPACITY`] of its alpha.
    pub fn active_shade(self) -> Self {
        self.opacity(ACTIVE_SHADE_OPACITY)
    }
}

/// Alpha factor for a translucent hover tint.
pub const HOVER_SHADE_OPACITY: f32 = 0.9;
/// Alpha factor for a translucent pressed tint.
pub const ACTIVE_SHADE_OPACITY: f32 = 0.84;

const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor::rgb(r, g, b)
}

const fn rgba(r: u8, g: u8, b: u8, a: f32) -> RgbaColor {
    RgbaColor::rgba(r, g, b, a)
}

const WHITE: RgbaColor = rgb(0xff, 0xff, 0xff);
const BLACK: RgbaColor = rgb(0x00, 0x00, 0x00);
const VIEWER_BACKDROP: RgbaColor = rgb(0x08, 0x09, 0x0c);
const VIEWER_SURFACE: RgbaColor = rgb(0x12, 0x12, 0x16);
const VIEWER_CONTROL_HOVER: RgbaColor = rgb(0x26, 0x27, 0x30);
const VIEWER_CONTROL_ACTIVE: RgbaColor = rgb(0x34, 0x35, 0x42);

/// User-selectable color palette for real-time audio analysis plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MeterPaletteChoice {
    #[default]
    Monochrome,
    Classic,
    DarkScope,
}

/// User-selectable heatmap color palette for the offline acoustic spectrogram plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpectrogramPaletteChoice {
    #[default]
    Spek,
    Magma,
    Viridis,
    Inferno,
    Mono,
    DarkScope,
}

/// Semantic overlay color tokens for spectrogram axes, guides, crosshairs, playhead, and wipe UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrogramOverlayTokens {
    pub bg: RgbaColor,
    pub plot_border: RgbaColor,
    pub grid: RgbaColor,
    pub cutoff_guide: RgbaColor,
    pub nyquist_guide: RgbaColor,
    pub axis_label: RgbaColor,
    pub crosshair: RgbaColor,
    pub playhead: RgbaColor,
    pub wipe_line: RgbaColor,
    pub wipe_handle_bg: RgbaColor,
    pub wipe_handle_fg: RgbaColor,
    pub badge_bg: RgbaColor,
    pub badge_fg: RgbaColor,
}

const SPEK_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [4, 4, 8]),
    (0.18, [18, 26, 98]),
    (0.38, [14, 128, 178]),
    (0.58, [56, 192, 92]),
    (0.76, [242, 218, 52]),
    (0.91, [238, 62, 34]),
    (1.00, [255, 252, 240]),
];

const MAGMA_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [6, 5, 14]),
    (0.24, [60, 15, 112]),
    (0.48, [140, 41, 129]),
    (0.72, [222, 73, 104]),
    (0.88, [254, 159, 109]),
    (1.00, [252, 253, 191]),
];

const VIRIDIS_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [18, 12, 48]),
    (0.25, [59, 82, 139]),
    (0.50, [33, 145, 140]),
    (0.75, [94, 201, 98]),
    (1.00, [253, 231, 37]),
];

const INFERNO_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [4, 4, 10]),
    (0.25, [87, 16, 110]),
    (0.52, [187, 55, 84]),
    (0.78, [249, 142, 9]),
    (1.00, [252, 255, 164]),
];

const DARK_SCOPE_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [7, 14, 11]),
    (0.30, [14, 68, 46]),
    (0.62, [34, 197, 94]),
    (0.86, [134, 239, 172]),
    (1.00, [236, 253, 245]),
];

/// Diverging ramp for `A − B` spectrogram difference maps (`0.0 = -60 dB`, `0.5 = 0 dB`, `1.0 = +60 dB`).
const DIFF_STOPS: &[(f32, [u8; 3])] = &[
    (0.00, [249, 115, 22]),
    (0.25, [154, 52, 18]),
    (0.47, [26, 28, 34]),
    (0.50, [22, 24, 30]),
    (0.53, [26, 28, 34]),
    (0.75, [14, 165, 233]),
    (1.00, [186, 244, 255]),
];

fn interp_stops(stops: &[(f32, [u8; 3])], norm: f32) -> [u8; 3] {
    let v = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if v <= t1 {
            let span = (t1 - t0).max(1.0e-6);
            let k = ((v - t0) / span).clamp(0.0, 1.0);
            return [
                (f32::from(c0[0]) + (f32::from(c1[0]) - f32::from(c0[0])) * k).round() as u8,
                (f32::from(c0[1]) + (f32::from(c1[1]) - f32::from(c0[1])) * k).round() as u8,
                (f32::from(c0[2]) + (f32::from(c1[2]) - f32::from(c0[2])) * k).round() as u8,
            ];
        }
    }
    stops.last().map_or([0, 0, 0], |(_, c)| *c)
}

/// Maps normalized magnitude (`0.0..=1.0`) to an RGB color for the chosen spectrogram palette.
///
/// [`SpectrogramPaletteChoice::Mono`] adapts to light and dark themes (ink-on-paper vs glow-on-black).
pub fn spectrogram_palette_rgb(
    palette: SpectrogramPaletteChoice,
    norm: f32,
    light_theme: bool,
) -> [u8; 3] {
    let v = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    match palette {
        SpectrogramPaletteChoice::Spek => interp_stops(SPEK_STOPS, v),
        SpectrogramPaletteChoice::Magma => interp_stops(MAGMA_STOPS, v),
        SpectrogramPaletteChoice::Viridis => interp_stops(VIRIDIS_STOPS, v),
        SpectrogramPaletteChoice::Inferno => interp_stops(INFERNO_STOPS, v),
        SpectrogramPaletteChoice::DarkScope => interp_stops(DARK_SCOPE_STOPS, v),
        SpectrogramPaletteChoice::Mono => {
            let level = if light_theme {
                (248.0 - v.powf(0.9) * 232.0).round().clamp(0.0, 255.0) as u8
            } else {
                (12.0 + v.powf(1.05) * 238.0).round().clamp(0.0, 255.0) as u8
            };
            [level, level, level]
        }
    }
}

/// Maps normalized `A − B` difference (`0.0 = -60 dB`, `0.5 = 0 dB`, `1.0 = +60 dB`) to diverging RGB.
pub fn spectrogram_diff_rgb(delta_norm: f32) -> [u8; 3] {
    let v = if delta_norm.is_finite() {
        delta_norm.clamp(0.0, 1.0)
    } else {
        0.5
    };
    interp_stops(DIFF_STOPS, v)
}

/// Semantic color tokens for real-time audio meters, spectrum analyzers, and oscilloscopes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterPaletteTokens {
    pub bg: RgbaColor,
    pub track: RgbaColor,
    pub grid: RgbaColor,
    pub axis: RgbaColor,
    pub label: RgbaColor,
    pub level_low: RgbaColor,
    pub level_mid: RgbaColor,
    pub level_warn: RgbaColor,
    pub level_clip: RgbaColor,
    pub rms_marker: RgbaColor,
    pub peak_cap: RgbaColor,
    pub series: [RgbaColor; 6],
}

const METER_DARK_SCOPE: MeterPaletteTokens = MeterPaletteTokens {
    bg: VIEWER_BACKDROP,
    track: rgba(255, 255, 255, 0.08),
    grid: rgba(255, 255, 255, 0.09),
    axis: rgba(255, 255, 255, 0.18),
    label: rgb(0x8a, 0x8f, 0x98),
    level_low: rgb(0x22, 0xc5, 0x5e),
    level_mid: rgb(0x38, 0xbd, 0xf8),
    level_warn: rgb(0xf5, 0x9e, 0x0b),
    level_clip: rgb(0xef, 0x44, 0x44),
    rms_marker: rgba(255, 255, 255, 0.90),
    peak_cap: WHITE,
    series: [
        rgb(0x38, 0xbd, 0xf8),
        rgb(0x22, 0xc5, 0x5e),
        rgb(0xf5, 0x9e, 0x0b),
        rgb(0xa7, 0x8b, 0xfa),
        rgb(0xf4, 0x72, 0xb6),
        rgb(0x2d, 0xd4, 0xbf),
    ],
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeTokens {
    pub bg: RgbaColor,
    pub bg_chrome: RgbaColor,
    pub bg_panel: RgbaColor,
    pub bg_elev: RgbaColor,
    pub bg_subtle: RgbaColor,
    pub bg_hover: RgbaColor,
    pub bg_row_alt: RgbaColor,
    pub bg_sel: RgbaColor,
    pub bg_play: RgbaColor,
    pub tab_active_bg: RgbaColor,
    pub tab_active_border: RgbaColor,
    pub tab_hover_bg: RgbaColor,
    pub border: RgbaColor,
    pub border_strong: RgbaColor,
    pub slider_thumb: RgbaColor,
    pub slider_thumb_border: RgbaColor,
    pub input_border: RgbaColor,
    pub switch_track: RgbaColor,
    pub selection_bg: RgbaColor,
    pub fg: RgbaColor,
    pub fg_2: RgbaColor,
    pub fg_3: RgbaColor,
    pub accent: RgbaColor,
    pub accent_soft: RgbaColor,
    pub accent_fg: RgbaColor,
    pub accent_fill: RgbaColor,
    pub accent_fill_hover: RgbaColor,
    pub accent_fill_active: RgbaColor,
    pub accent_fill_fg: RgbaColor,
    pub ok: RgbaColor,
    pub ok_bg: RgbaColor,
    pub warn: RgbaColor,
    pub warn_bg: RgbaColor,
    pub err: RgbaColor,
    pub err_bg: RgbaColor,
    pub err_fg: RgbaColor,
    pub cue: RgbaColor,
    pub cue_bg: RgbaColor,
    /// Opaque semantic button fills, interaction states, and contrasting ink.
    pub err_fill: RgbaColor,
    pub err_fill_hover: RgbaColor,
    pub err_fill_active: RgbaColor,
    pub err_fill_fg: RgbaColor,
    pub ok_fill: RgbaColor,
    pub ok_fill_hover: RgbaColor,
    pub ok_fill_active: RgbaColor,
    pub ok_fill_fg: RgbaColor,
    pub warn_fill: RgbaColor,
    pub warn_fill_hover: RgbaColor,
    pub warn_fill_active: RgbaColor,
    pub warn_fill_fg: RgbaColor,
    pub cue_fill: RgbaColor,
    pub cue_fill_hover: RgbaColor,
    pub cue_fill_active: RgbaColor,
    pub cue_fill_fg: RgbaColor,
    pub focus: RgbaColor,
    pub sb_thumb: RgbaColor,
    pub sb_thumb_hover: RgbaColor,
    pub sb_thumb_active: RgbaColor,
    pub sb_track: RgbaColor,
    pub send_disabled_bg: RgbaColor,
    pub send_disabled_fg: RgbaColor,
    /// User chat bubble fill.
    pub surface_bubble: RgbaColor,
    /// Code block and skill-body fill.
    pub surface_code: RgbaColor,
    /// Secondary button fill and its hover state.
    pub surface_button: RgbaColor,
    pub surface_button_hover: RgbaColor,
    pub surface_button_active: RgbaColor,
    /// Hover fill of rows inside floating menus.
    pub surface_menu_hover: RgbaColor,
    /// Modal dialog backdrop (also GPUI's `overlay`).
    pub scrim: RgbaColor,
    /// Non-modal backdrop for the right dock drawer.
    pub scrim_overlay: RgbaColor,
    /// Shadow colours for the three elevations: composer lift, floating popovers, modals.
    pub shadow_soft: RgbaColor,
    pub shadow_float: RgbaColor,
    pub shadow_deep: RgbaColor,
    /// Canonical dark app-icon tile, identical in both themes.
    pub brand_tile_bg: RgbaColor,
    pub brand_tile_border: RgbaColor,
    pub brand_tile_hub: RgbaColor,
    /// Image viewer chrome. The viewer is always dark so artwork is judged against a
    /// neutral surround, so these are identical in both themes.
    pub viewer_backdrop: RgbaColor,
    pub viewer_surface: RgbaColor,
    pub viewer_control_hover: RgbaColor,
    pub viewer_control_active: RgbaColor,
    pub viewer_fg: RgbaColor,
    pub viewer_shadow: RgbaColor,
    /// Real-time audio analysis palettes: Monochrome, Classic green/amber/red, and Dark Scope.
    pub meter_mono: MeterPaletteTokens,
    pub meter_classic: MeterPaletteTokens,
    pub meter_dark_scope: MeterPaletteTokens,
}

impl ThemeTokens {
    pub const fn light() -> Self {
        Self {
            bg: rgb(0xff, 0xff, 0xff),
            bg_chrome: rgb(0xf5, 0xf4, 0xf1),
            bg_panel: rgb(0xfa, 0xf9, 0xf7),
            bg_elev: rgb(0xff, 0xff, 0xff),
            bg_subtle: rgb(0xee, 0xed, 0xe9),
            bg_hover: rgb(0xea, 0xe9, 0xe4),
            bg_row_alt: rgb(0xfc, 0xfb, 0xf9),
            bg_sel: rgba(184, 71, 28, 0.12),
            bg_play: rgba(184, 71, 28, 0.08),
            tab_active_bg: rgb(0xff, 0xff, 0xff),
            tab_active_border: rgb(0xda, 0xd8, 0xd2),
            tab_hover_bg: rgb(0xea, 0xe9, 0xe4),
            border: rgb(0xe8, 0xe6, 0xe1),
            border_strong: rgb(0xd4, 0xd2, 0xcc),
            slider_thumb: rgb(0xff, 0xff, 0xff),
            slider_thumb_border: rgb(0xb5, 0xb2, 0xaa),
            input_border: rgb(0xb5, 0xb2, 0xaa),
            switch_track: rgb(0x93, 0x90, 0x88),
            selection_bg: rgba(184, 71, 28, 0.22),
            fg: rgb(0x18, 0x18, 0x1b),
            fg_2: rgb(0x50, 0x50, 0x58),
            fg_3: rgb(0x64, 0x64, 0x6e),
            accent: rgb(0xb8, 0x47, 0x1c),
            accent_soft: rgba(184, 71, 28, 0.09),
            accent_fg: WHITE,
            accent_fill: rgb(0xc4, 0x4e, 0x21),
            accent_fill_hover: rgb(0xae, 0x43, 0x1a),
            accent_fill_active: rgb(0x9c, 0x3b, 0x16),
            accent_fill_fg: WHITE,
            ok: rgb(0x16, 0x65, 0x34),
            ok_bg: rgba(22, 101, 52, 0.09),
            warn: rgb(0x8a, 0x50, 0x00),
            warn_bg: rgba(154, 91, 0, 0.10),
            err: rgb(0xb4, 0x20, 0x20),
            err_bg: rgba(196, 43, 43, 0.09),
            err_fg: rgb(0xff, 0xff, 0xff),
            cue: rgb(0x6d, 0x28, 0xd9),
            cue_bg: rgba(109, 40, 217, 0.09),
            err_fill: rgb(0xc4, 0x2b, 0x2b),
            err_fill_hover: rgb(0xae, 0x24, 0x24),
            err_fill_active: rgb(0x98, 0x1e, 0x1e),
            err_fill_fg: rgb(0xff, 0xff, 0xff),
            ok_fill: rgb(0x16, 0x65, 0x34),
            ok_fill_hover: rgb(0x14, 0x53, 0x2d),
            ok_fill_active: rgb(0x0f, 0x40, 0x22),
            ok_fill_fg: rgb(0xff, 0xff, 0xff),
            warn_fill: rgb(0x8a, 0x50, 0x00),
            warn_fill_hover: rgb(0x75, 0x43, 0x00),
            warn_fill_active: rgb(0x61, 0x37, 0x00),
            warn_fill_fg: rgb(0xff, 0xff, 0xff),
            cue_fill: rgb(0x6d, 0x28, 0xd9),
            cue_fill_hover: rgb(0x5b, 0x21, 0xb6),
            cue_fill_active: rgb(0x4c, 0x1d, 0x95),
            cue_fill_fg: rgb(0xff, 0xff, 0xff),
            focus: rgb(0xb8, 0x47, 0x1c),
            sb_thumb: rgba(24, 24, 27, 0.18),
            sb_thumb_hover: rgba(24, 24, 27, 0.32),
            sb_thumb_active: rgba(24, 24, 27, 0.48),
            sb_track: rgba(0, 0, 0, 0.0),
            send_disabled_bg: rgb(0xee, 0xed, 0xe9),
            send_disabled_fg: rgb(0x8a, 0x8a, 0x94),
            surface_bubble: rgb(0xf3, 0xf2, 0xee),
            surface_code: rgb(0xf6, 0xf5, 0xf2),
            surface_button: rgb(0xee, 0xed, 0xe9),
            surface_button_hover: rgb(0xe3, 0xe1, 0xdb),
            surface_button_active: rgb(0xd8, 0xd6, 0xcf),
            surface_menu_hover: rgb(0xeb, 0xea, 0xe5),
            scrim: rgba(24, 24, 27, 0.22),
            scrim_overlay: rgba(24, 24, 27, 0.34),
            shadow_soft: rgba(24, 24, 27, 0.04),
            shadow_float: rgba(24, 24, 27, 0.08),
            shadow_deep: rgba(24, 24, 27, 0.13),
            brand_tile_bg: rgb(0x1c, 0x1c, 0x20),
            brand_tile_border: rgb(0x30, 0x30, 0x38),
            brand_tile_hub: rgb(0xf0, 0x7d, 0x4f),
            viewer_backdrop: VIEWER_BACKDROP,
            viewer_surface: VIEWER_SURFACE,
            viewer_control_hover: VIEWER_CONTROL_HOVER,
            viewer_control_active: VIEWER_CONTROL_ACTIVE,
            viewer_fg: rgb(0xf5, 0xf5, 0xf7),
            viewer_shadow: BLACK,
            meter_mono: MeterPaletteTokens {
                bg: rgb(0xfa, 0xf9, 0xf7),
                track: rgb(0xe8, 0xe6, 0xe1),
                grid: rgb(0xe8, 0xe6, 0xe1),
                axis: rgb(0xd4, 0xd2, 0xcc),
                label: rgb(0x50, 0x50, 0x58),
                level_low: rgb(0x50, 0x50, 0x58),
                level_mid: rgb(0xb8, 0x47, 0x1c),
                level_warn: rgb(0x8a, 0x50, 0x00),
                level_clip: rgb(0xb4, 0x20, 0x20),
                rms_marker: rgb(0x18, 0x18, 0x1b),
                peak_cap: rgb(0xb8, 0x47, 0x1c),
                series: [
                    rgb(0xb8, 0x47, 0x1c),
                    rgb(0x50, 0x50, 0x58),
                    rgb(0x16, 0x65, 0x34),
                    rgb(0x6d, 0x28, 0xd9),
                    rgb(0x8a, 0x50, 0x00),
                    rgb(0xb4, 0x20, 0x20),
                ],
            },
            meter_classic: MeterPaletteTokens {
                bg: rgb(0xff, 0xff, 0xff),
                track: rgba(0, 0, 0, 0.07),
                grid: rgba(0, 0, 0, 0.08),
                axis: rgba(0, 0, 0, 0.16),
                label: rgb(0x5c, 0x5c, 0x5c),
                level_low: rgb(0x16, 0x65, 0x34),
                level_mid: rgb(0x15, 0x80, 0x3d),
                level_warn: rgb(0xb8, 0x74, 0x00),
                level_clip: rgb(0xc9, 0x3b, 0x3b),
                rms_marker: rgba(24, 24, 27, 0.80),
                peak_cap: rgb(0x10, 0x10, 0x10),
                series: [
                    rgb(0x16, 0x65, 0x34),
                    rgb(0x6d, 0x28, 0xd9),
                    rgb(0x25, 0x63, 0xeb),
                    rgb(0xb8, 0x74, 0x00),
                    rgb(0x0f, 0x76, 0x6e),
                    rgb(0xbe, 0x18, 0x5d),
                ],
            },
            meter_dark_scope: METER_DARK_SCOPE,
        }
    }

    pub const fn dark() -> Self {
        Self {
            bg: rgb(0x14, 0x14, 0x16),
            bg_chrome: rgb(0x1c, 0x1c, 0x20),
            bg_panel: rgb(0x19, 0x19, 0x1c),
            bg_elev: rgb(0x25, 0x25, 0x2a),
            bg_subtle: rgb(0x20, 0x20, 0x25),
            bg_hover: rgb(0x24, 0x24, 0x29),
            bg_row_alt: rgba(255, 255, 255, 0.016),
            bg_sel: rgba(240, 125, 79, 0.13),
            bg_play: rgba(240, 125, 79, 0.07),
            tab_active_bg: rgb(0x26, 0x26, 0x2c),
            tab_active_border: rgb(0x38, 0x38, 0x42),
            tab_hover_bg: rgb(0x25, 0x25, 0x2c),
            border: rgb(0x2a, 0x2a, 0x30),
            border_strong: rgb(0x3d, 0x3d, 0x47),
            slider_thumb: rgb(0xf5, 0xf5, 0xf7),
            slider_thumb_border: rgb(0x3d, 0x3d, 0x47),
            input_border: rgb(0x4e, 0x4e, 0x5a),
            switch_track: rgb(0x5a, 0x5a, 0x68),
            selection_bg: rgba(240, 125, 79, 0.28),
            fg: rgb(0xf5, 0xf5, 0xf7),
            fg_2: rgb(0xb8, 0xb8, 0xc2),
            fg_3: rgb(0x92, 0x92, 0x9e),
            accent: rgb(0xf0, 0x7d, 0x4f),
            accent_soft: rgba(240, 125, 79, 0.14),
            accent_fg: rgb(0x14, 0x14, 0x16),
            accent_fill: rgb(0xc2, 0x4c, 0x21),
            accent_fill_hover: rgb(0xb0, 0x44, 0x1c),
            accent_fill_active: rgb(0x9e, 0x3c, 0x18),
            accent_fill_fg: WHITE,
            ok: rgb(0x4a, 0xde, 0x80),
            ok_bg: rgba(74, 222, 128, 0.12),
            warn: rgb(0xf5, 0xb0, 0x41),
            warn_bg: rgba(245, 176, 65, 0.14),
            err: rgb(0xfc, 0xa5, 0xa5),
            err_bg: rgba(252, 165, 165, 0.14),
            err_fg: rgb(0x14, 0x14, 0x16),
            cue: rgb(0xc4, 0xb5, 0xfd),
            cue_bg: rgba(196, 181, 253, 0.14),
            err_fill: rgb(0xb8, 0x29, 0x29),
            err_fill_hover: rgb(0xc9, 0x33, 0x33),
            err_fill_active: rgb(0x9e, 0x22, 0x22),
            err_fill_fg: rgb(0xff, 0xff, 0xff),
            ok_fill: rgb(0x15, 0x80, 0x3d),
            ok_fill_hover: rgb(0x16, 0x65, 0x34),
            ok_fill_active: rgb(0x14, 0x53, 0x2d),
            ok_fill_fg: rgb(0xff, 0xff, 0xff),
            warn_fill: rgb(0x9a, 0x5b, 0x00),
            warn_fill_hover: rgb(0x85, 0x4e, 0x00),
            warn_fill_active: rgb(0x6f, 0x41, 0x00),
            warn_fill_fg: rgb(0xff, 0xff, 0xff),
            cue_fill: rgb(0x6d, 0x28, 0xd9),
            cue_fill_hover: rgb(0x5b, 0x21, 0xb6),
            cue_fill_active: rgb(0x4c, 0x1d, 0x95),
            cue_fill_fg: rgb(0xff, 0xff, 0xff),
            focus: rgb(0xf0, 0x7d, 0x4f),
            sb_thumb: rgba(255, 255, 255, 0.20),
            sb_thumb_hover: rgba(255, 255, 255, 0.34),
            sb_thumb_active: rgba(255, 255, 255, 0.48),
            sb_track: rgba(0, 0, 0, 0.0),
            send_disabled_bg: rgb(0x32, 0x32, 0x3a),
            send_disabled_fg: rgb(0x7a, 0x7a, 0x86),
            surface_bubble: rgb(0x22, 0x22, 0x27),
            surface_code: rgb(0x17, 0x17, 0x1b),
            surface_button: rgb(0x27, 0x27, 0x2d),
            surface_button_hover: rgb(0x31, 0x31, 0x39),
            surface_button_active: rgb(0x38, 0x38, 0x42),
            surface_menu_hover: rgb(0x2d, 0x2d, 0x35),
            scrim: rgba(0, 0, 0, 0.52),
            scrim_overlay: rgba(0, 0, 0, 0.42),
            shadow_soft: rgba(0, 0, 0, 0.14),
            shadow_float: rgba(0, 0, 0, 0.32),
            shadow_deep: rgba(0, 0, 0, 0.44),
            brand_tile_bg: rgb(0x1c, 0x1c, 0x20),
            brand_tile_border: rgb(0x30, 0x30, 0x38),
            brand_tile_hub: rgb(0xf0, 0x7d, 0x4f),
            viewer_backdrop: VIEWER_BACKDROP,
            viewer_surface: VIEWER_SURFACE,
            viewer_control_hover: VIEWER_CONTROL_HOVER,
            viewer_control_active: VIEWER_CONTROL_ACTIVE,
            viewer_fg: rgb(0xf5, 0xf5, 0xf7),
            viewer_shadow: BLACK,
            meter_mono: MeterPaletteTokens {
                bg: rgb(0x19, 0x19, 0x1c),
                track: rgb(0x2a, 0x2a, 0x30),
                grid: rgb(0x2a, 0x2a, 0x30),
                axis: rgb(0x3d, 0x3d, 0x47),
                label: rgb(0xb8, 0xb8, 0xc2),
                level_low: rgb(0xb8, 0xb8, 0xc2),
                level_mid: rgb(0xf0, 0x7d, 0x4f),
                level_warn: rgb(0xf5, 0xb0, 0x41),
                level_clip: rgb(0xfc, 0xa5, 0xa5),
                rms_marker: rgb(0xf5, 0xf5, 0xf7),
                peak_cap: rgb(0xf0, 0x7d, 0x4f),
                series: [
                    rgb(0xf0, 0x7d, 0x4f),
                    rgb(0xb8, 0xb8, 0xc2),
                    rgb(0x4a, 0xde, 0x80),
                    rgb(0xc4, 0xb5, 0xfd),
                    rgb(0xf5, 0xb0, 0x41),
                    rgb(0xfc, 0xa5, 0xa5),
                ],
            },
            meter_classic: MeterPaletteTokens {
                bg: rgb(0x19, 0x19, 0x19),
                track: rgba(255, 255, 255, 0.075),
                grid: rgba(255, 255, 255, 0.08),
                axis: rgba(255, 255, 255, 0.16),
                label: rgb(0xa3, 0xa3, 0xa3),
                level_low: rgb(0x22, 0xc5, 0x5e),
                level_mid: rgb(0x4a, 0xde, 0x80),
                level_warn: rgb(0xed, 0xa2, 0x09),
                level_clip: rgb(0xeb, 0x7a, 0x7a),
                rms_marker: rgba(255, 255, 255, 0.88),
                peak_cap: rgb(0xf2, 0xf2, 0xf2),
                series: [
                    rgb(0x4a, 0xde, 0x80),
                    rgb(0xc0, 0x84, 0xfc),
                    rgb(0x60, 0xa5, 0xfa),
                    rgb(0xed, 0xa2, 0x09),
                    rgb(0x2d, 0xd4, 0xbf),
                    rgb(0xf4, 0x72, 0xb6),
                ],
            },
            meter_dark_scope: METER_DARK_SCOPE,
        }
    }

    pub const fn for_theme(preference: ThemePreference, system_dark: bool) -> Self {
        match preference {
            ThemePreference::Light => Self::light(),
            ThemePreference::Dark => Self::dark(),
            ThemePreference::System => {
                if system_dark {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
        }
    }

    /// Real-time audio analysis palette for `choice`.
    pub const fn meter_palette(&self, choice: MeterPaletteChoice) -> MeterPaletteTokens {
        match choice {
            MeterPaletteChoice::Monochrome => self.meter_mono,
            MeterPaletteChoice::Classic => self.meter_classic,
            MeterPaletteChoice::DarkScope => self.meter_dark_scope,
        }
    }

    /// Overlay tokens for spectrogram axes, guides, crosshairs, playhead, and wipe handles.
    ///
    /// Pass `light_plot = true` when the spectrogram itself renders on a light canvas
    /// (`SpectrogramPaletteChoice::Mono` in light theme); all other palettes paint on dark plots.
    pub fn spectrogram_overlay(&self, light_plot: bool) -> SpectrogramOverlayTokens {
        let plot = if light_plot {
            Self::light()
        } else {
            Self::dark()
        };
        SpectrogramOverlayTokens {
            bg: self.bg_panel,
            plot_border: self.border_strong,
            grid: plot.fg_2.opacity(0.14),
            cutoff_guide: plot.warn.opacity(0.75),
            nyquist_guide: plot.cue.opacity(0.80),
            axis_label: self.fg_2,
            crosshair: plot.fg.opacity(0.85),
            playhead: plot.accent,
            wipe_line: plot.accent,
            wipe_handle_bg: plot.accent_fill,
            wipe_handle_fg: plot.accent_fill_fg,
            badge_bg: plot.bg_panel.opacity(0.92),
            badge_fg: plot.fg,
        }
    }

    /// Hover fill of the primary (accent) button.
    pub fn primary_hover(&self) -> RgbaColor {
        self.accent_fill_hover
    }

    /// Pressed fill of the primary (accent) button.
    pub fn primary_active(&self) -> RgbaColor {
        self.accent_fill_active
    }

    /// Hover fill of the danger (`err`) button.
    pub fn danger_hover(&self) -> RgbaColor {
        self.err_fill_hover
    }

    /// Pressed fill of the danger (`err`) button.
    pub fn danger_active(&self) -> RgbaColor {
        self.err_fill_active
    }

    /// Hover fill of the success (`ok`) button.
    pub fn success_hover(&self) -> RgbaColor {
        self.ok_fill_hover
    }

    /// Pressed fill of the success (`ok`) button.
    pub fn success_active(&self) -> RgbaColor {
        self.ok_fill_active
    }

    /// Hover fill of the warning (`warn`) button.
    pub fn warning_hover(&self) -> RgbaColor {
        self.warn_fill_hover
    }

    /// Pressed fill of the warning (`warn`) button.
    pub fn warning_active(&self) -> RgbaColor {
        self.warn_fill_active
    }

    /// Hover fill of the info (`cue`) button.
    pub fn info_hover(&self) -> RgbaColor {
        self.cue_fill_hover
    }

    /// Pressed fill of the info (`cue`) button.
    pub fn info_active(&self) -> RgbaColor {
        self.cue_fill_active
    }
}

/// UI font stack from `src/styles/tokens.css`.
pub const FONT_UI_STACK: &[&str] = &[
    "-apple-system",
    "BlinkMacSystemFont",
    "SF Pro Text",
    "Inter",
    "Segoe UI Variable Text",
    "PingFang SC",
    "Microsoft YaHei UI",
    "system-ui",
    "sans-serif",
];

/// Monospace font stack from `src/styles/tokens.css`.
pub const FONT_MONO_STACK: &[&str] = &[
    "SF Mono",
    "ui-monospace",
    "SFMono-Regular",
    "Menlo",
    "Consolas",
    "monospace",
];

/// Monospace family registered with the platform text system.
///
/// GPUI lays out with CoreText on macOS, which panics on an unregistered
/// family, so this is always a concrete face from [`FONT_MONO_STACK`].
pub const fn platform_mono_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "monospace"
    }
}

// ---------------------------------------------------------------------------
// Radius scale (px). `MonoTheme` mirrors SM–XL as `radius_*` fields.
// ---------------------------------------------------------------------------

/// 2 px — progress tracks, drag carets and other hairline bars.
pub const RADIUS_2XS: f32 = 2.0;
/// 4 px — keycaps and tiny window-control glyph boxes.
pub const RADIUS_XS: f32 = 4.0;
/// 6 px — buttons, inputs, menu rows.
pub const RADIUS_SM: f32 = 6.0;
/// 8 px — inset cards, callouts, tool cards, chips.
pub const RADIUS_MD: f32 = 8.0;
/// 12 px — floating surfaces: popovers, chat bubbles, viewer frame.
pub const RADIUS_LG: f32 = 12.0;
/// 16 px — the AI composer card.
pub const RADIUS_XL: f32 = 16.0;
pub const RADIUS_2XL: f32 = 16.8;
pub const RADIUS_3XL: f32 = 21.6;
pub const RADIUS_4XL: f32 = 26.4;
/// Pill / circle: larger than any control so corners always fully round.
pub const RADIUS_FULL: f32 = 9999.0;

// ---------------------------------------------------------------------------
// Type scale (px). Every `rv-ui` text size is one of these steps.
// ---------------------------------------------------------------------------

/// 10 px — micro text: badges, keycaps, counters, context-usage chip.
pub const FONT_SIZE_2XS: f32 = 10.0;
/// 11 px — captions: metadata, helper text, section eyebrows, timestamps.
pub const FONT_SIZE_XS: f32 = 11.0;
/// 12 px — dense UI: table cells, buttons, menu rows, form labels, trace summaries.
pub const FONT_SIZE_SM: f32 = 12.0;
/// 13 px — default body text; GPUI's `Theme::font_size`.
pub const FONT_SIZE_MD: f32 = 13.0;
/// 13.5 px — AI transcript prose (assistant markdown and the user bubble).
///
/// Deliberate optical adjustment, not a missed snap: long-form reading text sits half a
/// step above dense UI body text, paired with [`LINE_HEIGHT_READING`], so a transcript
/// reads as prose next to 13 px chrome without jumping to the 14 px heading step.
pub const FONT_SIZE_READING: f32 = 13.5;
/// 14 px — emphasized body: composer input, card titles, markdown body base.
pub const FONT_SIZE_LG: f32 = 14.0;
/// 16 px — section headings, markdown `h2`.
pub const FONT_SIZE_XL: f32 = 16.0;
/// 18 px — page and dialog titles, markdown `h1`.
pub const FONT_SIZE_2XL: f32 = 18.0;
/// 24 px — display text: the about-page wordmark and empty-state hero.
pub const FONT_SIZE_3XL: f32 = 24.0;

/// Line height for [`FONT_SIZE_2XS`] micro text.
pub const LINE_HEIGHT_2XS: f32 = 12.0;
/// Line height for [`FONT_SIZE_XS`] captions.
pub const LINE_HEIGHT_XS: f32 = 16.0;
/// Line height for [`FONT_SIZE_SM`] dense UI text.
pub const LINE_HEIGHT_SM: f32 = 18.0;
/// Line height for [`FONT_SIZE_MD`] / [`FONT_SIZE_LG`] body text and the user bubble.
pub const LINE_HEIGHT_MD: f32 = 20.0;
/// Line height for [`FONT_SIZE_READING`] transcript prose.
pub const LINE_HEIGHT_READING: f32 = 21.0;

// ---------------------------------------------------------------------------
// Spacing scale (px) on a 2 px grid; the suffix is the pixel value.
// ---------------------------------------------------------------------------

/// No space.
pub const SPACE_0: f32 = 0.0;
/// 1 px — hairline nudges that align a border with its neighbour.
pub const SPACE_1: f32 = 1.0;
/// 2 px — icon-to-label micro gaps, compact vertical padding.
pub const SPACE_2: f32 = 2.0;
/// 4 px — tight gaps inside chips and stacked labels.
pub const SPACE_4: f32 = 4.0;
/// 6 px — gaps between inline controls, small card offsets.
pub const SPACE_6: f32 = 6.0;
/// 8 px — default gap between related controls; menu and popover margins.
pub const SPACE_8: f32 = 8.0;
/// 10 px — horizontal padding of compact cards, buttons and pills.
pub const SPACE_10: f32 = 10.0;
/// 12 px — default panel and card padding.
pub const SPACE_12: f32 = 12.0;
/// 14 px — padding of roomier cards and settings rows.
pub const SPACE_14: f32 = 14.0;
/// 16 px — section padding, gaps between groups.
pub const SPACE_16: f32 = 16.0;
/// 20 px — floating-overlay offsets from window edges.
pub const SPACE_20: f32 = 20.0;
/// 24 px — page gutters (settings, AI transcript).
pub const SPACE_24: f32 = 24.0;
/// 28 px — large empty-state offsets.
pub const SPACE_28: f32 = 28.0;
/// 32 px — roomy empty-state padding.
pub const SPACE_32: f32 = 32.0;

// ---------------------------------------------------------------------------
// Control heights (px).
// ---------------------------------------------------------------------------

/// 20 px — inline badges, cell buttons, titlebar glyph buttons.
pub const CONTROL_H_XS: f32 = 20.0;
/// 24 px — compact buttons, menu rows, inline editors.
pub const CONTROL_H_SM: f32 = 24.0;
/// 26 px — tabs in the 34 px dock and worklist tab strips (4 px inset each side).
pub const CONTROL_H_TAB: f32 = 26.0;
/// 28 px — default buttons, inputs, selects and toolbar rows.
pub const CONTROL_H_MD: f32 = 28.0;
/// 32 px — large buttons and settings navigation rows.
pub const CONTROL_H_LG: f32 = 32.0;
/// 36 px — prominent bars: the image viewer toolbar.
pub const CONTROL_H_XL: f32 = 36.0;

// ---------------------------------------------------------------------------
// Icon and indicator sizes (px).
// ---------------------------------------------------------------------------

/// 6 px — status dots in badges, tool cards and trace rows.
pub const ICON_SIZE_3XS: f32 = 6.0;
/// 8 px — notification dots in toasts and the command center.
pub const ICON_SIZE_2XS: f32 = 8.0;
/// 10 px — inline glyphs inside table cells and column headers.
pub const ICON_SIZE_XS: f32 = 10.0;
/// 12 px — default glyph inside compact buttons and menu rows.
pub const ICON_SIZE_SM: f32 = 12.0;
/// 14 px — glyphs in default buttons and list rows.
pub const ICON_SIZE_MD: f32 = 14.0;
/// 16 px — navigation and tab icons.
pub const ICON_SIZE_LG: f32 = 16.0;

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rgb(color: RgbaColor, hex: &str) {
        assert_eq!(color.to_hex(), hex);
        assert_eq!(color.a, 1.0);
    }

    fn assert_rgba(color: RgbaColor, r: u8, g: u8, b: u8, a: f32) {
        assert_eq!((color.r, color.g, color.b), (r, g, b));
        assert_eq!(color.a, a);
    }

    fn composite(foreground: RgbaColor, background: [f64; 3]) -> [f64; 3] {
        let alpha = f64::from(foreground.a);
        let channels = [foreground.r, foreground.g, foreground.b];
        std::array::from_fn(|i| {
            f64::from(channels[i]) / 255.0 * alpha + background[i] * (1.0 - alpha)
        })
    }

    fn relative_luminance(srgb: [f64; 3]) -> f64 {
        let [r, g, b] = srgb.map(|channel| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    #[test]
    fn wcag_aa_contrast_holds_for_both_themes() {
        for (name, tokens) in [
            ("light", ThemeTokens::light()),
            ("dark", ThemeTokens::dark()),
        ] {
            let canvas = composite(tokens.bg, [1.0; 3]);
            let assert_min_contrast = |fg_name, fg, bg_name, background, minimum| {
                let fg_luma = relative_luminance(composite(fg, background));
                let bg_luma = relative_luminance(background);
                let ratio = (fg_luma.max(bg_luma) + 0.05) / (fg_luma.min(bg_luma) + 0.05);
                assert!(
                    ratio >= minimum,
                    "{name}: {fg_name} on {bg_name}: {ratio:.4}:1 < {minimum}:1"
                );
            };
            let assert_contrast = |fg_name, fg, bg_name, bg| {
                assert_min_contrast(fg_name, fg, bg_name, composite(bg, canvas), 4.5);
            };
            for (bg_name, bg) in [
                ("bg", tokens.bg),
                ("bg_panel", tokens.bg_panel),
                ("bg_chrome", tokens.bg_chrome),
                ("bg_elev", tokens.bg_elev),
                ("surface_button", tokens.surface_button),
                ("tab_active_bg", tokens.tab_active_bg),
                ("tab_hover_bg", tokens.tab_hover_bg),
            ] {
                for (fg_name, fg) in [
                    ("fg", tokens.fg),
                    ("fg_2", tokens.fg_2),
                    ("fg_3", tokens.fg_3),
                ] {
                    assert_contrast(fg_name, fg, bg_name, bg);
                }
            }
            for (bg_name, bg) in [
                ("bg", tokens.bg),
                ("bg_panel", tokens.bg_panel),
                ("bg_chrome", tokens.bg_chrome),
                ("surface_button", tokens.surface_button),
            ] {
                assert_contrast("accent", tokens.accent, bg_name, bg);
            }
            for (bg_name, bg) in [("bg", tokens.bg), ("bg_panel", tokens.bg_panel)] {
                for (fg_name, fg) in [
                    ("ok", tokens.ok),
                    ("warn", tokens.warn),
                    ("err", tokens.err),
                    ("cue", tokens.cue),
                ] {
                    assert_contrast(fg_name, fg, bg_name, bg);
                }
            }
            for (fg_name, fg, bg_name, bg) in [
                (
                    "accent_fill_fg",
                    tokens.accent_fill_fg,
                    "accent_fill",
                    tokens.accent_fill,
                ),
                (
                    "accent_fill_fg",
                    tokens.accent_fill_fg,
                    "accent_fill_hover",
                    tokens.accent_fill_hover,
                ),
                (
                    "accent_fill_fg",
                    tokens.accent_fill_fg,
                    "accent_fill_active",
                    tokens.accent_fill_active,
                ),
                (
                    "err_fill_fg",
                    tokens.err_fill_fg,
                    "err_fill",
                    tokens.err_fill,
                ),
                (
                    "err_fill_fg",
                    tokens.err_fill_fg,
                    "err_fill_hover",
                    tokens.err_fill_hover,
                ),
                (
                    "err_fill_fg",
                    tokens.err_fill_fg,
                    "err_fill_active",
                    tokens.err_fill_active,
                ),
                ("ok_fill_fg", tokens.ok_fill_fg, "ok_fill", tokens.ok_fill),
                (
                    "ok_fill_fg",
                    tokens.ok_fill_fg,
                    "ok_fill_hover",
                    tokens.ok_fill_hover,
                ),
                (
                    "ok_fill_fg",
                    tokens.ok_fill_fg,
                    "ok_fill_active",
                    tokens.ok_fill_active,
                ),
                (
                    "warn_fill_fg",
                    tokens.warn_fill_fg,
                    "warn_fill",
                    tokens.warn_fill,
                ),
                (
                    "warn_fill_fg",
                    tokens.warn_fill_fg,
                    "warn_fill_hover",
                    tokens.warn_fill_hover,
                ),
                (
                    "warn_fill_fg",
                    tokens.warn_fill_fg,
                    "warn_fill_active",
                    tokens.warn_fill_active,
                ),
                (
                    "cue_fill_fg",
                    tokens.cue_fill_fg,
                    "cue_fill",
                    tokens.cue_fill,
                ),
                (
                    "cue_fill_fg",
                    tokens.cue_fill_fg,
                    "cue_fill_hover",
                    tokens.cue_fill_hover,
                ),
                (
                    "cue_fill_fg",
                    tokens.cue_fill_fg,
                    "cue_fill_active",
                    tokens.cue_fill_active,
                ),
                ("accent_fg", tokens.accent_fg, "accent", tokens.accent),
                ("err_fg", tokens.err_fg, "err", tokens.err),
                (
                    "fg",
                    tokens.fg,
                    "surface_button_active",
                    tokens.surface_button_active,
                ),
            ] {
                assert_contrast(fg_name, fg, bg_name, bg);
            }
            let chrome = composite(tokens.bg_chrome, canvas);
            for (fg_name, fg, bg_name, bg) in [
                ("ok", tokens.ok, "ok_bg", tokens.ok_bg),
                ("warn", tokens.warn, "warn_bg", tokens.warn_bg),
                ("err", tokens.err, "err_bg", tokens.err_bg),
                ("cue", tokens.cue, "cue_bg", tokens.cue_bg),
                ("fg", tokens.fg, "selection_bg", tokens.selection_bg),
                ("fg_2", tokens.fg_2, "accent_soft", tokens.accent_soft),
                ("fg_3", tokens.fg_3, "bg_hover", tokens.bg_hover),
                ("fg_3", tokens.fg_3, "bg_subtle", tokens.bg_subtle),
                ("fg_3", tokens.fg_3, "bg_sel", tokens.bg_sel),
            ] {
                assert_min_contrast(fg_name, fg, bg_name, composite(bg, chrome), 4.5);
            }
            for (bg_name, bg) in [
                ("bg_panel", tokens.bg_panel),
                ("switch_thumb", tokens.accent_fill_fg),
            ] {
                assert_min_contrast(
                    "switch_track",
                    tokens.switch_track,
                    bg_name,
                    composite(bg, canvas),
                    if name == "dark" { 2.5 } else { 3.0 },
                );
            }
            let disabled = tokens.send_disabled_bg;
            let elevated = tokens.bg_elev;
            let diff = disabled
                .r
                .abs_diff(elevated.r)
                .max(disabled.g.abs_diff(elevated.g))
                .max(disabled.b.abs_diff(elevated.b));
            assert!(
                diff >= 6,
                "{name}: disabled send/composer channel diff {diff}"
            );
        }
        let light = ThemeTokens::light();
        assert_rgb(light.bg_row_alt, "#fcfbf9");
        let zebra = composite(light.bg_row_alt, [1.0; 3]);
        let selected = composite(light.bg_sel, zebra);
        let diff = selected
            .into_iter()
            .zip(zebra)
            .map(|(selected, zebra)| (selected - zebra).abs() * 255.0)
            .fold(0.0_f64, f64::max);
        assert!(diff >= 20.0, "light: selected/zebra channel diff {diff}");
    }

    #[test]
    fn light_and_dark_match_amber_warm_neutral_palette() {
        let light = ThemeTokens::light();
        assert_rgb(light.bg, "#ffffff");
        assert_rgb(light.bg_panel, "#faf9f7");
        assert_rgb(light.bg_chrome, "#f5f4f1");
        assert_rgb(light.bg_elev, "#ffffff");
        assert_rgb(light.bg_subtle, "#eeede9");
        assert_rgb(light.bg_hover, "#eae9e4");
        assert_rgb(light.bg_row_alt, "#fcfbf9");
        assert_rgb(light.tab_active_bg, "#ffffff");
        assert_rgb(light.tab_active_border, "#dad8d2");
        assert_rgb(light.tab_hover_bg, "#eae9e4");
        assert_rgb(light.border, "#e8e6e1");
        assert_rgb(light.border_strong, "#d4d2cc");
        assert_rgb(light.fg, "#18181b");
        assert_rgb(light.fg_2, "#505058");
        assert_rgb(light.fg_3, "#64646e");
        assert_rgb(light.accent, "#b8471c");
        assert_rgb(light.accent_fill, "#c44e21");
        assert_rgb(light.accent_fill_hover, "#ae431a");
        assert_rgb(light.send_disabled_bg, "#eeede9");
        assert_rgb(light.send_disabled_fg, "#8a8a94");
        assert_rgb(light.surface_button, "#eeede9");
        assert_rgb(light.surface_button_hover, "#e3e1db");
        assert_rgb(light.surface_menu_hover, "#ebeae5");
        assert_rgb(light.surface_bubble, "#f3f2ee");
        assert_rgb(light.surface_code, "#f6f5f2");
        assert_rgb(light.ok, "#166534");
        assert_rgb(light.warn, "#8a5000");
        assert_rgb(light.err, "#b42020");
        assert_rgb(light.err_fg, "#ffffff");
        assert_rgb(light.cue, "#6d28d9");
        assert_rgb(light.focus, "#b8471c");
        assert_rgba(light.bg_sel, 184, 71, 28, 0.12);
        assert_rgba(light.bg_play, 184, 71, 28, 0.08);
        assert_rgba(light.accent_soft, 184, 71, 28, 0.09);
        assert_rgba(light.ok_bg, 22, 101, 52, 0.09);
        assert_rgba(light.warn_bg, 154, 91, 0, 0.10);
        assert_rgba(light.err_bg, 196, 43, 43, 0.09);
        assert_rgba(light.cue_bg, 109, 40, 217, 0.09);
        assert_rgba(light.sb_thumb, 24, 24, 27, 0.18);
        assert_rgba(light.sb_thumb_hover, 24, 24, 27, 0.32);
        assert_rgba(light.sb_thumb_active, 24, 24, 27, 0.48);
        assert_rgba(light.scrim, 24, 24, 27, 0.22);
        assert_rgba(light.scrim_overlay, 24, 24, 27, 0.34);
        assert_rgba(light.shadow_soft, 24, 24, 27, 0.04);
        assert_rgba(light.shadow_float, 24, 24, 27, 0.08);
        assert_rgba(light.shadow_deep, 24, 24, 27, 0.13);
        assert_rgb(light.accent_fg, "#ffffff");
        assert_rgb(light.accent_fill_fg, "#ffffff");
        assert_rgb(light.brand_tile_bg, "#1c1c20");
        assert_rgb(light.brand_tile_border, "#303038");
        assert_rgb(light.brand_tile_hub, "#f07d4f");
        assert_rgb(light.viewer_fg, "#f5f5f7");
        assert_rgb(light.slider_thumb, "#ffffff");
        assert_rgb(light.slider_thumb_border, "#b5b2aa");
        assert_rgb(light.input_border, "#b5b2aa");
        assert_rgb(light.switch_track, "#939088");
        assert_rgba(light.selection_bg, 184, 71, 28, 0.22);
        assert_rgb(light.accent_fill_active, "#9c3b16");
        assert_rgb(light.surface_button_active, "#d8d6cf");
        assert_rgb(light.err_fill, "#c42b2b");
        assert_rgb(light.err_fill_hover, "#ae2424");
        assert_rgb(light.err_fill_active, "#981e1e");
        assert_rgb(light.err_fill_fg, "#ffffff");
        assert_rgb(light.ok_fill, "#166534");
        assert_rgb(light.ok_fill_hover, "#14532d");
        assert_rgb(light.ok_fill_active, "#0f4022");
        assert_rgb(light.ok_fill_fg, "#ffffff");
        assert_rgb(light.warn_fill, "#8a5000");
        assert_rgb(light.warn_fill_hover, "#754300");
        assert_rgb(light.warn_fill_active, "#613700");
        assert_rgb(light.warn_fill_fg, "#ffffff");
        assert_rgb(light.cue_fill, "#6d28d9");
        assert_rgb(light.cue_fill_hover, "#5b21b6");
        assert_rgb(light.cue_fill_active, "#4c1d95");
        assert_rgb(light.cue_fill_fg, "#ffffff");
        assert_rgba(light.meter_classic.rms_marker, 24, 24, 27, 0.80);
        assert_eq!(light.sb_track.a, 0.0);

        let dark = ThemeTokens::dark();
        assert_rgb(dark.bg, "#141416");
        assert_rgb(dark.bg_panel, "#19191c");
        assert_rgb(dark.bg_chrome, "#1c1c20");
        assert_rgb(dark.bg_elev, "#25252a");
        assert_rgb(dark.bg_subtle, "#202025");
        assert_rgb(dark.bg_hover, "#242429");
        assert_rgb(dark.tab_active_bg, "#26262c");
        assert_rgb(dark.tab_active_border, "#383842");
        assert_rgb(dark.tab_hover_bg, "#25252c");
        assert_rgb(dark.border, "#2a2a30");
        assert_rgb(dark.border_strong, "#3d3d47");
        assert_rgb(dark.fg, "#f5f5f7");
        assert_rgb(dark.fg_2, "#b8b8c2");
        assert_rgb(dark.fg_3, "#92929e");
        assert_rgb(dark.accent, "#f07d4f");
        assert_rgb(dark.accent_fill, "#c24c21");
        assert_rgb(dark.accent_fill_hover, "#b0441c");
        assert_rgb(dark.send_disabled_bg, "#32323a");
        assert_rgb(dark.send_disabled_fg, "#7a7a86");
        assert_rgb(dark.surface_button, "#27272d");
        assert_rgb(dark.surface_button_hover, "#313139");
        assert_rgb(dark.surface_menu_hover, "#2d2d35");
        assert_rgb(dark.surface_bubble, "#222227");
        assert_rgb(dark.surface_code, "#17171b");
        assert_rgb(dark.ok, "#4ade80");
        assert_rgb(dark.warn, "#f5b041");
        assert_rgb(dark.err, "#fca5a5");
        assert_rgb(dark.err_fg, "#141416");
        assert_rgb(dark.cue, "#c4b5fd");
        assert_rgb(dark.focus, "#f07d4f");
        assert_rgba(dark.bg_row_alt, 255, 255, 255, 0.016);
        assert_rgba(dark.bg_sel, 240, 125, 79, 0.13);
        assert_rgba(dark.bg_play, 240, 125, 79, 0.07);
        assert_rgba(dark.accent_soft, 240, 125, 79, 0.14);
        assert_rgba(dark.ok_bg, 74, 222, 128, 0.12);
        assert_rgba(dark.warn_bg, 245, 176, 65, 0.14);
        assert_rgba(dark.err_bg, 252, 165, 165, 0.14);
        assert_rgba(dark.cue_bg, 196, 181, 253, 0.14);
        assert_rgba(dark.sb_thumb, 255, 255, 255, 0.20);
        assert_rgba(dark.sb_thumb_hover, 255, 255, 255, 0.34);
        assert_rgba(dark.sb_thumb_active, 255, 255, 255, 0.48);
        assert_rgba(dark.scrim, 0, 0, 0, 0.52);
        assert_rgba(dark.scrim_overlay, 0, 0, 0, 0.42);
        assert_rgba(dark.shadow_soft, 0, 0, 0, 0.14);
        assert_rgba(dark.shadow_float, 0, 0, 0, 0.32);
        assert_rgba(dark.shadow_deep, 0, 0, 0, 0.44);
        assert_rgb(dark.accent_fg, "#141416");
        assert_rgb(dark.accent_fill_fg, "#ffffff");
        assert_rgb(dark.brand_tile_bg, "#1c1c20");
        assert_rgb(dark.brand_tile_border, "#303038");
        assert_rgb(dark.brand_tile_hub, "#f07d4f");
        assert_rgb(dark.viewer_fg, "#f5f5f7");
        assert_rgb(dark.slider_thumb, "#f5f5f7");
        assert_rgb(dark.slider_thumb_border, "#3d3d47");
        assert_rgb(dark.input_border, "#4e4e5a");
        assert_rgb(dark.switch_track, "#5a5a68");
        assert_rgba(dark.selection_bg, 240, 125, 79, 0.28);
        assert_rgb(dark.accent_fill_active, "#9e3c18");
        assert_rgb(dark.surface_button_active, "#383842");
        assert_rgb(dark.err_fill, "#b82929");
        assert_rgb(dark.err_fill_hover, "#c93333");
        assert_rgb(dark.err_fill_active, "#9e2222");
        assert_rgb(dark.err_fill_fg, "#ffffff");
        assert_rgb(dark.ok_fill, "#15803d");
        assert_rgb(dark.ok_fill_hover, "#166534");
        assert_rgb(dark.ok_fill_active, "#14532d");
        assert_rgb(dark.ok_fill_fg, "#ffffff");
        assert_rgb(dark.warn_fill, "#9a5b00");
        assert_rgb(dark.warn_fill_hover, "#854e00");
        assert_rgb(dark.warn_fill_active, "#6f4100");
        assert_rgb(dark.warn_fill_fg, "#ffffff");
        assert_rgb(dark.cue_fill, "#6d28d9");
        assert_rgb(dark.cue_fill_hover, "#5b21b6");
        assert_rgb(dark.cue_fill_active, "#4c1d95");
        assert_rgb(dark.cue_fill_fg, "#ffffff");
        assert_eq!(dark.sb_track.a, 0.0);

        assert_eq!(
            ThemeTokens::for_theme(ThemePreference::Light, true)
                .bg
                .to_hex(),
            "#ffffff"
        );
        assert_eq!(
            ThemeTokens::for_theme(ThemePreference::Dark, false)
                .bg
                .to_hex(),
            "#141416"
        );
        assert_eq!(
            ThemeTokens::for_theme(ThemePreference::System, true)
                .bg
                .to_hex(),
            "#141416"
        );
        assert_eq!(
            ThemeTokens::for_theme(ThemePreference::System, false)
                .bg
                .to_hex(),
            "#ffffff"
        );
        assert_eq!(RADIUS_SM, 6.0);
        assert_eq!(
            FONT_UI_STACK,
            &[
                "-apple-system",
                "BlinkMacSystemFont",
                "SF Pro Text",
                "Inter",
                "Segoe UI Variable Text",
                "PingFang SC",
                "Microsoft YaHei UI",
                "system-ui",
                "sans-serif",
            ]
        );
        assert_eq!(
            FONT_MONO_STACK,
            &[
                "SF Mono",
                "ui-monospace",
                "SFMono-Regular",
                "Menlo",
                "Consolas",
                "monospace",
            ]
        );
        assert!(FONT_MONO_STACK.contains(&platform_mono_font_family()));
        assert_eq!(RADIUS_MD, 8.0);
        assert_eq!(RADIUS_LG, 12.0);
        assert_eq!(RADIUS_XL, 16.0);
    }

    #[test]
    fn viewer_tokens_use_dark_room_palette() {
        for tokens in [ThemeTokens::light(), ThemeTokens::dark()] {
            assert_rgb(tokens.viewer_backdrop, "#08090c");
            assert_rgb(tokens.viewer_surface, "#121216");
            assert_rgb(tokens.viewer_control_hover, "#262730");
            assert_rgb(tokens.viewer_control_active, "#343542");
            assert_rgb(tokens.viewer_shadow, "#000000");
        }
    }

    #[test]
    fn semantic_shades_are_explicit_opaque_fills() {
        for tokens in [ThemeTokens::light(), ThemeTokens::dark()] {
            assert_eq!(tokens.primary_hover(), tokens.accent_fill_hover);
            assert_eq!(tokens.primary_hover().a, 1.0);
            assert_eq!(tokens.primary_active(), tokens.accent_fill_active);
            assert_eq!(tokens.primary_active().a, 1.0);
            assert_eq!(tokens.danger_hover(), tokens.err_fill_hover);
            assert_eq!(tokens.danger_hover().a, 1.0);
            assert_eq!(tokens.danger_active(), tokens.err_fill_active);
            assert_eq!(tokens.danger_active().a, 1.0);
            assert_eq!(tokens.success_hover(), tokens.ok_fill_hover);
            assert_eq!(tokens.success_hover().a, 1.0);
            assert_eq!(tokens.success_active(), tokens.ok_fill_active);
            assert_eq!(tokens.success_active().a, 1.0);
            assert_eq!(tokens.warning_hover(), tokens.warn_fill_hover);
            assert_eq!(tokens.warning_hover().a, 1.0);
            assert_eq!(tokens.warning_active(), tokens.warn_fill_active);
            assert_eq!(tokens.warning_active().a, 1.0);
            assert_eq!(tokens.info_hover(), tokens.cue_fill_hover);
            assert_eq!(tokens.info_hover().a, 1.0);
            assert_eq!(tokens.info_active(), tokens.cue_fill_active);
            assert_eq!(tokens.info_active().a, 1.0);
            // Translucent inputs keep their own alpha, and factors clamp to 0..=1.
            assert_eq!(tokens.err_bg.opacity(0.5).a, tokens.err_bg.a * 0.5);
            assert_eq!(tokens.fg.opacity(2.0), tokens.fg);
            assert_eq!(tokens.fg.opacity(-1.0).a, 0.0);
        }
    }

    #[test]
    fn size_scales_are_strictly_increasing_and_on_their_grids() {
        let scales: [(&str, &[f32]); 7] = [
            (
                "type",
                &[
                    FONT_SIZE_2XS,
                    FONT_SIZE_XS,
                    FONT_SIZE_SM,
                    FONT_SIZE_MD,
                    FONT_SIZE_READING,
                    FONT_SIZE_LG,
                    FONT_SIZE_XL,
                    FONT_SIZE_2XL,
                    FONT_SIZE_3XL,
                ],
            ),
            (
                "line height",
                &[
                    LINE_HEIGHT_2XS,
                    LINE_HEIGHT_XS,
                    LINE_HEIGHT_SM,
                    LINE_HEIGHT_MD,
                    LINE_HEIGHT_READING,
                ],
            ),
            (
                "spacing",
                &[
                    SPACE_0, SPACE_1, SPACE_2, SPACE_4, SPACE_6, SPACE_8, SPACE_10, SPACE_12,
                    SPACE_14, SPACE_16, SPACE_20, SPACE_24, SPACE_28, SPACE_32,
                ],
            ),
            (
                "control height",
                &[
                    CONTROL_H_XS,
                    CONTROL_H_SM,
                    CONTROL_H_TAB,
                    CONTROL_H_MD,
                    CONTROL_H_LG,
                    CONTROL_H_XL,
                ],
            ),
            (
                "icon",
                &[
                    ICON_SIZE_3XS,
                    ICON_SIZE_2XS,
                    ICON_SIZE_XS,
                    ICON_SIZE_SM,
                    ICON_SIZE_MD,
                    ICON_SIZE_LG,
                ],
            ),
            (
                "radius",
                &[
                    RADIUS_2XS,
                    RADIUS_XS,
                    RADIUS_SM,
                    RADIUS_MD,
                    RADIUS_LG,
                    RADIUS_XL,
                    RADIUS_FULL,
                ],
            ),
            ("tab inset", &[CONTROL_H_TAB, crate::TABS_BAR_HEIGHT as f32]),
        ];
        for (name, scale) in scales {
            assert!(
                scale.windows(2).all(|pair| pair[0] < pair[1]),
                "{name} scale must increase: {scale:?}"
            );
        }
        // Only the reading step and the 1 px hairline sit off the whole-pixel / 2 px grids.
        for size in [
            FONT_SIZE_2XS,
            FONT_SIZE_XS,
            FONT_SIZE_SM,
            FONT_SIZE_MD,
            FONT_SIZE_LG,
            FONT_SIZE_XL,
            FONT_SIZE_2XL,
            FONT_SIZE_3XL,
        ] {
            assert_eq!(size.fract(), 0.0, "{size}");
        }
        assert_eq!(FONT_SIZE_READING, 13.5);
        for space in [
            SPACE_0, SPACE_2, SPACE_4, SPACE_6, SPACE_8, SPACE_10, SPACE_12, SPACE_14, SPACE_16,
            SPACE_20, SPACE_24, SPACE_28, SPACE_32,
        ] {
            assert_eq!(space % 2.0, 0.0, "{space}");
        }
        assert_eq!(SPACE_1, 1.0);
        assert_eq!(
            (crate::TABS_BAR_HEIGHT as f32 - CONTROL_H_TAB) / 2.0,
            SPACE_4
        );
    }

    #[test]
    fn meter_palette_tokens_match_theme_and_keep_dark_scope_constant() {
        let light = ThemeTokens::light();
        let dark = ThemeTokens::dark();
        for tokens in [light, dark] {
            let meter = tokens.meter_mono;
            assert_eq!(meter.bg, tokens.bg_panel);
            assert_eq!(meter.grid, tokens.border);
            assert_eq!(meter.axis, tokens.border_strong);
            assert_eq!(meter.label, tokens.fg_2);
            assert_eq!(meter.peak_cap, tokens.accent);
            assert_eq!(meter.level_warn, tokens.warn);
            assert_eq!(meter.level_clip, tokens.err);
            assert_eq!(
                meter.series,
                [
                    tokens.accent,
                    tokens.fg_2,
                    tokens.ok,
                    tokens.cue,
                    tokens.warn,
                    tokens.err
                ]
            );
        }
        assert_ne!(
            light.meter_palette(MeterPaletteChoice::Monochrome).bg,
            dark.meter_palette(MeterPaletteChoice::Monochrome).bg
        );
        assert_ne!(
            light.meter_palette(MeterPaletteChoice::Classic).bg,
            dark.meter_palette(MeterPaletteChoice::Classic).bg
        );
        assert_eq!(
            light.meter_palette(MeterPaletteChoice::DarkScope),
            dark.meter_palette(MeterPaletteChoice::DarkScope)
        );
        assert_eq!(
            light.meter_palette(MeterPaletteChoice::DarkScope).bg,
            light.viewer_backdrop
        );
        assert_eq!(
            serde_json::to_string(&MeterPaletteChoice::DarkScope).unwrap(),
            "\"darkScope\""
        );
        let parsed: MeterPaletteChoice = serde_json::from_str("\"classic\"").unwrap();
        assert_eq!(parsed, MeterPaletteChoice::Classic);
    }

    #[test]
    fn spectrogram_palette_choice_defaults_to_spek_and_round_trips_camel_case() {
        assert_eq!(
            SpectrogramPaletteChoice::default(),
            SpectrogramPaletteChoice::Spek
        );
        assert_eq!(
            serde_json::to_string(&SpectrogramPaletteChoice::DarkScope).unwrap(),
            "\"darkScope\""
        );
        let parsed: SpectrogramPaletteChoice = serde_json::from_str("\"viridis\"").unwrap();
        assert_eq!(parsed, SpectrogramPaletteChoice::Viridis);
    }

    #[test]
    fn spectrogram_palette_rgb_endpoints_mono_inversion_and_nan_safety() {
        let luminance = |rgb: [u8; 3]| u32::from(rgb[0]) + u32::from(rgb[1]) + u32::from(rgb[2]);
        for palette in [
            SpectrogramPaletteChoice::Spek,
            SpectrogramPaletteChoice::Magma,
            SpectrogramPaletteChoice::Viridis,
            SpectrogramPaletteChoice::Inferno,
            SpectrogramPaletteChoice::DarkScope,
        ] {
            let low = spectrogram_palette_rgb(palette, 0.0, false);
            let mid = spectrogram_palette_rgb(palette, 0.5, false);
            let high = spectrogram_palette_rgb(palette, 1.0, false);
            assert!(
                luminance(high) > luminance(low),
                "{palette:?} high must be brighter than low"
            );
            assert_eq!(spectrogram_palette_rgb(palette, -2.0, false), low);
            assert_eq!(spectrogram_palette_rgb(palette, 4.0, false), high);
            assert_eq!(spectrogram_palette_rgb(palette, f32::NAN, false), low);
            assert_ne!(mid, [0, 0, 0]);
        }

        let mono_light_lo = spectrogram_palette_rgb(SpectrogramPaletteChoice::Mono, 0.0, true);
        let mono_light_hi = spectrogram_palette_rgb(SpectrogramPaletteChoice::Mono, 1.0, true);
        assert!(mono_light_lo[0] >= 240);
        assert!(mono_light_hi[0] <= 25);

        let mono_dark_lo = spectrogram_palette_rgb(SpectrogramPaletteChoice::Mono, 0.0, false);
        let mono_dark_hi = spectrogram_palette_rgb(SpectrogramPaletteChoice::Mono, 1.0, false);
        assert!(mono_dark_lo[0] <= 20);
        assert!(mono_dark_hi[0] >= 240);
    }

    #[test]
    fn spectrogram_diff_rgb_is_neutral_at_zero_and_diverging_at_extremes() {
        let neutral = spectrogram_diff_rgb(0.5);
        assert!(neutral[0].abs_diff(neutral[1]) <= 8);
        assert!(neutral[1].abs_diff(neutral[2]) <= 12);
        assert_eq!(spectrogram_diff_rgb(f32::NAN), neutral);

        let pos = spectrogram_diff_rgb(1.0);
        assert!(
            pos[2] > pos[0],
            "positive A-B should lean cyan/blue: {pos:?}"
        );

        let neg = spectrogram_diff_rgb(0.0);
        assert!(
            neg[0] > neg[2],
            "negative A-B should lean warm orange: {neg:?}"
        );
    }

    #[test]
    fn spectrogram_overlay_tokens_provide_contrasting_crosshair_for_dark_and_light_plots() {
        let light = ThemeTokens::light();
        let on_light = light.spectrogram_overlay(true);
        let on_dark = light.spectrogram_overlay(false);
        assert!(on_light.crosshair.r < 64);
        assert!(on_dark.crosshair.r > 200);
        assert_ne!(on_light.wipe_handle_bg, on_dark.wipe_handle_bg);
    }
}
