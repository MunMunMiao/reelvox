//! Primitive-driven semantic colors, surface elevation, and design-token scales.

mod elevation;
mod motion;
mod palettes;
mod primitives;

pub use elevation::*;
pub use motion::*;

use serde::{Deserialize, Serialize};

use crate::ids::{ColorThemeId, ThemePreference};
use palettes::palette_spec;
use primitives::{VIEWER_BACKDROP, WHITE, build_dark_tokens, build_light_tokens, rgb, rgba};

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
    pub color_theme: ColorThemeId,
    pub bg_canvas: RgbaColor,
    pub bg: RgbaColor,
    pub bg_chrome: RgbaColor,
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
    pub card_border: RgbaColor,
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
    /// Form input / select / search trigger surface (`#FFFFFF` / warm-white Light, recessed darker-than-card Dark).
    pub surface_field: RgbaColor,
    /// Recessed inset card surface (`bg_row_alt` Light, `bg_chrome` Dark).
    pub surface_inset: RgbaColor,
    /// Subtle grouped card surface (`#F3F1ED` Light / `#1E1D1B` Dark in Archival Stone),
    /// strictly lighter than `bg_subtle` troughs so segmented controls inside cards keep clean contrast.
    pub surface_card_subtle: RgbaColor,
    /// Recessed sidebar surface (`bg_chrome` Light, `N925` Dark).
    pub surface_sidebar: RgbaColor,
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
    /// 1 px inset rim that separates a surface from its background (Dark only; transparent in Light).
    pub ring_rim: RgbaColor,
    /// Inset rim for elevated surfaces — same polarity, slightly brighter in Dark.
    pub ring_rim_elev: RgbaColor,
    /// Outer halo of the 3-layer focus treatment (accent at low alpha).
    pub focus_halo: RgbaColor,
    /// Tight contact shadow directly under an elevated surface.
    pub shadow_contact: RgbaColor,
    /// Small ambient shadow for cards and resting surfaces.
    pub shadow_ambient_sm: RgbaColor,
    /// Medium ambient shadow for composer and popover elevations.
    pub shadow_ambient_md: RgbaColor,
    /// Large ambient shadow for modals and the viewer stage.
    pub shadow_ambient_lg: RgbaColor,
    /// Hairline divider that reads without competing with `border`.
    pub divider_subtle: RgbaColor,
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
    pub const fn light(color_theme: ColorThemeId) -> Self {
        build_light_tokens(color_theme, palette_spec(color_theme))
    }

    pub const fn dark(color_theme: ColorThemeId) -> Self {
        build_dark_tokens(color_theme, palette_spec(color_theme))
    }

    pub const fn for_theme(
        color_theme: ColorThemeId,
        preference: ThemePreference,
        system_dark: bool,
    ) -> Self {
        match preference {
            ThemePreference::Light => Self::light(color_theme),
            ThemePreference::Dark => Self::dark(color_theme),
            ThemePreference::System => {
                if system_dark {
                    Self::dark(color_theme)
                } else {
                    Self::light(color_theme)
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
            Self::light(self.color_theme)
        } else {
            Self::dark(self.color_theme)
        };
        SpectrogramOverlayTokens {
            bg: self.bg,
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
            badge_bg: plot.bg.opacity(0.92),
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

/// UI font stack, in preference order.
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

/// Monospace font stack, in preference order.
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
/// 4 px — micro pills and compact glyph boxes.
pub const RADIUS_XS: f32 = 4.0;
/// 5 px — keycaps (`MonoKbd`), checkboxes, and inline code chips (`R5`).
pub const RADIUS_KEYCAP: f32 = 5.0;
/// 6 px — compact buttons, inputs, menu rows.
pub const RADIUS_SM: f32 = 6.0;
/// 7 px — standard buttons, inputs, and select triggers (`R7`).
pub const RADIUS_CONTROL: f32 = 7.0;
/// 8 px — segmented tracks, chips, and compact cards.
pub const RADIUS_MD: f32 = 8.0;
/// 10 px — grouped settings cards, collection list cards, and recessed wells.
pub const RADIUS_CARD: f32 = 10.0;
/// 12 px — floating surfaces: popovers, menus, chat bubbles, drag ghosts (`R12`).
pub const RADIUS_LG: f32 = 12.0;
/// 14 px — the AI composer card and large surfaces.
pub const RADIUS_XL: f32 = 14.0;
/// 16 px — Bento workbench grid tiles (`R16`).
pub const RADIUS_BENTO: f32 = 16.0;
/// 20 px — modal dialogs, command center, and viewer chrome (`R20`/`R22`).
pub const RADIUS_2XL: f32 = 20.0;
/// Pill / circle: larger than any control so corners always fully round.
pub const RADIUS_FULL: f32 = 9999.0;

/// Canonical `1rem` baseline in logical pixels.
///
/// Matches GPUI's native root size.
/// [`crate::UiFontSize::Default`] returns this value from `rem_size_px()`;
/// the other steps are `14` / `18` / `20`.
pub const REM_BASE_PX: f32 = 16.0;

// ---------------------------------------------------------------------------
// Type scale (px). Every `rv-ui` text size is one of these steps.
// ---------------------------------------------------------------------------

/// 10 px — micro text: badges, keycaps, counters, context-usage chip.
pub const FONT_SIZE_2XS: f32 = 10.0;
/// 11 px — captions: metadata, helper text, section eyebrows, timestamps.
pub const FONT_SIZE_XS: f32 = 11.0;
/// 12 px — dense UI: table cells, buttons, menu rows, form labels, trace summaries.
pub const FONT_SIZE_SM: f32 = 12.0;
/// 13 px — default dense body text; GPUI's `Theme::font_size` is [`REM_BASE_PX`] scaled by
/// [`crate::UiFontSize`].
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
    fn wcag_aa_contrast_holds_for_all_four_themes_in_light_and_dark() {
        for color_theme in ColorThemeId::ALL {
            for (mode, tokens) in [
                ("light", ThemeTokens::light(color_theme)),
                ("dark", ThemeTokens::dark(color_theme)),
            ] {
                let label = format!("{color_theme}/{mode}");
                let canvas = composite(tokens.bg, [1.0; 3]);
                let assert_min_contrast = |fg_name, fg, bg_name, background, minimum| {
                    let fg_luma = relative_luminance(composite(fg, background));
                    let bg_luma = relative_luminance(background);
                    let ratio = (fg_luma.max(bg_luma) + 0.05) / (fg_luma.min(bg_luma) + 0.05);
                    assert!(
                        ratio >= minimum,
                        "{label}: {fg_name} on {bg_name}: {ratio:.4}:1 < {minimum}:1"
                    );
                };
                let assert_contrast = |fg_name, fg, bg_name, bg| {
                    assert_min_contrast(fg_name, fg, bg_name, composite(bg, canvas), 4.5);
                };
                for (bg_name, bg) in [
                    ("bg", tokens.bg),
                    ("bg_chrome", tokens.bg_chrome),
                    ("bg_elev", tokens.bg_elev),
                    ("surface_button", tokens.surface_button),
                    ("surface_field", tokens.surface_field),
                    ("surface_inset", tokens.surface_inset),
                    ("surface_sidebar", tokens.surface_sidebar),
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
                    ("bg_chrome", tokens.bg_chrome),
                    ("surface_button", tokens.surface_button),
                    ("surface_field", tokens.surface_field),
                    ("surface_inset", tokens.surface_inset),
                    ("surface_sidebar", tokens.surface_sidebar),
                ] {
                    assert_contrast("accent", tokens.accent, bg_name, bg);
                }
                for (fg_name, fg) in [
                    ("ok", tokens.ok),
                    ("warn", tokens.warn),
                    ("err", tokens.err),
                    ("cue", tokens.cue),
                ] {
                    assert_contrast(fg_name, fg, "bg", tokens.bg);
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
                for (bg_name, bg) in [("bg", tokens.bg), ("switch_thumb", tokens.accent_fill_fg)] {
                    assert_min_contrast(
                        "switch_track",
                        tokens.switch_track,
                        bg_name,
                        composite(bg, canvas),
                        if mode == "dark" { 2.5 } else { 3.0 },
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
                    "{label}: disabled send/composer channel diff {diff}"
                );
                if mode == "light" {
                    let zebra = composite(tokens.bg_row_alt, [1.0; 3]);
                    let selected = composite(tokens.bg_sel, zebra);
                    let row_diff = selected
                        .into_iter()
                        .zip(zebra)
                        .map(|(selected, zebra)| (selected - zebra).abs() * 255.0)
                        .fold(0.0_f64, f64::max);
                    assert!(
                        row_diff >= 20.0,
                        "{label}: selected/zebra channel diff {row_diff}"
                    );
                }
            }
        }
    }

    #[test]
    fn archival_stone_matches_matte_primitive_tokens() {
        let light = ThemeTokens::light(ColorThemeId::ArchivalStone);
        assert_eq!(light.color_theme, ColorThemeId::ArchivalStone);
        assert_rgb(light.bg_canvas, "#dfddd8");
        assert_rgb(light.bg, "#faf9f6");
        assert_rgb(light.surface_card_subtle, "#f3f1ed");
        assert_rgb(light.bg_subtle, "#e5e2dc");
        assert_rgb(light.bg_elev, "#ffffff");
        assert_rgb(light.surface_field, "#ffffff");
        assert_rgb(light.surface_button, "#ffffff");
        assert_rgb(light.fg, "#121211");
        assert_rgb(light.accent, "#b8411f");
        assert_rgb(light.accent_fill, "#c24522");
        assert_rgb(light.accent_fill_fg, "#faf9f6");
        assert_rgba(light.ring_rim, 0, 0, 0, 0.0);
        assert_rgba(light.ring_rim_elev, 0, 0, 0, 0.0);
        assert_rgba(light.focus_halo, 0, 0, 0, 0.0);

        let dark = ThemeTokens::dark(ColorThemeId::ArchivalStone);
        assert_eq!(dark.color_theme, ColorThemeId::ArchivalStone);
        assert_rgb(dark.bg_canvas, "#070707");
        assert_rgb(dark.surface_field, "#0b0b0a");
        assert_rgb(dark.bg, "#1a1a19");
        assert_rgb(dark.surface_card_subtle, "#1e1d1b");
        assert_rgb(dark.bg_elev, "#242422");
        assert_rgb(dark.fg, "#f2f0ec");
        assert_rgb(dark.accent, "#dd6e4f");
        assert_rgb(dark.accent_fill, "#c24826");
        assert_rgb(dark.accent_fill_fg, "#faf9f6");
        assert_rgba(dark.ring_rim, 0, 0, 0, 0.0);
        assert_rgba(dark.ring_rim_elev, 0, 0, 0, 0.0);
        assert_rgba(dark.focus_halo, 0, 0, 0, 0.0);

        assert_eq!(
            ThemeTokens::for_theme(ColorThemeId::ArchivalStone, ThemePreference::Light, true)
                .bg
                .to_hex(),
            "#faf9f6"
        );
        assert_eq!(
            ThemeTokens::for_theme(ColorThemeId::ArchivalStone, ThemePreference::Dark, false)
                .bg
                .to_hex(),
            "#1a1a19"
        );
        assert_eq!(RADIUS_SM, 6.0);
        assert!(FONT_MONO_STACK.contains(&platform_mono_font_family()));
        assert_eq!(RADIUS_MD, 8.0);
        assert_eq!(RADIUS_LG, 12.0);
        assert_eq!(RADIUS_XL, 14.0);
        assert_eq!(RADIUS_2XL, 20.0);
    }

    #[test]
    fn card_and_default_meter_surfaces_are_unified_for_all_themes() {
        for color_theme in ColorThemeId::ALL {
            let light = ThemeTokens::light(color_theme);
            let dark = ThemeTokens::dark(color_theme);
            assert_ne!(light.bg, light.bg_canvas, "{color_theme}");
            assert_ne!(light.bg, light.bg_elev, "{color_theme}");
            assert!(
                light.bg_elev.r >= 0xf9 && light.bg_elev.g >= 0xf9 && light.bg_elev.b >= 0xf9,
                "{color_theme}: light bg_elev should be crisp white/warm-white, got {}",
                light.bg_elev.to_hex()
            );
            assert!(
                dark.surface_field.r < dark.bg.r
                    && dark.surface_field.g < dark.bg.g
                    && dark.surface_field.b < dark.bg.b,
                "{color_theme}: dark surface_field must be recessed darker than card bg"
            );
            for tokens in [light, dark] {
                assert_eq!(tokens.bg, tokens.meter_mono.bg, "{color_theme}");
                assert_eq!(tokens.bg, tokens.meter_classic.bg, "{color_theme}");
                assert_eq!(tokens.meter_dark_scope, METER_DARK_SCOPE, "{color_theme}");
                assert_eq!(
                    tokens.meter_dark_scope.bg, tokens.viewer_backdrop,
                    "{color_theme}"
                );
            }
        }
    }

    #[test]
    fn for_theme_preserves_color_theme_across_system_dark_flips() {
        for color_theme in ColorThemeId::ALL {
            assert_eq!(
                ThemeTokens::for_theme(color_theme, ThemePreference::System, true),
                ThemeTokens::dark(color_theme)
            );
            assert_eq!(
                ThemeTokens::for_theme(color_theme, ThemePreference::System, false),
                ThemeTokens::light(color_theme)
            );
            assert_eq!(
                ThemeTokens::for_theme(color_theme, ThemePreference::Light, true),
                ThemeTokens::light(color_theme)
            );
            assert_eq!(
                ThemeTokens::for_theme(color_theme, ThemePreference::Dark, false),
                ThemeTokens::dark(color_theme)
            );
        }
        assert_eq!(
            ThemeTokens::for_theme(
                ColorThemeId::PrussianTitanium,
                ThemePreference::System,
                true
            ),
            ThemeTokens::dark(ColorThemeId::PrussianTitanium)
        );
        assert_eq!(
            ThemeTokens::for_theme(
                ColorThemeId::PrussianTitanium,
                ThemePreference::System,
                false
            ),
            ThemeTokens::light(ColorThemeId::PrussianTitanium)
        );
    }

    #[test]
    fn spectrogram_overlay_uses_active_color_theme_accent() {
        for color_theme in ColorThemeId::ALL {
            let dark = ThemeTokens::dark(color_theme);
            let light = ThemeTokens::light(color_theme);
            let dark_overlay = dark.spectrogram_overlay(false);
            assert_eq!(dark_overlay.playhead, dark.accent);
            assert_eq!(dark_overlay.bg, dark.bg);
            assert_eq!(
                light.spectrogram_overlay(false).playhead,
                dark.accent,
                "dark heatmap inside light shell should use active theme's dark accent"
            );
            assert_eq!(
                dark.spectrogram_overlay(true).playhead,
                light.accent,
                "light mono heatmap inside dark shell should use active theme's light accent"
            );
        }
        let silver = ThemeTokens::dark(ColorThemeId::SilverGelatin);
        assert_eq!(silver.spectrogram_overlay(false).playhead, silver.accent);
    }

    #[test]
    fn viewer_tokens_use_dark_room_palette() {
        for color_theme in ColorThemeId::ALL {
            for tokens in [
                ThemeTokens::light(color_theme),
                ThemeTokens::dark(color_theme),
            ] {
                assert_rgb(tokens.viewer_backdrop, "#050505");
                assert_rgb(tokens.viewer_surface, "#121216");
                assert_rgb(tokens.viewer_control_hover, "#262730");
                assert_rgb(tokens.viewer_control_active, "#343542");
                assert_rgb(tokens.viewer_shadow, "#000000");
                assert_rgb(tokens.brand_tile_bg, "#141413");
                assert_rgb(tokens.brand_tile_hub, "#d95b38");
            }
        }
    }

    #[test]
    fn semantic_shades_are_explicit_opaque_fills() {
        for tokens in [
            ThemeTokens::light(ColorThemeId::ArchivalStone),
            ThemeTokens::dark(ColorThemeId::ArchivalStone),
        ] {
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
                    RADIUS_2XL,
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
        for color_theme in ColorThemeId::ALL {
            let light = ThemeTokens::light(color_theme);
            let dark = ThemeTokens::dark(color_theme);
            for tokens in [light, dark] {
                let meter = tokens.meter_mono;
                assert_eq!(meter.bg, tokens.bg);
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
        }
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
        for color_theme in ColorThemeId::ALL {
            let light = ThemeTokens::light(color_theme);
            let on_light = light.spectrogram_overlay(true);
            let on_dark = light.spectrogram_overlay(false);
            assert!(on_light.crosshair.r < 64, "{color_theme}");
            assert!(on_dark.crosshair.r > 200, "{color_theme}");
            assert_ne!(on_light.playhead, on_dark.playhead, "{color_theme}");
            assert_ne!(on_light.badge_bg, on_dark.badge_bg, "{color_theme}");
            assert_ne!(on_light.badge_fg, on_dark.badge_fg, "{color_theme}");
        }
    }

    #[test]
    fn concentric_radius_scale_matches_spec() {
        assert_eq!(RADIUS_2XS, 2.0);
        assert_eq!(RADIUS_XS, 4.0);
        assert_eq!(RADIUS_SM, 6.0);
        assert_eq!(RADIUS_MD, 8.0);
        assert_eq!(RADIUS_LG, 12.0);
        assert_eq!(RADIUS_XL, 14.0);
        assert_eq!(RADIUS_2XL, 20.0);
        assert_eq!(RADIUS_FULL, 9999.0);
        let scale = [
            RADIUS_2XS, RADIUS_XS, RADIUS_SM, RADIUS_MD, RADIUS_LG, RADIUS_XL, RADIUS_2XL,
        ];
        assert!(
            scale.windows(2).all(|pair| pair[0] < pair[1]),
            "concentric radius scale must increase: {scale:?}"
        );
        const { assert!(RADIUS_FULL > RADIUS_2XL) };
    }

    /// Cubic-bezier point at parameter `t`, with implicit endpoints `(0, 0)` and `(1, 1)`.
    fn bezier_point(spec: BezierSpec, t: f32) -> (f32, f32) {
        let u = 1.0 - t;
        let k1 = 3.0 * u * u * t;
        let k2 = 3.0 * u * t * t;
        let k3 = t * t * t;
        (
            k1 * spec.x1 + k2 * spec.x2 + k3,
            k1 * spec.y1 + k2 * spec.y2 + k3,
        )
    }

    #[test]
    fn motion_durations_and_curves_are_valid_and_monotonic() {
        const {
            assert!(DURATION_FAST_MS < DURATION_EXIT_MS);
            assert!(DURATION_EXIT_MS < DURATION_SNAP_MS);
            assert!(DURATION_SNAP_MS < DURATION_MODAL_EXIT_MS);
            assert!(DURATION_MODAL_EXIT_MS < DURATION_MICRO_MS);
            assert!(DURATION_MICRO_MS < DURATION_BASE_MS);
            assert!(DURATION_BASE_MS < DURATION_SHEET_MS);
        }
        for duration in [
            DURATION_FAST_MS,
            DURATION_EXIT_MS,
            DURATION_SNAP_MS,
            DURATION_MODAL_EXIT_MS,
            DURATION_MICRO_MS,
            DURATION_BASE_MS,
            DURATION_SHEET_MS,
            DURATION_ERROR_SHAKE_MS,
            DURATION_SPINNER_MS,
            DURATION_CLIPBOARD_FEEDBACK_MS,
            DELAY_SUBMENU_GRACE_MS,
            INTERVAL_STEP_HOLD_MS,
            DELAY_HOVER_REVEAL_MS,
            DELAY_LOADING_REVEAL_MS,
            DELAY_TOOLTIP_SKIP_MS,
            DELAY_STEP_HOLD_MS,
            DELAY_TOOLTIP_WARMUP_MS,
            DELAY_TYPEAHEAD_RESET_MS,
            DELAY_SCROLLBAR_HIDE_MS,
            DURATION_INDETERMINATE_MS,
            DURATION_SHIMMER_MS,
            DURATION_PULSE_MS,
            DURATION_REEL_SPIN_MS,
        ] {
            assert!(duration > 0, "duration must be positive: {duration}");
        }
        const {
            assert!(DELAY_SUBMENU_GRACE_MS < DELAY_HOVER_REVEAL_MS);
            assert!(DELAY_HOVER_REVEAL_MS < DURATION_BASE_MS);
            assert!(DELAY_TOOLTIP_SKIP_MS < DELAY_TOOLTIP_WARMUP_MS);
        }

        for curve in [
            EASE_CRISP,
            EASE_EXIT,
            EASE_OUT,
            EASE_SNAP,
            EASE_OVERSHOOT,
            EASE_STANDARD,
            EASE_SHIMMER,
        ] {
            assert!((0.0..=1.0).contains(&curve.x1), "{curve:?}");
            assert!((0.0..=1.0).contains(&curve.x2), "{curve:?}");
            assert_eq!(bezier_point(curve, 0.0), (0.0, 0.0), "{curve:?}");
            assert_eq!(bezier_point(curve, 1.0), (1.0, 1.0), "{curve:?}");
            let samples: Vec<(f32, f32)> = (0..=100)
                .map(|step| bezier_point(curve, step as f32 / 100.0))
                .collect();
            assert!(
                samples.windows(2).all(|pair| pair[0].0 <= pair[1].0),
                "{curve:?} x must be monotonic"
            );
            if curve != EASE_OVERSHOOT {
                assert!(
                    samples.windows(2).all(|pair| pair[0].1 <= pair[1].1 + 1e-6),
                    "{curve:?} y must be monotonic"
                );
            }
        }
        assert!(
            (0..=100).any(|step| bezier_point(EASE_OVERSHOOT, step as f32 / 100.0).1 > 1.0),
            "EASE_OVERSHOOT must overshoot its endpoint"
        );

        for spring in [
            SPRING_MICRO_POP,
            SPRING_INDICATOR,
            SPRING_SNAP,
            SPRING_PANEL,
        ] {
            assert!(spring.stiffness > 0.0, "{spring:?}");
            assert!(spring.damping > 0.0, "{spring:?}");
            assert!(spring.mass > 0.0, "{spring:?}");
        }
        const {
            assert!(SPRING_MICRO_POP.stiffness > SPRING_INDICATOR.stiffness);
            assert!(SPRING_INDICATOR.stiffness > SPRING_SNAP.stiffness);
            assert!(SPRING_SNAP.stiffness > SPRING_PANEL.stiffness);
            assert!(MOTION_SLIDE_SM_PX > 0.0);
            assert!(MOTION_SLIDE_SM_PX < MOTION_SLIDE_MD_PX);
        }

        // Verify perceptual constructor damping regimes (`zeta = 1.0` for `SPRING_INDICATOR`).
        let ind_zeta = SPRING_INDICATOR.damping
            / (2.0 * (SPRING_INDICATOR.stiffness * SPRING_INDICATOR.mass).sqrt());
        assert!((ind_zeta - 1.0).abs() < 1e-5, "ind_zeta={ind_zeta}");
        let pop_zeta = SPRING_MICRO_POP.damping
            / (2.0 * (SPRING_MICRO_POP.stiffness * SPRING_MICRO_POP.mass).sqrt());
        assert!((pop_zeta - 0.8).abs() < 1e-5, "pop_zeta={pop_zeta}");
        let overdamped = SpringSpec::from_duration_bounce(0.30, -0.20);
        let over_zeta =
            overdamped.damping / (2.0 * (overdamped.stiffness * overdamped.mass).sqrt());
        assert!(over_zeta > 1.0, "over_zeta={over_zeta}");
    }

    #[test]
    fn springboard_motion_tokens_are_positive_and_ordered() {
        let tick = INTERVAL_SPRINGBOARD_TICK_MS;
        let reflow = DELAY_SPRINGBOARD_REFLOW_MS;
        let dwell = DELAY_SPRINGBOARD_MERGE_DWELL_MS;
        assert!(tick > 0, "tick interval must be positive: {tick}");
        assert!(
            tick < reflow,
            "one {tick}ms tick must be shorter than the {reflow}ms reflow debounce"
        );
        assert!(
            reflow < dwell,
            "the {reflow}ms reflow debounce must settle before the {dwell}ms merge dwell"
        );
    }

    #[test]
    fn elevation_specs_increase_monotonically_and_dark_rim_polarity_holds() {
        const LADDER: [ElevationLevel; 6] = [
            ElevationLevel::Flat,
            ElevationLevel::Card,
            ElevationLevel::ComposerRest,
            ElevationLevel::ComposerFocus,
            ElevationLevel::Popover,
            ElevationLevel::Modal,
        ];
        for is_dark in [false, true] {
            for level in LADDER {
                let spec = level.spec(is_dark);
                assert!(
                    spec.contact_y >= 0.0 && spec.contact_blur >= 0.0,
                    "{level:?}"
                );
                assert!(
                    spec.ambient_y >= 0.0 && spec.ambient_blur >= 0.0,
                    "{level:?}"
                );
                if !is_dark {
                    assert_eq!(spec.inset_rim_px, 0.0, "{level:?}");
                }
            }
            let specs: Vec<ElevationSpec> =
                LADDER.iter().map(|level| level.spec(is_dark)).collect();
            for pair in specs.windows(2) {
                assert!(
                    pair[0].contact_y <= pair[1].contact_y
                        && pair[0].contact_blur <= pair[1].contact_blur
                        && pair[0].ambient_y <= pair[1].ambient_y
                        && pair[0].ambient_blur <= pair[1].ambient_blur,
                    "elevation ladder must not decrease: {pair:?}"
                );
            }
        }

        for level in [
            ElevationLevel::Flat,
            ElevationLevel::Card,
            ElevationLevel::ComposerRest,
            ElevationLevel::ComposerFocus,
            ElevationLevel::Popover,
            ElevationLevel::Modal,
            ElevationLevel::ViewerStage,
        ] {
            assert_eq!(level.spec(true).inset_rim_px, 0.0, "{level:?}");
            assert_eq!(level.spec(false).inset_rim_px, 0.0, "{level:?}");
        }
        assert_eq!(
            FOCUS_HALO_SPEC,
            FocusHaloSpec {
                inner_gap_px: 1.5,
                ring_spread_px: 1.5,
                halo_blur_px: 0.0,
                halo_spread_px: 0.0,
            }
        );

        // Zero specular rim & zero blur halo holds across all four archival palettes in Light & Dark.
        for color_theme in ColorThemeId::ALL {
            let light = ThemeTokens::light(color_theme);
            let dark = ThemeTokens::dark(color_theme);
            assert_eq!(light.ring_rim.a, 0.0, "{color_theme}");
            assert_eq!(light.ring_rim_elev.a, 0.0, "{color_theme}");
            assert_eq!(dark.ring_rim.a, 0.0, "{color_theme}");
            assert_eq!(dark.ring_rim_elev.a, 0.0, "{color_theme}");
            assert_eq!(light.focus_halo.a, 0.0, "{color_theme}");
            assert_eq!(dark.focus_halo.a, 0.0, "{color_theme}");
            assert_eq!(
                (
                    light.divider_subtle.r,
                    light.divider_subtle.g,
                    light.divider_subtle.b
                ),
                (light.fg.r, light.fg.g, light.fg.b),
                "{color_theme}"
            );
            assert_eq!(light.divider_subtle.a, 0.08, "{color_theme}");
            assert_eq!(
                (
                    dark.divider_subtle.r,
                    dark.divider_subtle.g,
                    dark.divider_subtle.b
                ),
                (255, 255, 255),
                "{color_theme}"
            );
            assert_eq!(dark.divider_subtle.a, 0.07, "{color_theme}");
            for (tokens, contact, sm, md, lg) in [
                (light, 0.06, 0.035, 0.095, 0.14),
                (dark, 0.28, 0.18, 0.36, 0.50),
            ] {
                assert_eq!(tokens.shadow_contact.a, contact, "{color_theme}");
                assert_eq!(tokens.shadow_ambient_sm.a, sm, "{color_theme}");
                assert_eq!(tokens.shadow_ambient_md.a, md, "{color_theme}");
                assert_eq!(tokens.shadow_ambient_lg.a, lg, "{color_theme}");
            }
            assert_eq!(
                (
                    light.shadow_contact.r,
                    light.shadow_contact.g,
                    light.shadow_contact.b
                ),
                (light.fg.r, light.fg.g, light.fg.b),
                "{color_theme}"
            );
            assert_eq!(
                (
                    dark.shadow_contact.r,
                    dark.shadow_contact.g,
                    dark.shadow_contact.b
                ),
                (0, 0, 0),
                "{color_theme}"
            );
        }
    }
}
