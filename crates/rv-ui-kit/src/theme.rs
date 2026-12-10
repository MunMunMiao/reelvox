//! Amber Warm-Neutral palette and metrics projected onto GPUI.
//!
//! Token values come from [`rv_core::ThemeTokens`] and the `rv_core` size scales so
//! light, dark, and system appearance share one semantic palette, and every size,
//! spacing and type size in `rv-ui` resolves through [`metrics`]. This module is the
//! only place allowed to build colours from raw channels (guardrail Rule 9).

use gpui_kit::base::LayoutDirection;
use gpui_kit::component::scroll::ScrollbarMode;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{App, FontFeatures, Hsla, SharedString, hsla};
use rv_core::{
    ColorThemeId, Locale, MeterPaletteChoice, MeterPaletteTokens, RgbaColor,
    SpectrogramOverlayTokens, SupportedPlatform, ThemePreference, ThemeTokens, UiFontSize,
    current_platform,
};
use rv_i18n::is_rtl_locale;
use std::sync::Arc;
use std::time::Duration;

/// Design-token metrics. Scalable type, line-height, spacing, control-height and icon
/// steps are [`gpui_kit::Rems`] (`value / rv_core::REM_BASE_PX`), so at
/// [`UiFontSize::Default`] (`16px`) each one resolves 1:1 to its design pixel and scales
/// with `window.rem_size()`. Radius and motion travel stay physical [`gpui_kit::Pixels`].
/// Production UI takes every size from here (or from a named `const` next to its
/// component); Rule 9 rejects raw literals.
pub mod metrics {
    use gpui_kit::{Pixels, Rems, px, rems};

    macro_rules! rem_tokens {
        ($($name:ident),* $(,)?) => {
            $(
                #[doc = concat!("[`rv_core::", stringify!($name), "`] as GPUI rems (`", stringify!($name), "` / [`rv_core::REM_BASE_PX`]).")]
                pub const $name: Rems = rems(rv_core::$name / rv_core::REM_BASE_PX);
            )*
        };
    }

    macro_rules! pixel_tokens {
        ($($name:ident),* $(,)?) => {
            $(
                #[doc = concat!("[`rv_core::", stringify!($name), "`] in GPUI pixels.")]
                pub const $name: Pixels = px(rv_core::$name);
            )*
        };
    }

    rem_tokens!(
        FONT_SIZE_2XS,
        FONT_SIZE_XS,
        FONT_SIZE_SM,
        FONT_SIZE_MD,
        FONT_SIZE_READING,
        FONT_SIZE_LG,
        FONT_SIZE_XL,
        FONT_SIZE_2XL,
        FONT_SIZE_3XL,
        LINE_HEIGHT_2XS,
        LINE_HEIGHT_XS,
        LINE_HEIGHT_SM,
        LINE_HEIGHT_MD,
        LINE_HEIGHT_READING,
        SPACE_0,
        SPACE_1,
        SPACE_2,
        SPACE_4,
        SPACE_6,
        SPACE_8,
        SPACE_10,
        SPACE_12,
        SPACE_14,
        SPACE_16,
        SPACE_20,
        SPACE_24,
        SPACE_28,
        SPACE_32,
        CONTROL_H_XS,
        CONTROL_H_SM,
        CONTROL_H_TAB,
        CONTROL_H_MD,
        CONTROL_H_LG,
        CONTROL_H_XL,
        ICON_SIZE_3XS,
        ICON_SIZE_2XS,
        ICON_SIZE_XS,
        ICON_SIZE_SM,
        ICON_SIZE_MD,
        ICON_SIZE_LG,
    );

    pixel_tokens!(
        RADIUS_2XS,
        RADIUS_XS,
        RADIUS_SM,
        RADIUS_MD,
        RADIUS_LG,
        RADIUS_XL,
        RADIUS_2XL,
        RADIUS_FULL,
    );

    /// [`rv_core::MOTION_SLIDE_SM_PX`] in GPUI pixels.
    pub const MOTION_SLIDE_SM: Pixels = px(rv_core::MOTION_SLIDE_SM_PX);
    /// [`rv_core::MOTION_SLIDE_MD_PX`] in GPUI pixels.
    pub const MOTION_SLIDE_MD: Pixels = px(rv_core::MOTION_SLIDE_MD_PX);

    /// Resolves a `Rems` token to `Pixels` against `rem_size` (`window.rem_size()`).
    pub fn px_at(value: Rems, rem_size: Pixels) -> Pixels {
        value.to_pixels(rem_size)
    }

    /// Reads the active `1rem` base size from `gpui-component`'s global `Theme`
    /// (falling back to `rv_core::REM_BASE_PX` when `Theme` is not installed).
    pub fn app_rem_size(cx: &gpui_kit::App) -> Pixels {
        if cx.has_global::<gpui_kit::component::Theme>() {
            gpui_kit::component::ActiveTheme::theme(cx).font_size
        } else {
            px(rv_core::REM_BASE_PX)
        }
    }
}

/// Meter, spectrum, and oscilloscope palette in GPUI HSLA.
///
/// Mirrors [`MeterPaletteTokens`] one-to-one so `PlotCanvas` consumers never build colours
/// from raw channels (guardrail Rule 9).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeterPalette {
    pub bg: Hsla,
    pub track: Hsla,
    pub grid: Hsla,
    pub axis: Hsla,
    pub label: Hsla,
    pub level_low: Hsla,
    pub level_mid: Hsla,
    pub level_warn: Hsla,
    pub level_clip: Hsla,
    pub rms_marker: Hsla,
    pub peak_cap: Hsla,
    pub series: [Hsla; 6],
}

impl MeterPalette {
    fn from_tokens(tokens: MeterPaletteTokens) -> Self {
        Self {
            bg: rgba_to_hsla(tokens.bg),
            track: rgba_to_hsla(tokens.track),
            grid: rgba_to_hsla(tokens.grid),
            axis: rgba_to_hsla(tokens.axis),
            label: rgba_to_hsla(tokens.label),
            level_low: rgba_to_hsla(tokens.level_low),
            level_mid: rgba_to_hsla(tokens.level_mid),
            level_warn: rgba_to_hsla(tokens.level_warn),
            level_clip: rgba_to_hsla(tokens.level_clip),
            rms_marker: rgba_to_hsla(tokens.rms_marker),
            peak_cap: rgba_to_hsla(tokens.peak_cap),
            series: tokens.series.map(rgba_to_hsla),
        }
    }
}

/// Spectrogram axis, guide, crosshair, playhead, and wipe-handle palette in GPUI HSLA.
///
/// Mirrors [`SpectrogramOverlayTokens`] one-to-one so the spectrogram plugin never builds
/// colours from raw channels (guardrail Rule 9).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectrogramOverlayPalette {
    pub bg: Hsla,
    pub plot_border: Hsla,
    pub grid: Hsla,
    pub cutoff_guide: Hsla,
    pub nyquist_guide: Hsla,
    pub axis_label: Hsla,
    pub crosshair: Hsla,
    pub playhead: Hsla,
    pub wipe_line: Hsla,
    pub wipe_handle_bg: Hsla,
    pub wipe_handle_fg: Hsla,
    pub badge_bg: Hsla,
    pub badge_fg: Hsla,
}

impl SpectrogramOverlayPalette {
    fn from_tokens(tokens: SpectrogramOverlayTokens) -> Self {
        Self {
            bg: rgba_to_hsla(tokens.bg),
            plot_border: rgba_to_hsla(tokens.plot_border),
            grid: rgba_to_hsla(tokens.grid),
            cutoff_guide: rgba_to_hsla(tokens.cutoff_guide),
            nyquist_guide: rgba_to_hsla(tokens.nyquist_guide),
            axis_label: rgba_to_hsla(tokens.axis_label),
            crosshair: rgba_to_hsla(tokens.crosshair),
            playhead: rgba_to_hsla(tokens.playhead),
            wipe_line: rgba_to_hsla(tokens.wipe_line),
            wipe_handle_bg: rgba_to_hsla(tokens.wipe_handle_bg),
            wipe_handle_fg: rgba_to_hsla(tokens.wipe_handle_fg),
            badge_bg: rgba_to_hsla(tokens.badge_bg),
            badge_fg: rgba_to_hsla(tokens.badge_fg),
        }
    }
}

/// One resolved built-in color theme, including material, rim, focus-halo, and shadow tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonoTheme {
    pub color_theme: ColorThemeId,
    pub bg_canvas: Hsla,
    pub bg: Hsla,
    pub bg_chrome: Hsla,
    pub bg_elev: Hsla,
    pub bg_subtle: Hsla,
    pub bg_hover: Hsla,
    pub bg_row_alt: Hsla,
    pub bg_sel: Hsla,
    pub bg_play: Hsla,
    pub tab_active_bg: Hsla,
    pub tab_active_border: Hsla,
    pub tab_hover_bg: Hsla,
    pub border: Hsla,
    pub card_border: Hsla,
    pub border_strong: Hsla,
    pub slider_thumb: Hsla,
    pub slider_thumb_border: Hsla,
    pub input_border: Hsla,
    pub switch_track: Hsla,
    pub selection_bg: Hsla,
    pub fg: Hsla,
    pub fg_2: Hsla,
    pub fg_3: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_fg: Hsla,
    pub accent_fill: Hsla,
    pub accent_fill_hover: Hsla,
    pub accent_fill_active: Hsla,
    pub accent_fill_fg: Hsla,
    pub ok: Hsla,
    pub ok_bg: Hsla,
    pub warn: Hsla,
    pub warn_bg: Hsla,
    pub err: Hsla,
    pub err_bg: Hsla,
    pub err_fg: Hsla,
    pub cue: Hsla,
    pub cue_bg: Hsla,
    pub err_fill: Hsla,
    pub err_fill_hover: Hsla,
    pub err_fill_active: Hsla,
    pub err_fill_fg: Hsla,
    pub ok_fill: Hsla,
    pub ok_fill_hover: Hsla,
    pub ok_fill_active: Hsla,
    pub ok_fill_fg: Hsla,
    pub warn_fill: Hsla,
    pub warn_fill_hover: Hsla,
    pub warn_fill_active: Hsla,
    pub warn_fill_fg: Hsla,
    pub cue_fill: Hsla,
    pub cue_fill_hover: Hsla,
    pub cue_fill_active: Hsla,
    pub cue_fill_fg: Hsla,
    pub focus: Hsla,
    pub sb_thumb: Hsla,
    pub sb_thumb_hover: Hsla,
    pub sb_thumb_active: Hsla,
    pub sb_track: Hsla,
    pub send_disabled_bg: Hsla,
    pub send_disabled_fg: Hsla,
    pub surface_bubble: Hsla,
    pub surface_code: Hsla,
    pub surface_field: Hsla,
    pub surface_inset: Hsla,
    pub surface_sidebar: Hsla,
    pub surface_button: Hsla,
    pub surface_button_hover: Hsla,
    pub surface_button_active: Hsla,
    pub surface_menu_hover: Hsla,
    pub scrim: Hsla,
    pub scrim_overlay: Hsla,
    /// 1 px inset rim that separates a surface from its background (Dark only).
    pub ring_rim: Hsla,
    /// Inset rim for elevated surfaces — same polarity, slightly brighter in Dark.
    pub ring_rim_elev: Hsla,
    /// Outer halo of the 3-layer focus treatment (accent at low alpha).
    pub focus_halo: Hsla,
    /// Tight contact shadow directly under an elevated surface.
    pub shadow_contact: Hsla,
    /// Small ambient shadow for cards and resting surfaces.
    pub shadow_ambient_sm: Hsla,
    /// Medium ambient shadow for composer and popover elevations.
    pub shadow_ambient_md: Hsla,
    /// Large ambient shadow for modals and the viewer stage.
    pub shadow_ambient_lg: Hsla,
    /// Hairline divider that reads without competing with `border`.
    pub divider_subtle: Hsla,
    pub brand_tile_bg: Hsla,
    pub brand_tile_border: Hsla,
    pub brand_tile_hub: Hsla,
    pub viewer_backdrop: Hsla,
    pub viewer_surface: Hsla,
    pub viewer_control_hover: Hsla,
    pub viewer_control_active: Hsla,
    pub viewer_fg: Hsla,
    pub viewer_shadow: Hsla,
    pub meter_mono: MeterPalette,
    pub meter_classic: MeterPalette,
    pub meter_dark_scope: MeterPalette,
    pub is_dark: bool,
}

impl MonoTheme {
    /// Build the palette for `color_theme` and `preference`, honoring the OS appearance when it is system.
    pub fn resolve(
        color_theme: ColorThemeId,
        preference: ThemePreference,
        system_dark: bool,
    ) -> Self {
        let is_dark = match preference {
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
            ThemePreference::System => system_dark,
        };
        Self::from_tokens(
            ThemeTokens::for_theme(color_theme, preference, system_dark),
            is_dark,
        )
    }

    /// Map every semantic colour token into HSLA.
    pub fn from_tokens(tokens: ThemeTokens, is_dark: bool) -> Self {
        Self {
            color_theme: tokens.color_theme,
            bg_canvas: rgba_to_hsla(tokens.bg_canvas),
            bg: rgba_to_hsla(tokens.bg),
            bg_chrome: rgba_to_hsla(tokens.bg_chrome),
            bg_elev: rgba_to_hsla(tokens.bg_elev),
            bg_subtle: rgba_to_hsla(tokens.bg_subtle),
            bg_hover: rgba_to_hsla(tokens.bg_hover),
            bg_row_alt: rgba_to_hsla(tokens.bg_row_alt),
            bg_sel: rgba_to_hsla(tokens.bg_sel),
            bg_play: rgba_to_hsla(tokens.bg_play),
            tab_active_bg: rgba_to_hsla(tokens.tab_active_bg),
            tab_active_border: rgba_to_hsla(tokens.tab_active_border),
            tab_hover_bg: rgba_to_hsla(tokens.tab_hover_bg),
            border: rgba_to_hsla(tokens.border),
            card_border: rgba_to_hsla(tokens.card_border),
            border_strong: rgba_to_hsla(tokens.border_strong),
            slider_thumb: rgba_to_hsla(tokens.slider_thumb),
            slider_thumb_border: rgba_to_hsla(tokens.slider_thumb_border),
            input_border: rgba_to_hsla(tokens.input_border),
            switch_track: rgba_to_hsla(tokens.switch_track),
            selection_bg: rgba_to_hsla(tokens.selection_bg),
            fg: rgba_to_hsla(tokens.fg),
            fg_2: rgba_to_hsla(tokens.fg_2),
            fg_3: rgba_to_hsla(tokens.fg_3),
            accent: rgba_to_hsla(tokens.accent),
            accent_soft: rgba_to_hsla(tokens.accent_soft),
            accent_fg: rgba_to_hsla(tokens.accent_fg),
            accent_fill: rgba_to_hsla(tokens.accent_fill),
            accent_fill_hover: rgba_to_hsla(tokens.accent_fill_hover),
            accent_fill_active: rgba_to_hsla(tokens.accent_fill_active),
            accent_fill_fg: rgba_to_hsla(tokens.accent_fill_fg),
            ok: rgba_to_hsla(tokens.ok),
            ok_bg: rgba_to_hsla(tokens.ok_bg),
            warn: rgba_to_hsla(tokens.warn),
            warn_bg: rgba_to_hsla(tokens.warn_bg),
            err: rgba_to_hsla(tokens.err),
            err_bg: rgba_to_hsla(tokens.err_bg),
            err_fg: rgba_to_hsla(tokens.err_fg),
            cue: rgba_to_hsla(tokens.cue),
            cue_bg: rgba_to_hsla(tokens.cue_bg),
            err_fill: rgba_to_hsla(tokens.err_fill),
            err_fill_hover: rgba_to_hsla(tokens.err_fill_hover),
            err_fill_active: rgba_to_hsla(tokens.err_fill_active),
            err_fill_fg: rgba_to_hsla(tokens.err_fill_fg),
            ok_fill: rgba_to_hsla(tokens.ok_fill),
            ok_fill_hover: rgba_to_hsla(tokens.ok_fill_hover),
            ok_fill_active: rgba_to_hsla(tokens.ok_fill_active),
            ok_fill_fg: rgba_to_hsla(tokens.ok_fill_fg),
            warn_fill: rgba_to_hsla(tokens.warn_fill),
            warn_fill_hover: rgba_to_hsla(tokens.warn_fill_hover),
            warn_fill_active: rgba_to_hsla(tokens.warn_fill_active),
            warn_fill_fg: rgba_to_hsla(tokens.warn_fill_fg),
            cue_fill: rgba_to_hsla(tokens.cue_fill),
            cue_fill_hover: rgba_to_hsla(tokens.cue_fill_hover),
            cue_fill_active: rgba_to_hsla(tokens.cue_fill_active),
            cue_fill_fg: rgba_to_hsla(tokens.cue_fill_fg),
            focus: rgba_to_hsla(tokens.focus),
            sb_thumb: rgba_to_hsla(tokens.sb_thumb),
            sb_thumb_hover: rgba_to_hsla(tokens.sb_thumb_hover),
            sb_thumb_active: rgba_to_hsla(tokens.sb_thumb_active),
            sb_track: rgba_to_hsla(tokens.sb_track),
            send_disabled_bg: rgba_to_hsla(tokens.send_disabled_bg),
            send_disabled_fg: rgba_to_hsla(tokens.send_disabled_fg),
            surface_bubble: rgba_to_hsla(tokens.surface_bubble),
            surface_code: rgba_to_hsla(tokens.surface_code),
            surface_field: rgba_to_hsla(tokens.surface_field),
            surface_inset: rgba_to_hsla(tokens.surface_inset),
            surface_sidebar: rgba_to_hsla(tokens.surface_sidebar),
            surface_button: rgba_to_hsla(tokens.surface_button),
            surface_button_hover: rgba_to_hsla(tokens.surface_button_hover),
            surface_button_active: rgba_to_hsla(tokens.surface_button_active),
            surface_menu_hover: rgba_to_hsla(tokens.surface_menu_hover),
            scrim: rgba_to_hsla(tokens.scrim),
            scrim_overlay: rgba_to_hsla(tokens.scrim_overlay),
            ring_rim: rgba_to_hsla(tokens.ring_rim),
            ring_rim_elev: rgba_to_hsla(tokens.ring_rim_elev),
            focus_halo: rgba_to_hsla(tokens.focus_halo),
            shadow_contact: rgba_to_hsla(tokens.shadow_contact),
            shadow_ambient_sm: rgba_to_hsla(tokens.shadow_ambient_sm),
            shadow_ambient_md: rgba_to_hsla(tokens.shadow_ambient_md),
            shadow_ambient_lg: rgba_to_hsla(tokens.shadow_ambient_lg),
            divider_subtle: rgba_to_hsla(tokens.divider_subtle),
            brand_tile_bg: rgba_to_hsla(tokens.brand_tile_bg),
            brand_tile_border: rgba_to_hsla(tokens.brand_tile_border),
            brand_tile_hub: rgba_to_hsla(tokens.brand_tile_hub),
            viewer_backdrop: rgba_to_hsla(tokens.viewer_backdrop),
            viewer_surface: rgba_to_hsla(tokens.viewer_surface),
            viewer_control_hover: rgba_to_hsla(tokens.viewer_control_hover),
            viewer_control_active: rgba_to_hsla(tokens.viewer_control_active),
            viewer_fg: rgba_to_hsla(tokens.viewer_fg),
            viewer_shadow: rgba_to_hsla(tokens.viewer_shadow),
            meter_mono: MeterPalette::from_tokens(tokens.meter_mono),
            meter_classic: MeterPalette::from_tokens(tokens.meter_classic),
            meter_dark_scope: MeterPalette::from_tokens(tokens.meter_dark_scope),
            is_dark,
        }
    }

    /// The palette chosen by a real-time analyzer's own configuration.
    pub fn meter_palette(&self, choice: MeterPaletteChoice) -> MeterPalette {
        match choice {
            MeterPaletteChoice::Monochrome => self.meter_mono,
            MeterPaletteChoice::Classic => self.meter_classic,
            MeterPaletteChoice::DarkScope => self.meter_dark_scope,
        }
    }

    /// Overlay palette for spectrogram axes, guides, crosshairs, playhead, and wipe handles.
    ///
    /// Pass `light_plot = true` when the heatmap itself is light (the `Mono` palette in a
    /// light theme); every other palette paints on a dark plot.
    pub fn spectrogram_overlay(&self, light_plot: bool) -> SpectrogramOverlayPalette {
        let tokens = if self.is_dark {
            ThemeTokens::dark(self.color_theme)
        } else {
            ThemeTokens::light(self.color_theme)
        };
        SpectrogramOverlayPalette::from_tokens(tokens.spectrogram_overlay(light_plot))
    }
}

/// Convert an 8-bit RGBA token into GPUI's HSLA. Alpha is preserved.
///
/// `const` so token-derived constants can be built at compile time without raw channels.
pub const fn rgba_to_hsla(color: RgbaColor) -> Hsla {
    let r = color.r as f32 / 255.0;
    let g = color.g as f32 / 255.0;
    let b = color.b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    let (hue, saturation) = if delta == 0.0 {
        (0.0, 0.0)
    } else {
        let saturation = if lightness > 0.5 {
            delta / (2.0 - max - min)
        } else {
            delta / (max + min)
        };
        let hue = if (max - r).abs() < f32::EPSILON {
            let mut sector = (g - b) / delta;
            if g < b {
                sector += 6.0;
            }
            sector / 6.0
        } else if (max - g).abs() < f32::EPSILON {
            ((b - r) / delta + 2.0) / 6.0
        } else {
            ((r - g) / delta + 4.0) / 6.0
        };
        (hue, saturation)
    };
    hsla(hue, saturation, lightness, color.a)
}

/// Five representative stops from [`rv_core::spectrogram_palette_rgb`] for palette preview swatches.
pub fn spectrogram_palette_stops(
    choice: rv_core::SpectrogramPaletteChoice,
    light_theme: bool,
) -> [Hsla; 5] {
    [0.05_f32, 0.28, 0.52, 0.76, 0.95].map(|norm| {
        let [r, g, b] = rv_core::spectrogram_palette_rgb(choice, norm, light_theme);
        rgba_to_hsla(RgbaColor::rgb(r, g, b))
    })
}

/// OpenType `tnum` so durations, counts, and percentages do not wobble.
pub fn tabular_font_features() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
}

/// Monospace family already resolved by gpui-component onto an installed font.
///
/// Do not assign a comma-separated or unchecked family name: GPUI panics when
/// the named family is not installed.
pub fn mono_font_family(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// Push the resolved palette, radii, focus ring, root `rem` size, and RTL direction into GPUI.
pub fn apply_theme_to_gpui(
    color_theme: ColorThemeId,
    preference: ThemePreference,
    locale: Locale,
    system_dark: bool,
    ui_font_size: UiFontSize,
    cx: &mut App,
) {
    let mono = MonoTheme::resolve(color_theme, preference, system_dark);
    let mode = if mono.is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        paint_theme_colors(theme, &mono);
        theme.radius = metrics::RADIUS_MD;
        theme.radius_lg = metrics::RADIUS_LG;
        theme.focus_ring = false;
        Arc::make_mut(&mut theme.highlight_theme)
            .style
            .editor_background = Some(mono.surface_code);
        theme.font_size = gpui_kit::px(ui_font_size.rem_size_px());
        theme.mono_font_size = gpui_kit::px(rv_core::FONT_SIZE_MD * ui_font_size.scale());
        theme.scrollbar_mode = if current_platform() == SupportedPlatform::Darwin {
            ScrollbarMode::Hover
        } else {
            ScrollbarMode::Always
        };
    });
    let direction = if is_rtl_locale(locale) {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    };
    direction.set_global(cx);
    gpui_kit::component::tooltip::TooltipDefaults::new()
        .with_grace_period(Duration::ZERO)
        .install(cx);
    // Font size and palette can change while light/dark stays put. Refresh every open
    // window so the new `rem` axis repaints immediately in this call.
    cx.refresh_windows();
}

fn paint_theme_colors(theme: &mut Theme, mono: &MonoTheme) {
    let colors = &mut theme.colors;
    colors.background = mono.bg;
    colors.foreground = mono.fg;
    colors.border = mono.border;
    colors.muted = mono.bg_subtle;
    colors.muted_foreground = mono.fg_3;
    colors.accent = mono.surface_menu_hover;
    colors.accent_foreground = mono.fg;
    colors.primary = mono.accent_fill;
    colors.primary_foreground = mono.accent_fill_fg;
    colors.primary_hover = mono.accent_fill_hover;
    colors.primary_active = mono.accent_fill_active;
    colors.button_primary = colors.primary;
    colors.button_primary_foreground = colors.primary_foreground;
    colors.button_primary_hover = colors.primary_hover;
    colors.button_primary_active = colors.primary_active;
    colors.secondary = mono.surface_button;
    colors.secondary_foreground = mono.fg;
    colors.secondary_hover = mono.surface_button_hover;
    colors.secondary_active = mono.surface_button_active;
    colors.button = mono.surface_button;
    colors.button_foreground = mono.fg;
    colors.button_hover = mono.surface_button_hover;
    colors.button_secondary = colors.secondary;
    colors.button_secondary_foreground = colors.secondary_foreground;
    colors.button_secondary_hover = colors.secondary_hover;
    colors.button_secondary_active = colors.secondary_active;
    colors.danger = mono.err_fill;
    colors.danger_foreground = mono.err_fill_fg;
    colors.danger_hover = mono.err_fill_hover;
    colors.danger_active = mono.err_fill_active;
    colors.button_danger = colors.danger;
    colors.button_danger_foreground = colors.danger_foreground;
    colors.button_danger_hover = colors.danger_hover;
    colors.button_danger_active = colors.danger_active;
    colors.success = mono.ok_fill;
    colors.success_foreground = mono.ok_fill_fg;
    colors.success_hover = mono.ok_fill_hover;
    colors.success_active = mono.ok_fill_active;
    colors.button_success = colors.success;
    colors.button_success_foreground = colors.success_foreground;
    colors.button_success_hover = colors.success_hover;
    colors.button_success_active = colors.success_active;
    colors.warning = mono.warn_fill;
    colors.warning_foreground = mono.warn_fill_fg;
    colors.warning_hover = mono.warn_fill_hover;
    colors.warning_active = mono.warn_fill_active;
    colors.button_warning = colors.warning;
    colors.button_warning_foreground = colors.warning_foreground;
    colors.button_warning_hover = colors.warning_hover;
    colors.button_warning_active = colors.warning_active;
    colors.info = mono.cue_fill;
    colors.info_foreground = mono.cue_fill_fg;
    colors.info_hover = mono.cue_fill_hover;
    colors.info_active = mono.cue_fill_active;
    colors.button_info = colors.info;
    colors.button_info_foreground = colors.info_foreground;
    colors.button_info_hover = colors.info_hover;
    colors.button_info_active = colors.info_active;
    colors.button_active = mono.surface_button_active;
    colors.overlay = mono.scrim;
    colors.popover = mono.bg_elev;
    colors.popover_foreground = mono.fg;
    colors.tab = mono.bg_chrome;
    colors.tab_foreground = mono.fg_2;
    colors.tab_active = mono.tab_active_bg;
    colors.tab_active_foreground = mono.fg;
    colors.tab_bar = mono.bg_chrome;
    colors.tab_bar_segmented = mono.bg_subtle;
    colors.sidebar = mono.bg_chrome;
    colors.sidebar_accent = mono.accent_soft;
    colors.sidebar_accent_foreground = mono.fg;
    colors.sidebar_border = mono.border;
    colors.sidebar_foreground = mono.fg;
    colors.list = mono.bg;
    colors.list_even = mono.bg_row_alt;
    colors.list_hover = mono.bg_hover;
    colors.list_active = mono.bg_sel;
    colors.list_head = mono.bg_chrome;
    colors.selection = mono.selection_bg;
    colors.ring = mono.focus;
    colors.caret = mono.fg;
    colors.input = mono.input_border;
    colors.link = mono.accent;
    colors.scrollbar = mono.sb_track;
    colors.scrollbar_thumb = mono.sb_thumb;
    colors.scrollbar_thumb_hover = mono.sb_thumb_hover;
    colors.slider_bar = mono.accent;
    colors.slider_thumb = mono.slider_thumb;
    colors.switch = mono.switch_track;
    colors.switch_thumb = mono.accent_fill_fg;
    colors.title_bar = mono.bg_chrome;
    colors.title_bar_border = mono.border;
    colors.window_border = mono.border;
    colors.accordion = mono.bg;
    colors.group_box = mono.bg;
    colors.group_box_foreground = mono.fg;
    colors.description_list_label = mono.bg_chrome;
    colors.description_list_label_foreground = mono.fg_2;
    colors.drag_border = mono.accent;
    colors.drop_target = mono.accent_soft;
    colors.link_hover = mono.accent_fill_hover;
    colors.link_active = mono.accent_fill_active;
    colors.list_active_border = mono.accent;
    colors.list_highlight_foreground = mono.accent;
    colors.progress_bar = mono.accent;
    colors.sidebar_primary = mono.accent_fill;
    colors.sidebar_primary_foreground = mono.accent_fill_fg;
    colors.skeleton = mono.bg_subtle;
    colors.table = mono.bg;
    colors.table_active = mono.bg_sel;
    colors.table_active_border = mono.accent;
    colors.table_even = mono.bg_row_alt;
    colors.table_head = mono.bg_chrome;
    colors.table_head_foreground = mono.fg_2;
    colors.table_foot = mono.bg_chrome;
    colors.table_foot_foreground = mono.fg_2;
    colors.table_hover = mono.bg_hover;
    colors.table_row_border = mono.border;
    colors.status_bar = mono.bg_chrome;
    colors.status_bar_border = mono.border;
    colors.chart_bullish = mono.ok;
    colors.chart_bearish = mono.err;
    colors.chart_grid = mono.border;
    colors.red = mono.err;
    colors.red_light = mono.err_bg;
    colors.green = mono.ok;
    colors.green_light = mono.ok_bg;
    colors.yellow = mono.warn;
    colors.yellow_light = mono.warn_bg;
    colors.magenta = mono.cue;
    colors.magenta_light = mono.cue_bg;
    colors.blue = mono.meter_classic.series[2];
    colors.blue_light = mono.meter_classic.series[2].opacity(0.14);
    colors.cyan = mono.meter_classic.series[4];
    colors.cyan_light = mono.meter_classic.series[4].opacity(0.14);
    colors.chart_1 = mono.meter_mono.series[0];
    colors.chart_2 = mono.meter_mono.series[1];
    colors.chart_3 = mono.meter_mono.series[2];
    colors.chart_4 = mono.meter_mono.series[3];
    colors.chart_5 = mono.meter_mono.series[4];
    theme.transparent = mono.sb_track;
}

/// Whether two HSLA colors match within a small float tolerance.
pub fn hsla_near(left: Hsla, right: Hsla) -> bool {
    const EPS: f32 = 0.000_1;
    (left.h - right.h).abs() < EPS
        && (left.s - right.s).abs() < EPS
        && (left.l - right.l).abs() < EPS
        && (left.a - right.a).abs() < EPS
}

#[cfg(test)]
mod tests {
    //! Pin the Amber Warm-Neutral palette and its GPUI projections.
    use super::*;
    use crate::components::modal_dialog::modal_scrim;
    use gpui_kit::{TestAppContext, px};

    /// Exact palette value, independently projected by GPUI.
    fn palette_color(hex: u32) -> Hsla {
        gpui_kit::rgb(hex).into()
    }

    fn black_alpha(alpha: f32) -> Hsla {
        hsla(0., 0., 0., alpha)
    }

    fn resolve(dark: bool) -> MonoTheme {
        let preference = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        MonoTheme::resolve(ColorThemeId::StudioStone, preference, false)
    }

    #[test]
    fn token_colours_match_studio_stone_in_both_themes() {
        for dark in [false, true] {
            let theme = resolve(dark);
            assert_eq!(theme.color_theme, ColorThemeId::StudioStone);
            let pick = |dark_hex, light_hex| palette_color(if dark { dark_hex } else { light_hex });
            let alpha = |dark_alpha, light_alpha| {
                if dark {
                    black_alpha(dark_alpha)
                } else {
                    palette_color(0x191816).opacity(light_alpha)
                }
            };
            let pairs = [
                ("bg_canvas", theme.bg_canvas, pick(0x0b0b0a, 0xe5e2da)),
                ("card_border", theme.card_border, pick(0x32302c, 0xd5d1c8)),
                ("slider_thumb", theme.slider_thumb, pick(0xf5f3ef, 0xffffff)),
                (
                    "slider_thumb_border",
                    theme.slider_thumb_border,
                    pick(0x3d3a35, 0xb5b1a7),
                ),
                ("input_border", theme.input_border, pick(0x524f49, 0xb5b1a7)),
                ("switch_track", theme.switch_track, pick(0x635f58, 0x8e8a80)),
                (
                    "selection_bg",
                    theme.selection_bg,
                    if dark {
                        rgba_to_hsla(RgbaColor::rgba(240, 126, 80, 0.28))
                    } else {
                        rgba_to_hsla(RgbaColor::rgba(178, 68, 26, 0.22))
                    },
                ),
                (
                    "accent_fill_active",
                    theme.accent_fill_active,
                    pick(0x9a3b17, 0x963915),
                ),
                ("err_fill", theme.err_fill, pick(0xb82929, 0xc42b2b)),
                (
                    "err_fill_hover",
                    theme.err_fill_hover,
                    pick(0xc93333, 0xae2424),
                ),
                (
                    "err_fill_active",
                    theme.err_fill_active,
                    pick(0x9e2222, 0x981e1e),
                ),
                ("err_fill_fg", theme.err_fill_fg, pick(0xffffff, 0xffffff)),
                ("ok_fill", theme.ok_fill, pick(0x15803d, 0x166534)),
                (
                    "ok_fill_hover",
                    theme.ok_fill_hover,
                    pick(0x166534, 0x14532d),
                ),
                (
                    "ok_fill_active",
                    theme.ok_fill_active,
                    pick(0x14532d, 0x0f4022),
                ),
                ("ok_fill_fg", theme.ok_fill_fg, pick(0xffffff, 0xffffff)),
                ("warn_fill", theme.warn_fill, pick(0x9a5b00, 0x8a5000)),
                (
                    "warn_fill_hover",
                    theme.warn_fill_hover,
                    pick(0x854e00, 0x754300),
                ),
                (
                    "warn_fill_active",
                    theme.warn_fill_active,
                    pick(0x6f4100, 0x613700),
                ),
                ("warn_fill_fg", theme.warn_fill_fg, pick(0xffffff, 0xffffff)),
                ("cue_fill", theme.cue_fill, pick(0x6d28d9, 0x6d28d9)),
                (
                    "cue_fill_hover",
                    theme.cue_fill_hover,
                    pick(0x5b21b6, 0x5b21b6),
                ),
                (
                    "cue_fill_active",
                    theme.cue_fill_active,
                    pick(0x4c1d95, 0x4c1d95),
                ),
                ("cue_fill_fg", theme.cue_fill_fg, pick(0xffffff, 0xffffff)),
                (
                    "surface_button_active",
                    theme.surface_button_active,
                    pick(0x3b3834, 0xd5d1c8),
                ),
                ("bg_subtle", theme.bg_subtle, pick(0x22211e, 0xeceae4)),
                ("bg_hover", theme.bg_hover, pick(0x262421, 0xe6e3dc)),
                ("accent_fg", theme.accent_fg, pick(0x151413, 0xffffff)),
                ("warn", theme.warn, pick(0xf5b041, 0x8a5000)),
                ("err", theme.err, pick(0xfca5a5, 0xb42020)),
                (
                    "bg_sel",
                    theme.bg_sel,
                    if dark {
                        rgba_to_hsla(RgbaColor::rgba(240, 126, 80, 0.13))
                    } else {
                        rgba_to_hsla(RgbaColor::rgba(178, 68, 26, 0.13))
                    },
                ),
                (
                    "bg_play",
                    theme.bg_play,
                    if dark {
                        rgba_to_hsla(RgbaColor::rgba(240, 126, 80, 0.07))
                    } else {
                        rgba_to_hsla(RgbaColor::rgba(178, 68, 26, 0.08))
                    },
                ),
                ("bg", theme.bg, pick(0x151413, 0xffffff)),
                ("bg_chrome", theme.bg_chrome, pick(0x1c1b19, 0xf4f2ed)),
                ("bg_elev", theme.bg_elev, pick(0x23221f, 0xffffff)),
                ("fg", theme.fg, pick(0xf5f3ef, 0x191816)),
                ("fg_2", theme.fg_2, pick(0xbdb9b0, 0x4e4c47)),
                ("fg_3", theme.fg_3, pick(0x9a968d, 0x625f58)),
                ("accent", theme.accent, pick(0xf07e50, 0xb2441a)),
                (
                    "tab_active_bg",
                    theme.tab_active_bg,
                    pick(0x282623, 0xffffff),
                ),
                (
                    "tab_active_border",
                    theme.tab_active_border,
                    pick(0x3a3733, 0xd5d1c8),
                ),
                ("tab_hover_bg", theme.tab_hover_bg, pick(0x252320, 0xe6e3dc)),
                ("accent_fill", theme.accent_fill, pick(0xc24d1f, 0xc24d1f)),
                (
                    "accent_fill_hover",
                    theme.accent_fill_hover,
                    pick(0xae441b, 0xac421a),
                ),
                (
                    "accent_fill_fg",
                    theme.accent_fill_fg,
                    pick(0xffffff, 0xffffff),
                ),
                (
                    "brand_tile_bg",
                    theme.brand_tile_bg,
                    pick(0x1c1c20, 0x1c1c20),
                ),
                (
                    "brand_tile_border",
                    theme.brand_tile_border,
                    pick(0x303038, 0x303038),
                ),
                (
                    "brand_tile_hub",
                    theme.brand_tile_hub,
                    pick(0xf07d4f, 0xf07d4f),
                ),
                (
                    "send_disabled_bg",
                    theme.send_disabled_bg,
                    pick(0x312f2b, 0xeceae4),
                ),
                (
                    "send_disabled_fg",
                    theme.send_disabled_fg,
                    pick(0x7d7970, 0x8a867d),
                ),
                (
                    "surface_bubble",
                    theme.surface_bubble,
                    pick(0x21201d, 0xf1efe9),
                ),
                ("surface_code", theme.surface_code, pick(0x100f0e, 0xf6f4f0)),
                (
                    "surface_field",
                    theme.surface_field,
                    pick(0x22211e, 0xffffff),
                ),
                (
                    "surface_inset",
                    theme.surface_inset,
                    pick(0x1c1b19, 0xfaf9f6),
                ),
                (
                    "surface_sidebar",
                    theme.surface_sidebar,
                    pick(0x100f0e, 0xf4f2ed),
                ),
                (
                    "surface_button",
                    theme.surface_button,
                    pick(0x282623, 0xeceae4),
                ),
                (
                    "surface_button_hover",
                    theme.surface_button_hover,
                    pick(0x32302c, 0xe0ddd5),
                ),
                (
                    "surface_menu_hover",
                    theme.surface_menu_hover,
                    pick(0x2d2b27, 0xe9e6df),
                ),
                ("scrim", theme.scrim, alpha(0.52, 0.22)),
                ("modal_scrim", modal_scrim(&theme), alpha(0.52, 0.22)),
                ("scrim_overlay", theme.scrim_overlay, alpha(0.42, 0.34)),
                (
                    "viewer_backdrop",
                    theme.viewer_backdrop,
                    palette_color(0x08090c),
                ),
                (
                    "viewer_surface",
                    theme.viewer_surface,
                    palette_color(0x121216),
                ),
                (
                    "viewer_control_hover",
                    theme.viewer_control_hover,
                    palette_color(0x262730),
                ),
                (
                    "viewer_control_active",
                    theme.viewer_control_active,
                    palette_color(0x343542),
                ),
                ("viewer_fg", theme.viewer_fg, palette_color(0xf5f5f7)),
                (
                    "viewer_shadow",
                    theme.viewer_shadow,
                    gpui_kit::component::black(),
                ),
            ];
            for (name, actual, expected) in pairs {
                assert!(
                    hsla_near(actual, expected),
                    "{name} (dark={dark}): {actual:?} != expected {expected:?}"
                );
            }
            // The material, rim, focus-halo and divider tokens project one-to-one.
            let preference = if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            let tokens = ThemeTokens::for_theme(ColorThemeId::StudioStone, preference, false);
            for (name, actual, token) in [
                ("ring_rim", theme.ring_rim, tokens.ring_rim),
                ("ring_rim_elev", theme.ring_rim_elev, tokens.ring_rim_elev),
                ("focus_halo", theme.focus_halo, tokens.focus_halo),
                (
                    "shadow_contact",
                    theme.shadow_contact,
                    tokens.shadow_contact,
                ),
                (
                    "shadow_ambient_sm",
                    theme.shadow_ambient_sm,
                    tokens.shadow_ambient_sm,
                ),
                (
                    "shadow_ambient_md",
                    theme.shadow_ambient_md,
                    tokens.shadow_ambient_md,
                ),
                (
                    "shadow_ambient_lg",
                    theme.shadow_ambient_lg,
                    tokens.shadow_ambient_lg,
                ),
                (
                    "divider_subtle",
                    theme.divider_subtle,
                    tokens.divider_subtle,
                ),
            ] {
                assert!(
                    hsla_near(actual, rgba_to_hsla(token)),
                    "{name} (dark={dark}): {actual:?} != expected {:?}",
                    rgba_to_hsla(token)
                );
            }
        }
    }

    #[gpui_kit::test]
    fn gpui_theme_colours_match_semantic_tokens(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            for color_theme in ColorThemeId::ALL {
                for preference in [ThemePreference::Light, ThemePreference::Dark] {
                    apply_theme_to_gpui(color_theme, preference, Locale::EnUs, false, UiFontSize::Default, cx);
                    let mono = MonoTheme::resolve(color_theme, preference, false);
                    assert_eq!(mono.color_theme, color_theme);
                    let colors = &cx.theme().colors;
                    for (name, actual, expected) in [
                        ("background", colors.background, mono.bg),
                        ("accordion", colors.accordion, mono.bg),
                        ("group_box", colors.group_box, mono.bg),
                        ("danger", colors.danger, mono.err_fill),
                        (
                            "danger_foreground",
                            colors.danger_foreground,
                            mono.err_fill_fg,
                        ),
                        ("button_danger", colors.button_danger, colors.danger),
                        (
                            "button_danger_foreground",
                            colors.button_danger_foreground,
                            colors.danger_foreground,
                        ),
                        (
                            "button_danger_hover",
                            colors.button_danger_hover,
                            colors.danger_hover,
                        ),
                        (
                            "button_danger_active",
                            colors.button_danger_active,
                            colors.danger_active,
                        ),
                        ("success", colors.success, mono.ok_fill),
                        (
                            "success_foreground",
                            colors.success_foreground,
                            mono.ok_fill_fg,
                        ),
                        ("button_success", colors.button_success, colors.success),
                        (
                            "button_success_foreground",
                            colors.button_success_foreground,
                            colors.success_foreground,
                        ),
                        (
                            "button_success_hover",
                            colors.button_success_hover,
                            colors.success_hover,
                        ),
                        (
                            "button_success_active",
                            colors.button_success_active,
                            colors.success_active,
                        ),
                        ("warning", colors.warning, mono.warn_fill),
                        (
                            "warning_foreground",
                            colors.warning_foreground,
                            mono.warn_fill_fg,
                        ),
                        ("button_warning", colors.button_warning, colors.warning),
                        (
                            "button_warning_foreground",
                            colors.button_warning_foreground,
                            colors.warning_foreground,
                        ),
                        (
                            "button_warning_hover",
                            colors.button_warning_hover,
                            colors.warning_hover,
                        ),
                        (
                            "button_warning_active",
                            colors.button_warning_active,
                            colors.warning_active,
                        ),
                        ("info", colors.info, mono.cue_fill),
                        ("info_foreground", colors.info_foreground, mono.cue_fill_fg),
                        ("button_info", colors.button_info, colors.info),
                        (
                            "button_info_foreground",
                            colors.button_info_foreground,
                            colors.info_foreground,
                        ),
                        (
                            "button_info_hover",
                            colors.button_info_hover,
                            colors.info_hover,
                        ),
                        (
                            "button_info_active",
                            colors.button_info_active,
                            colors.info_active,
                        ),
                        ("accent", colors.accent, mono.surface_menu_hover),
                        ("selection", colors.selection, mono.selection_bg),
                        (
                            "button_active",
                            colors.button_active,
                            mono.surface_button_active,
                        ),
                        (
                            "secondary_active",
                            colors.secondary_active,
                            mono.surface_button_active,
                        ),
                        (
                            "table_head_foreground",
                            colors.table_head_foreground,
                            mono.fg_2,
                        ),
                        (
                            "table_foot_foreground",
                            colors.table_foot_foreground,
                            mono.fg_2,
                        ),
                        ("progress_bar", colors.progress_bar, mono.accent),
                        ("drag_border", colors.drag_border, mono.accent),
                        ("link_hover", colors.link_hover, mono.accent_fill_hover),
                        ("link_active", colors.link_active, mono.accent_fill_active),
                        ("primary", colors.primary, mono.accent_fill),
                        (
                            "primary_foreground",
                            colors.primary_foreground,
                            mono.accent_fill_fg,
                        ),
                        ("button_primary", colors.button_primary, colors.primary),
                        (
                            "button_primary_foreground",
                            colors.button_primary_foreground,
                            colors.primary_foreground,
                        ),
                        (
                            "button_primary_hover",
                            colors.button_primary_hover,
                            colors.primary_hover,
                        ),
                        (
                            "button_primary_active",
                            colors.button_primary_active,
                            colors.primary_active,
                        ),
                        ("tab", colors.tab, mono.bg_chrome),
                        ("tab_active", colors.tab_active, mono.tab_active_bg),
                        ("tab_bar", colors.tab_bar, mono.bg_chrome),
                        ("slider_bar", colors.slider_bar, mono.accent),
                        ("slider_thumb", colors.slider_thumb, mono.slider_thumb),
                        ("ring", colors.ring, mono.focus),
                        ("link", colors.link, mono.accent),
                        ("input", colors.input, mono.input_border),
                        ("border", colors.border, mono.border),
                        (
                            "primary_hover",
                            colors.primary_hover,
                            mono.accent_fill_hover,
                        ),
                        (
                            "primary_active",
                            colors.primary_active,
                            mono.accent_fill_active,
                        ),
                        ("danger_hover", colors.danger_hover, mono.err_fill_hover),
                        ("danger_active", colors.danger_active, mono.err_fill_active),
                        ("success_hover", colors.success_hover, mono.ok_fill_hover),
                        ("success_active", colors.success_active, mono.ok_fill_active),
                        ("warning_hover", colors.warning_hover, mono.warn_fill_hover),
                        (
                            "warning_active",
                            colors.warning_active,
                            mono.warn_fill_active,
                        ),
                        ("info_hover", colors.info_hover, mono.cue_fill_hover),
                        ("info_active", colors.info_active, mono.cue_fill_active),
                        ("overlay", colors.overlay, mono.scrim),
                        ("secondary", colors.secondary, mono.surface_button),
                        (
                            "secondary_hover",
                            colors.secondary_hover,
                            mono.surface_button_hover,
                        ),
                        ("button", colors.button, mono.surface_button),
                        (
                            "button_hover",
                            colors.button_hover,
                            mono.surface_button_hover,
                        ),
                        ("switch", colors.switch, mono.switch_track),
                        ("switch_thumb", colors.switch_thumb, mono.accent_fill_fg),
                    ] {
                        assert!(
                            hsla_near(actual, expected),
                            "{color_theme}/{preference:?}: {name}: {actual:?} != expected {expected:?}"
                        );
                    }
                    assert!(!cx.theme().focus_ring);
                    assert!(hsla_near(cx.theme().transparent, mono.sb_track));
                    assert!(hsla_near(
                        cx.theme()
                            .highlight_theme
                            .style
                            .editor_background
                            .expect("editor background"),
                        mono.surface_code,
                    ));
                    assert_eq!(
                        cx.theme().font_size,
                        px(UiFontSize::Default.rem_size_px())
                    );
                    assert_eq!(
                        cx.theme().mono_font_size,
                        px(rv_core::FONT_SIZE_MD * UiFontSize::Default.scale())
                    );
                    assert_eq!(cx.theme().radius, px(8.));
                    assert_eq!(cx.theme().radius_lg, px(12.));
                }
            }
        });
    }

    #[test]
    fn all_140_gpui_theme_colors_replace_the_sentinel() {
        let sentinel =
            serde_json::to_value(hsla(0.83, 0.99, 0.51, 0.77)).expect("sentinel serializes");
        for dark in [false, true] {
            let mut theme = Theme::default();
            let mut colors = serde_json::to_value(theme.colors).expect("theme colors serialize");
            let fields = colors.as_object_mut().expect("theme colors are an object");
            assert_eq!(fields.len(), 140, "review new upstream theme fields");
            for value in fields.values_mut() {
                *value = sentinel.clone();
            }
            theme.colors = serde_json::from_value(colors).expect("sentinel colors deserialize");
            paint_theme_colors(&mut theme, &resolve(dark));
            let colors = serde_json::to_value(theme.colors).expect("painted colors serialize");
            let unmapped: Vec<_> = colors
                .as_object()
                .expect("theme colors are an object")
                .iter()
                .filter(|(_, value)| **value == sentinel)
                .map(|(name, _)| name.as_str())
                .collect();
            assert!(
                unmapped.is_empty(),
                "dark={dark}: unmapped colors: {unmapped:?}"
            );
        }
    }

    #[test]
    fn spectrogram_overlay_palette_projects_dark_and_light_plot_tokens() {
        for color_theme in ColorThemeId::ALL {
            for dark in [false, true] {
                let preference = if dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                };
                let theme = MonoTheme::resolve(color_theme, preference, false);
                let tokens = if dark {
                    ThemeTokens::dark(color_theme)
                } else {
                    ThemeTokens::light(color_theme)
                };
                for light_plot in [false, true] {
                    let expected = tokens.spectrogram_overlay(light_plot);
                    let palette = theme.spectrogram_overlay(light_plot);
                    for (name, actual, token) in [
                        ("bg", palette.bg, expected.bg),
                        ("plot_border", palette.plot_border, expected.plot_border),
                        ("grid", palette.grid, expected.grid),
                        ("cutoff_guide", palette.cutoff_guide, expected.cutoff_guide),
                        (
                            "nyquist_guide",
                            palette.nyquist_guide,
                            expected.nyquist_guide,
                        ),
                        ("axis_label", palette.axis_label, expected.axis_label),
                        ("crosshair", palette.crosshair, expected.crosshair),
                        ("playhead", palette.playhead, expected.playhead),
                        ("wipe_line", palette.wipe_line, expected.wipe_line),
                        (
                            "wipe_handle_bg",
                            palette.wipe_handle_bg,
                            expected.wipe_handle_bg,
                        ),
                        (
                            "wipe_handle_fg",
                            palette.wipe_handle_fg,
                            expected.wipe_handle_fg,
                        ),
                        ("badge_bg", palette.badge_bg, expected.badge_bg),
                        ("badge_fg", palette.badge_fg, expected.badge_fg),
                    ] {
                        assert_eq!(
                            actual,
                            rgba_to_hsla(token),
                            "{color_theme}: {name} (dark={dark}, light_plot={light_plot})"
                        );
                    }
                }
                // A light plot needs ink-dark overlays; a dark plot needs light ones.
                assert_ne!(
                    theme.spectrogram_overlay(true).crosshair,
                    theme.spectrogram_overlay(false).crosshair
                );
            }
        }
        assert_ne!(
            MonoTheme::resolve(ColorThemeId::GraphiteCobalt, ThemePreference::Dark, false)
                .spectrogram_overlay(false)
                .playhead,
            MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, false)
                .spectrogram_overlay(false)
                .playhead
        );
    }

    #[test]
    fn metrics_resolve_design_pixels_at_the_default_rem() {
        let rem = px(rv_core::REM_BASE_PX);
        assert_eq!(
            metrics::FONT_SIZE_MD,
            gpui_kit::rems(rv_core::FONT_SIZE_MD / rv_core::REM_BASE_PX)
        );
        assert_eq!(
            metrics::px_at(metrics::FONT_SIZE_MD, rem),
            px(rv_core::FONT_SIZE_MD)
        );
        assert_eq!(
            metrics::px_at(metrics::FONT_SIZE_READING, rem),
            px(rv_core::FONT_SIZE_READING)
        );
        assert_eq!(
            metrics::px_at(metrics::SPACE_12, rem),
            px(rv_core::SPACE_12)
        );
        assert_eq!(
            metrics::px_at(metrics::CONTROL_H_MD, rem),
            px(rv_core::CONTROL_H_MD)
        );
        assert_eq!(
            metrics::px_at(metrics::ICON_SIZE_SM, rem),
            px(rv_core::ICON_SIZE_SM)
        );
        assert_eq!(
            metrics::px_at(metrics::LINE_HEIGHT_READING, rem),
            px(rv_core::LINE_HEIGHT_READING)
        );
        assert_eq!(metrics::RADIUS_MD, px(rv_core::RADIUS_MD));
        assert_eq!(metrics::RADIUS_2XL, px(rv_core::RADIUS_2XL));
        assert_eq!(metrics::MOTION_SLIDE_SM, px(rv_core::MOTION_SLIDE_SM_PX));
        assert_eq!(metrics::MOTION_SLIDE_MD, px(rv_core::MOTION_SLIDE_MD_PX));
    }

    #[gpui_kit::test]
    fn ui_font_size_scales_button_and_popup_menu_on_one_axis(cx: &mut TestAppContext) {
        use crate::components::{MonoButton, MonoButtonSize};
        use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
        use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
        use gpui_kit::{
            AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
            ParentElement as _, Render, Styled as _, Subscription, div, size,
        };

        cx.update(|cx| {
            gpui_kit::init(cx);
            for step in UiFontSize::ALL {
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Light,
                    Locale::EnUs,
                    false,
                    step,
                    cx,
                );
                assert_eq!(cx.theme().font_size, px(step.rem_size_px()));
                assert_eq!(
                    cx.theme().mono_font_size,
                    px(rv_core::FONT_SIZE_MD * step.scale())
                );
            }
        });

        struct ZoomHarness {
            theme: MonoTheme,
            menu: Entity<PopupMenu>,
            _sub: Subscription,
        }

        impl Render for ZoomHarness {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                cx: &mut Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                div()
                    .id("zoom-harness")
                    .size_full()
                    .p_4()
                    .child(
                        MonoButton::new("zoom-btn", "Zoom")
                            .size(MonoButtonSize::Sm)
                            .build(&self.theme, cx),
                    )
                    .child(self.menu.clone())
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Light, false);
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(420.), px(280.))),
            |window, cx| {
                let menu = PopupMenu::build(window, cx, |menu, _, _| {
                    menu.item(PopupMenuItem::new("Zoom row"))
                });
                menu.focus_handle(cx).focus(window, cx);
                cx.new(|cx| {
                    let sub = cx.subscribe(
                        &menu,
                        |_: &mut ZoomHarness, _, _: &gpui_kit::DismissEvent, _| {},
                    );
                    ZoomHarness {
                        theme,
                        menu,
                        _sub: sub,
                    }
                })
            },
        );

        // Upstream `PopupMenu` item rows are `rems(1.625)` on the same axis as our tokens.
        const POPUP_ROW_H: gpui_kit::Rems = gpui_kit::rems(1.625);
        for step in [
            UiFontSize::Compact,
            UiFontSize::Default,
            UiFontSize::ExtraLarge,
        ] {
            cx.update(|cx| {
                apply_theme_to_gpui(
                    ColorThemeId::StudioStone,
                    ThemePreference::Light,
                    Locale::EnUs,
                    false,
                    step,
                    cx,
                );
            });
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let rem = px(step.rem_size_px());
                assert_eq!(window.rem_size(), rem, "{step:?} root rem");
                let button = window.find("zoom-btn").bounds().size.height;
                let expected_button = metrics::CONTROL_H_MD.to_pixels(rem);
                assert!(
                    (button - expected_button).abs() < px(1.),
                    "{step:?} MonoButton {button:?} != CONTROL_H_MD {expected_button:?}"
                );
                let row = window
                    .find_all_by_role(gpui_kit::Role::MenuItem)
                    .into_iter()
                    .next()
                    .expect("popup menu row")
                    .bounds()
                    .size
                    .height;
                let expected_row = POPUP_ROW_H.to_pixels(rem);
                assert!(
                    (row - expected_row).abs() < px(1.),
                    "{step:?} PopupMenu row {row:?} != {expected_row:?}"
                );
            })
            .expect("measure zoom axis");
        }
    }
}
