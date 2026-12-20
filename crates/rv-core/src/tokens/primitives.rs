//! Primitive neutral, accent, and status color ramps for built-in themes.

use crate::ids::ColorThemeId;

use super::{METER_DARK_SCOPE, MeterPaletteTokens, RgbaColor, ThemeTokens};

pub(super) const fn rgb(r: u8, g: u8, b: u8) -> RgbaColor {
    RgbaColor::rgb(r, g, b)
}

pub(super) const fn hex(v: u32) -> RgbaColor {
    rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub(super) const fn rgba(r: u8, g: u8, b: u8, a: f32) -> RgbaColor {
    RgbaColor::rgba(r, g, b, a)
}

const fn with_alpha(c: RgbaColor, a: f32) -> RgbaColor {
    rgba(c.r, c.g, c.b, a)
}

pub(super) const WHITE: RgbaColor = hex(0xffffff);
pub(super) const BLACK: RgbaColor = hex(0x000000);
pub(super) const VIEWER_BACKDROP: RgbaColor = hex(0x050505);
pub(super) const VIEWER_SURFACE: RgbaColor = hex(0x121216);
pub(super) const VIEWER_CONTROL_HOVER: RgbaColor = hex(0x262730);
pub(super) const VIEWER_CONTROL_ACTIVE: RgbaColor = hex(0x343542);
const VIEWER_FG: RgbaColor = hex(0xf5f5f7);
const BRAND_TILE_BG: RgbaColor = hex(0x141413);
const BRAND_TILE_BORDER: RgbaColor = hex(0x303038);
const BRAND_TILE_HUB: RgbaColor = hex(0xd95b38);

/// Integer-rounded channel interpolation `a * (den - num) / den + b * num / den`.
pub(super) const fn mix_rgb(a: RgbaColor, b: RgbaColor, num: u16, den: u16) -> RgbaColor {
    let inv = den - num;
    let half = den / 2;
    let r = ((a.r as u16 * inv + b.r as u16 * num + half) / den) as u8;
    let g = ((a.g as u16 * inv + b.g as u16 * num + half) / den) as u8;
    let bl = ((a.b as u16 * inv + b.b as u16 * num + half) / den) as u8;
    rgb(r, g, bl)
}

/// Neutral surface and ink ramp shared by Light and Dark theme specifications.
#[derive(Debug, Clone, Copy)]
pub(super) struct NeutralPrimitives {
    pub(super) canvas: RgbaColor,
    pub(super) card: RgbaColor,
    pub(super) chrome: RgbaColor,
    pub(super) elev: RgbaColor,
    pub(super) row_alt: RgbaColor,
    pub(super) subtle: RgbaColor,
    pub(super) hover: RgbaColor,
    pub(super) tab_active_bg: RgbaColor,
    pub(super) tab_active_border: RgbaColor,
    pub(super) tab_hover: RgbaColor,
    pub(super) btn: RgbaColor,
    pub(super) btn_hover: RgbaColor,
    pub(super) btn_active: RgbaColor,
    pub(super) menu_hover: RgbaColor,
    pub(super) bubble: RgbaColor,
    pub(super) code: RgbaColor,
    pub(super) field: RgbaColor,
    pub(super) inset: RgbaColor,
    pub(super) card_subtle: RgbaColor,
    pub(super) sidebar: RgbaColor,
    pub(super) slider_thumb: RgbaColor,
    pub(super) slider_thumb_border: RgbaColor,
    pub(super) send_disabled_bg: RgbaColor,
    pub(super) send_disabled_fg: RgbaColor,
    pub(super) border: RgbaColor,
    pub(super) card_border: RgbaColor,
    pub(super) border_strong: RgbaColor,
    pub(super) input_border: RgbaColor,
    pub(super) switch_track: RgbaColor,
    pub(super) fg: RgbaColor,
    pub(super) fg_2: RgbaColor,
    pub(super) fg_3: RgbaColor,
}

impl NeutralPrimitives {
    /// Builds a Light neutral ramp from its 20 primary hex stops:
    /// `[canvas, card, chrome, elev, row_alt, card_subtle, subtle, hover, btn, btn_hover,
    ///   btn_active, menu_hover, border, card_border, border_strong, input_border, switch_track,
    ///   fg, fg_2, fg_3]`.
    pub(super) const fn light_ramp(s: [u32; 20]) -> Self {
        let [canvas, card, chrome, elev, row_alt, card_subtle, subtle] = [
            hex(s[0]),
            hex(s[1]),
            hex(s[2]),
            hex(s[3]),
            hex(s[4]),
            hex(s[5]),
            hex(s[6]),
        ];
        let [hover, btn, btn_hover, btn_active, menu_hover, border] = [
            hex(s[7]),
            hex(s[8]),
            hex(s[9]),
            hex(s[10]),
            hex(s[11]),
            hex(s[12]),
        ];
        let [
            card_border,
            border_strong,
            input_border,
            switch_track,
            fg,
            fg_2,
            fg_3,
        ] = [
            hex(s[13]),
            hex(s[14]),
            hex(s[15]),
            hex(s[16]),
            hex(s[17]),
            hex(s[18]),
            hex(s[19]),
        ];
        Self {
            canvas,
            card,
            chrome,
            elev,
            row_alt,
            subtle,
            hover,
            tab_active_bg: elev,
            tab_active_border: card_border,
            tab_hover: hover,
            btn,
            btn_hover,
            btn_active,
            menu_hover,
            bubble: mix_rgb(chrome, subtle, 2, 5),
            code: mix_rgb(row_alt, chrome, 2, 3),
            field: btn,
            inset: row_alt,
            card_subtle,
            sidebar: chrome,
            slider_thumb: elev,
            slider_thumb_border: input_border,
            send_disabled_bg: subtle,
            send_disabled_fg: mix_rgb(switch_track, fg_3, 1, 10),
            border,
            card_border,
            border_strong,
            input_border,
            switch_track,
            fg,
            fg_2,
            fg_3,
        }
    }

    /// Builds a Dark neutral ramp from its 22 primary hex stops:
    /// `[canvas, field, sidebar, chrome, card, card_subtle, subtle, elev, hover, btn, btn_hover,
    ///   btn_active, menu_hover, tab_active_border, border, card_border, border_strong,
    ///   input_border, switch_track, fg, fg_2, fg_3]`.
    pub(super) const fn dark_ramp(s: [u32; 22]) -> Self {
        let [
            canvas,
            field,
            sidebar,
            chrome,
            card,
            card_subtle,
            subtle,
            elev,
        ] = [
            hex(s[0]),
            hex(s[1]),
            hex(s[2]),
            hex(s[3]),
            hex(s[4]),
            hex(s[5]),
            hex(s[6]),
            hex(s[7]),
        ];
        let [
            hover,
            btn,
            btn_hover,
            btn_active,
            menu_hover,
            tab_active_border,
            border,
        ] = [
            hex(s[8]),
            hex(s[9]),
            hex(s[10]),
            hex(s[11]),
            hex(s[12]),
            hex(s[13]),
            hex(s[14]),
        ];
        let [
            card_border,
            border_strong,
            input_border,
            switch_track,
            fg,
            fg_2,
            fg_3,
        ] = [
            hex(s[15]),
            hex(s[16]),
            hex(s[17]),
            hex(s[18]),
            hex(s[19]),
            hex(s[20]),
            hex(s[21]),
        ];
        Self {
            canvas,
            card,
            chrome,
            elev,
            row_alt: rgba(255, 255, 255, 0.018),
            subtle,
            hover,
            tab_active_bg: btn,
            tab_active_border,
            tab_hover: mix_rgb(elev, hover, 1, 2),
            btn,
            btn_hover,
            btn_active,
            menu_hover,
            bubble: mix_rgb(chrome, subtle, 4, 5),
            code: sidebar,
            field,
            inset: chrome,
            card_subtle,
            sidebar,
            slider_thumb: fg,
            slider_thumb_border: border_strong,
            send_disabled_bg: mix_rgb(btn, btn_hover, 9, 10),
            send_disabled_fg: mix_rgb(switch_track, fg_3, 1, 2),
            border,
            card_border,
            border_strong,
            input_border,
            switch_track,
            fg,
            fg_2,
            fg_3,
        }
    }
}

/// Accent ink, fill states, and translucent selection/row alphas.
#[derive(Debug, Clone, Copy)]
pub(super) struct AccentPrimitives {
    pub(super) accent: RgbaColor,
    pub(super) accent_fg: RgbaColor,
    pub(super) fill: RgbaColor,
    pub(super) fill_hover: RgbaColor,
    pub(super) fill_active: RgbaColor,
    pub(super) fill_fg: RgbaColor,
    pub(super) sel_alpha: f32,
    pub(super) play_alpha: f32,
    pub(super) soft_alpha: f32,
    pub(super) selection_alpha: f32,
}

impl AccentPrimitives {
    pub(super) const fn light(
        accent: u32,
        accent_fg: u32,
        fills: [u32; 3],
        fill_fg: u32,
        alphas: [f32; 4],
    ) -> Self {
        Self {
            accent: hex(accent),
            accent_fg: hex(accent_fg),
            fill: hex(fills[0]),
            fill_hover: hex(fills[1]),
            fill_active: hex(fills[2]),
            fill_fg: hex(fill_fg),
            sel_alpha: alphas[0],
            play_alpha: alphas[1],
            soft_alpha: alphas[2],
            selection_alpha: alphas[3],
        }
    }

    pub(super) const fn dark(
        accent: u32,
        accent_fg: u32,
        fills: [u32; 3],
        fill_fg: u32,
        alphas: [f32; 4],
    ) -> Self {
        Self {
            accent: hex(accent),
            accent_fg: hex(accent_fg),
            fill: hex(fills[0]),
            fill_hover: hex(fills[1]),
            fill_active: hex(fills[2]),
            fill_fg: hex(fill_fg),
            sel_alpha: alphas[0],
            play_alpha: alphas[1],
            soft_alpha: alphas[2],
            selection_alpha: alphas[3],
        }
    }
}

/// Shared semantic status and classic meter ramps for Light and Dark modes.
#[derive(Debug, Clone, Copy)]
struct StatusPrimitives {
    ok: RgbaColor,
    ok_bg: RgbaColor,
    warn: RgbaColor,
    warn_bg: RgbaColor,
    err: RgbaColor,
    err_bg: RgbaColor,
    cue: RgbaColor,
    cue_bg: RgbaColor,
    err_fill: RgbaColor,
    err_fill_hover: RgbaColor,
    err_fill_active: RgbaColor,
    ok_fill: RgbaColor,
    ok_fill_hover: RgbaColor,
    ok_fill_active: RgbaColor,
    warn_fill: RgbaColor,
    warn_fill_hover: RgbaColor,
    warn_fill_active: RgbaColor,
    cue_fill: RgbaColor,
    cue_fill_hover: RgbaColor,
    cue_fill_active: RgbaColor,
    classic_track: RgbaColor,
    classic_grid: RgbaColor,
    classic_axis: RgbaColor,
    classic_label: RgbaColor,
    classic_low: RgbaColor,
    classic_mid: RgbaColor,
    classic_warn: RgbaColor,
    classic_clip: RgbaColor,
    classic_peak_cap: RgbaColor,
    classic_series: [RgbaColor; 6],
}

impl StatusPrimitives {
    const LIGHT: Self = Self {
        ok: hex(0x2d6a4f),
        ok_bg: rgba(45, 106, 79, 0.09),
        // Mineral ochre-amber darkened from Sketch #A46313 along the same hue so badge labels pass
        // WCAG AA (>= 4.5:1) over warm archival chrome across all four light palettes.
        warn: hex(0x89500c),
        warn_bg: rgba(137, 80, 12, 0.10),
        err: hex(0xa82e2e),
        err_bg: rgba(168, 46, 46, 0.09),
        cue: hex(0x4a488a),
        cue_bg: rgba(74, 72, 138, 0.09),
        err_fill: hex(0xa82e2e),
        err_fill_hover: hex(0x942626),
        err_fill_active: hex(0x7f1f1f),
        ok_fill: hex(0x2d6a4f),
        ok_fill_hover: hex(0x245840),
        ok_fill_active: hex(0x1c4633),
        warn_fill: hex(0x89500c),
        warn_fill_hover: hex(0x744309),
        warn_fill_active: hex(0x603606),
        cue_fill: hex(0x4a488a),
        cue_fill_hover: hex(0x3e3c76),
        cue_fill_active: hex(0x323062),
        classic_track: rgba(0, 0, 0, 0.07),
        classic_grid: rgba(0, 0, 0, 0.08),
        classic_axis: rgba(0, 0, 0, 0.16),
        classic_label: hex(0x5c5c5c),
        classic_low: hex(0x2d6a4f),
        classic_mid: hex(0x1e7a52),
        classic_warn: hex(0xa46313),
        classic_clip: hex(0xa82e2e),
        classic_peak_cap: hex(0x101010),
        classic_series: [
            hex(0x2d6a4f),
            hex(0x4a488a),
            hex(0x234b73),
            hex(0xa46313),
            hex(0x0f766e),
            hex(0xa82e2e),
        ],
    };

    const DARK: Self = Self {
        ok: hex(0x68a688),
        ok_bg: rgba(104, 166, 136, 0.12),
        warn: hex(0xd49b4b),
        warn_bg: rgba(212, 155, 75, 0.14),
        err: hex(0xd66868),
        err_bg: rgba(214, 104, 104, 0.10),
        cue: hex(0x8f8dd9),
        cue_bg: rgba(143, 141, 217, 0.14),
        err_fill: hex(0xa82e2e),
        err_fill_hover: hex(0xba3535),
        err_fill_active: hex(0x912626),
        ok_fill: hex(0x2d6a4f),
        ok_fill_hover: hex(0x255942),
        ok_fill_active: hex(0x1d4835),
        warn_fill: hex(0x89500c),
        warn_fill_hover: hex(0x75440a),
        warn_fill_active: hex(0x613707),
        cue_fill: hex(0x4a488a),
        cue_fill_hover: hex(0x3e3c76),
        cue_fill_active: hex(0x323062),
        classic_track: rgba(255, 255, 255, 0.075),
        classic_grid: rgba(255, 255, 255, 0.08),
        classic_axis: rgba(255, 255, 255, 0.16),
        classic_label: hex(0xa3a3a3),
        classic_low: hex(0x4f9a75),
        classic_mid: hex(0x68a688),
        classic_warn: hex(0xd49b4b),
        classic_clip: hex(0xd66868),
        classic_peak_cap: hex(0xf2f2f2),
        classic_series: [
            hex(0x68a688),
            hex(0x8f8dd9),
            hex(0x73a2cc),
            hex(0xd49b4b),
            hex(0x4da6a0),
            hex(0xd66868),
        ],
    };
}

/// Complete Light and Dark primitive specification for one built-in theme.
#[derive(Debug, Clone, Copy)]
pub(super) struct ThemePaletteSpec {
    pub(super) light_neutral: NeutralPrimitives,
    pub(super) light_accent: AccentPrimitives,
    pub(super) dark_neutral: NeutralPrimitives,
    pub(super) dark_accent: AccentPrimitives,
}

const fn build_tokens(
    color_theme: ColorThemeId,
    n: NeutralPrimitives,
    a: AccentPrimitives,
    is_dark: bool,
) -> ThemeTokens {
    let s = if is_dark {
        StatusPrimitives::DARK
    } else {
        StatusPrimitives::LIGHT
    };
    let (sb_base, sb_a0, sb_a1) = if is_dark {
        (WHITE, 0.20, 0.34)
    } else {
        (n.fg, 0.18, 0.32)
    };
    let (scrim_base, scrim_a, scrim_ov_a, sh_c, sh_sm, sh_md, sh_lg) = if is_dark {
        (BLACK, 0.52, 0.42, 0.28, 0.18, 0.36, 0.50)
    } else {
        (n.fg, 0.32, 0.34, 0.06, 0.035, 0.095, 0.14)
    };
    ThemeTokens {
        color_theme,
        bg_canvas: n.canvas,
        bg: n.card,
        bg_chrome: n.chrome,
        bg_elev: n.elev,
        bg_subtle: n.subtle,
        bg_hover: n.hover,
        bg_row_alt: n.row_alt,
        bg_sel: with_alpha(a.accent, a.sel_alpha),
        bg_play: with_alpha(a.accent, a.play_alpha),
        tab_active_bg: n.tab_active_bg,
        tab_active_border: n.tab_active_border,
        tab_hover_bg: n.tab_hover,
        border: n.border,
        card_border: n.card_border,
        border_strong: n.border_strong,
        slider_thumb: n.slider_thumb,
        slider_thumb_border: n.slider_thumb_border,
        input_border: n.input_border,
        switch_track: n.switch_track,
        selection_bg: with_alpha(a.accent, a.selection_alpha),
        fg: n.fg,
        fg_2: n.fg_2,
        fg_3: n.fg_3,
        accent: a.accent,
        accent_soft: with_alpha(a.accent, a.soft_alpha),
        accent_fg: a.accent_fg,
        accent_fill: a.fill,
        accent_fill_hover: a.fill_hover,
        accent_fill_active: a.fill_active,
        accent_fill_fg: a.fill_fg,
        ok: s.ok,
        ok_bg: s.ok_bg,
        warn: s.warn,
        warn_bg: s.warn_bg,
        err: s.err,
        err_bg: s.err_bg,
        err_fg: if is_dark { n.card } else { WHITE },
        cue: s.cue,
        cue_bg: s.cue_bg,
        err_fill: s.err_fill,
        err_fill_hover: s.err_fill_hover,
        err_fill_active: s.err_fill_active,
        err_fill_fg: WHITE,
        ok_fill: s.ok_fill,
        ok_fill_hover: s.ok_fill_hover,
        ok_fill_active: s.ok_fill_active,
        ok_fill_fg: WHITE,
        warn_fill: s.warn_fill,
        warn_fill_hover: s.warn_fill_hover,
        warn_fill_active: s.warn_fill_active,
        warn_fill_fg: WHITE,
        cue_fill: s.cue_fill,
        cue_fill_hover: s.cue_fill_hover,
        cue_fill_active: s.cue_fill_active,
        cue_fill_fg: WHITE,
        focus: a.accent,
        sb_thumb: with_alpha(sb_base, sb_a0),
        sb_thumb_hover: with_alpha(sb_base, sb_a1),
        sb_thumb_active: with_alpha(sb_base, 0.48),
        sb_track: rgba(0, 0, 0, 0.0),
        send_disabled_bg: n.send_disabled_bg,
        send_disabled_fg: n.send_disabled_fg,
        surface_bubble: n.bubble,
        surface_code: n.code,
        surface_field: n.field,
        surface_inset: n.inset,
        surface_card_subtle: n.card_subtle,
        surface_sidebar: n.sidebar,
        surface_button: n.btn,
        surface_button_hover: n.btn_hover,
        surface_button_active: n.btn_active,
        surface_menu_hover: n.menu_hover,
        scrim: with_alpha(scrim_base, scrim_a),
        scrim_overlay: with_alpha(scrim_base, scrim_ov_a),
        ring_rim: rgba(0, 0, 0, 0.0),
        ring_rim_elev: rgba(0, 0, 0, 0.0),
        focus_halo: rgba(0, 0, 0, 0.0),
        shadow_contact: with_alpha(scrim_base, sh_c),
        shadow_ambient_sm: with_alpha(scrim_base, sh_sm),
        shadow_ambient_md: with_alpha(scrim_base, sh_md),
        shadow_ambient_lg: with_alpha(scrim_base, sh_lg),
        divider_subtle: if is_dark {
            rgba(255, 255, 255, 0.07)
        } else {
            with_alpha(n.fg, 0.08)
        },
        brand_tile_bg: BRAND_TILE_BG,
        brand_tile_border: BRAND_TILE_BORDER,
        brand_tile_hub: BRAND_TILE_HUB,
        viewer_backdrop: VIEWER_BACKDROP,
        viewer_surface: VIEWER_SURFACE,
        viewer_control_hover: VIEWER_CONTROL_HOVER,
        viewer_control_active: VIEWER_CONTROL_ACTIVE,
        viewer_fg: VIEWER_FG,
        viewer_shadow: BLACK,
        meter_mono: MeterPaletteTokens {
            bg: n.card,
            track: n.border,
            grid: n.border,
            axis: n.border_strong,
            label: n.fg_2,
            level_low: n.fg_2,
            level_mid: a.accent,
            level_warn: s.warn,
            level_clip: s.err,
            rms_marker: n.fg,
            peak_cap: a.accent,
            series: [a.accent, n.fg_2, s.ok, s.cue, s.warn, s.err],
        },
        meter_classic: MeterPaletteTokens {
            bg: n.card,
            track: s.classic_track,
            grid: s.classic_grid,
            axis: s.classic_axis,
            label: s.classic_label,
            level_low: s.classic_low,
            level_mid: s.classic_mid,
            level_warn: s.classic_warn,
            level_clip: s.classic_clip,
            rms_marker: if is_dark {
                rgba(255, 255, 255, 0.88)
            } else {
                with_alpha(n.fg, 0.80)
            },
            peak_cap: s.classic_peak_cap,
            series: s.classic_series,
        },
        meter_dark_scope: METER_DARK_SCOPE,
    }
}

pub(super) const fn build_light_tokens(
    color_theme: ColorThemeId,
    spec: &ThemePaletteSpec,
) -> ThemeTokens {
    build_tokens(color_theme, spec.light_neutral, spec.light_accent, false)
}

pub(super) const fn build_dark_tokens(
    color_theme: ColorThemeId,
    spec: &ThemePaletteSpec,
) -> ThemeTokens {
    build_tokens(color_theme, spec.dark_neutral, spec.dark_accent, true)
}
