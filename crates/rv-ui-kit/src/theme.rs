//! Archival matte design-token palettes, rem-scaled metrics, font resolution, and
//! [`ShellTheme`] GPUI global state (zero `gpui-component` dependency).
//!
//! Token values come from [`rv_core::ThemeTokens`] and the `rv_core` size scales so
//! light, dark, and system appearance share one semantic palette, and every size,
//! spacing and type size resolves through [`metrics`]. This module is the only place
//! allowed to build colours from raw channels (guardrail Rule 9).

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use gpui_kit::base::text::TextViewStyle;
use gpui_kit::base::{
    ColorTokens, LayoutDirection, ResizableTheme, Root, RootPlugin, ScrollbarMode, ScrollbarMotion,
    ScrollbarStyles, ScrollbarTheme, Theme as BaseTheme, ThemeAppearance, TooltipDefaults,
    TooltipOverlay, TooltipRequest, TooltipTransition,
};
use gpui_kit::{
    AnimationExt as _, AnyElement, AnyView, App, AppContext as _, Context, Div, ElementId, Entity,
    FontFeatures, Global, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, SharedString, Stateful, Styled as _, Subscription, TextAlign, WeakEntity, Window,
    WindowId, div, hsla, px,
};
use rv_core::{
    ColorThemeId, Locale, MeterPaletteChoice, MeterPaletteTokens, RgbaColor,
    SpectrogramOverlayTokens, SupportedPlatform, ThemePreference, ThemeTokens, UiFontSize,
    current_platform,
};
use rv_i18n::is_rtl_locale;

/// Design-token metrics. Scalable type, line-height, spacing, control-height and icon
/// steps are [`gpui_kit::Rems`] (`value / rv_core::REM_BASE_PX`), so at
/// [`UiFontSize::Default`] (`16px`) each one resolves 1:1 to its design pixel and scales
/// with `window.rem_size()`. Radius and motion travel stay physical [`gpui_kit::Pixels`].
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
    );

    /// `12×12px` (`0.75rem`) extra-small `1:1` vector icon step.
    pub const ICON_SIZE_XS: Rems = rems(12.0 / rv_core::REM_BASE_PX);
    /// `14×14px` (`0.875rem`) small `1:1` vector icon step.
    pub const ICON_SIZE_SM: Rems = rems(14.0 / rv_core::REM_BASE_PX);
    /// `16×16px` (`1.0rem`) medium `1:1` vector icon step.
    pub const ICON_SIZE_MD: Rems = rems(16.0 / rv_core::REM_BASE_PX);
    /// `20×20px` (`1.25rem`) large `1:1` vector icon step.
    pub const ICON_SIZE_LG: Rems = rems(20.0 / rv_core::REM_BASE_PX);
    /// `24×24px` (`1.5rem`) extra-large `1:1` vector icon step.
    pub const ICON_SIZE_XL: Rems = rems(24.0 / rv_core::REM_BASE_PX);

    /// `ControlSize::Compact` height (`24px` at `16px` rem; Sketch Page 02·01).
    pub const BUTTON_H_XS: Rems = rems(24.0 / rv_core::REM_BASE_PX);
    /// `ControlSize::Default` height (`28px` at `16px` rem; Sketch canonical form height).
    pub const BUTTON_H_SM: Rems = rems(28.0 / rv_core::REM_BASE_PX);
    /// `ControlSize::Large` height (`32px` at `16px` rem).
    pub const BUTTON_H_MD: Rems = rems(32.0 / rv_core::REM_BASE_PX);

    /// `MonoAppMenuBar` height (`28px` at `16px` rem).
    pub const MENU_BAR_H: Rems = rems(28.0 / rv_core::REM_BASE_PX);
    /// `MonoMenu` / `MonoMenuRow` row height (`28px` at `16px` rem).
    pub const MENU_ROW_H: Rems = rems(28.0 / rv_core::REM_BASE_PX);
    /// Compact single-line `FieldRow` height (`36px` at `16px` rem).
    pub const FIELD_ROW_H: Rems = rems(36.0 / rv_core::REM_BASE_PX);
    /// Standard Settings `FieldRow` height (`42px` at `16px` rem; Sketch Page 05).
    pub const FIELD_ROW_STANDARD_H: Rems = rems(42.0 / rv_core::REM_BASE_PX);
    /// `StepperControl` `24×24px` +/- button size (`1.5rem`).
    pub const STEPPER_BTN_SIZE: Rems = rems(24.0 / rv_core::REM_BASE_PX);
    /// Vertical `NavTabs` row height (`28px` at `16px` rem).
    pub const NAV_ROW_H: Rems = rems(28.0 / rv_core::REM_BASE_PX);
    /// Vertical `NavTabs` label font size (`12.5px` at `16px` rem).
    pub const NAV_FONT_SIZE: Rems = rems(12.5 / rv_core::REM_BASE_PX);
    /// Vertical `NavTabs` active vermilion indicator height (`14px` at `16px` rem).
    pub const NAV_INDICATOR_H: Rems = rems(14.0 / rv_core::REM_BASE_PX);
    /// `ChatComposerBar` circular action button size (`28×28px` at `16px` rem).
    pub const COMPOSER_ACTION_SIZE: Rems = rems(28.0 / rv_core::REM_BASE_PX);
    /// `ChatComposerBar` bottom-left `+` button size (`28×28px` at `16px` rem).
    pub const COMPOSER_ATTACH_SIZE: Rems = CONTROL_H_MD;

    pixel_tokens!(
        RADIUS_2XS,
        RADIUS_XS,
        RADIUS_KEYCAP,
        RADIUS_SM,
        RADIUS_CONTROL,
        RADIUS_MD,
        RADIUS_CARD,
        RADIUS_LG,
        RADIUS_XL,
        RADIUS_BENTO,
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

    /// Reads the active `1rem` base size from [`super::ShellTheme`]
    /// (falling back to `rv_core::REM_BASE_PX` when `ShellTheme` is not installed).
    pub fn app_rem_size(cx: &gpui_kit::App) -> Pixels {
        cx.try_global::<super::ShellTheme>()
            .map_or(px(rv_core::REM_BASE_PX), |shell| shell.font_size)
    }
}

/// Platform-native scrollbar visibility policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollbarVisibilityMode {
    /// macOS auto-fading overlay scrollbar (`ScrollbarMode::Scrolling`).
    AutoFadeOverlay,
    /// Windows / Linux hover-expanding scrollbar (`ScrollbarMode::Hover`).
    HoverExpand,
}

impl ScrollbarVisibilityMode {
    /// Selects the native scrollbar visibility policy for `platform`.
    pub const fn for_platform(platform: SupportedPlatform) -> Self {
        match platform {
            SupportedPlatform::Darwin => Self::AutoFadeOverlay,
            SupportedPlatform::Win32 | SupportedPlatform::Linux => Self::HoverExpand,
        }
    }

    /// Selects the native scrollbar visibility policy for the running OS.
    pub fn current() -> Self {
        Self::for_platform(current_platform())
    }

    /// Maps this visibility policy onto [`gpui_kit::base::ScrollbarMode`].
    pub const fn to_base_mode(self) -> ScrollbarMode {
        match self {
            Self::AutoFadeOverlay => ScrollbarMode::Scrolling,
            Self::HoverExpand => ScrollbarMode::Hover,
        }
    }
}

macro_rules! define_hsla_struct {
    (
        $(#[$smeta:meta])*
        pub struct $name:ident ($fn_vis:vis fn from_tokens($tok_ident:ident : $tok_ty:ty $(, $arg:ident : $arg_ty:ty)*)) {
            $(
                $(#[$fmeta:meta])*
                $field:ident
            ),* $(,)?
            $(
                ; extra {
                    $(
                        $(#[$emeta:meta])*
                        $efield:ident : $ety:ty = $eexpr:expr
                    ),* $(,)?
                }
            )?
        }
    ) => {
        $(#[$smeta])*
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct $name {
            $( $(#[$fmeta])* pub $field: Hsla, )*
            $( $( $(#[$emeta])* pub $efield: $ety, )* )?
        }

        impl $name {
            /// Map every semantic colour token into HSLA.
            $fn_vis fn from_tokens($tok_ident: $tok_ty $(, $arg: $arg_ty)*) -> Self {
                Self {
                    $( $field: rgba_to_hsla($tok_ident.$field), )*
                    $( $( $efield: $eexpr, )* )?
                }
            }
        }
    };
}

define_hsla_struct! {
    /// Meter, spectrum, and oscilloscope palette in GPUI HSLA.
    pub struct MeterPalette(fn from_tokens(tokens: MeterPaletteTokens)) {
        bg,
        track,
        grid,
        axis,
        label,
        level_low,
        level_mid,
        level_warn,
        level_clip,
        rms_marker,
        peak_cap;
        extra {
            series: [Hsla; 6] = tokens.series.map(rgba_to_hsla),
        }
    }
}

define_hsla_struct! {
    /// Spectrogram axis, guide, crosshair, playhead, and wipe-handle palette in GPUI HSLA.
    pub struct SpectrogramOverlayPalette(fn from_tokens(tokens: SpectrogramOverlayTokens)) {
        bg,
        plot_border,
        grid,
        cutoff_guide,
        nyquist_guide,
        axis_label,
        crosshair,
        playhead,
        wipe_line,
        wipe_handle_bg,
        wipe_handle_fg,
        badge_bg,
        badge_fg,
    }
}

define_hsla_struct! {
    /// One resolved built-in archival matte color theme.
    pub struct MonoTheme(pub fn from_tokens(tokens: ThemeTokens, is_dark: bool)) {
        bg_canvas,
        bg,
        bg_chrome,
        bg_elev,
        bg_subtle,
        bg_hover,
        bg_row_alt,
        bg_sel,
        bg_play,
        tab_active_bg,
        tab_active_border,
        tab_hover_bg,
        border,
        card_border,
        border_strong,
        slider_thumb,
        slider_thumb_border,
        input_border,
        switch_track,
        selection_bg,
        fg,
        fg_2,
        fg_3,
        accent,
        accent_soft,
        accent_fg,
        accent_fill,
        accent_fill_hover,
        accent_fill_active,
        accent_fill_fg,
        ok,
        ok_bg,
        warn,
        warn_bg,
        err,
        err_bg,
        err_fg,
        cue,
        cue_bg,
        err_fill,
        err_fill_hover,
        err_fill_active,
        err_fill_fg,
        ok_fill,
        ok_fill_hover,
        ok_fill_active,
        ok_fill_fg,
        warn_fill,
        warn_fill_hover,
        warn_fill_active,
        warn_fill_fg,
        cue_fill,
        cue_fill_hover,
        cue_fill_active,
        cue_fill_fg,
        focus,
        sb_thumb,
        sb_thumb_hover,
        sb_thumb_active,
        sb_track,
        send_disabled_bg,
        send_disabled_fg,
        surface_bubble,
        surface_code,
        surface_field,
        surface_inset,
        surface_card_subtle,
        surface_sidebar,
        surface_button,
        surface_button_hover,
        surface_button_active,
        surface_menu_hover,
        scrim,
        scrim_overlay,
        ring_rim,
        ring_rim_elev,
        focus_halo,
        shadow_contact,
        shadow_ambient_sm,
        shadow_ambient_md,
        shadow_ambient_lg,
        divider_subtle,
        brand_tile_bg,
        brand_tile_border,
        brand_tile_hub,
        viewer_backdrop,
        viewer_surface,
        viewer_control_hover,
        viewer_control_active,
        viewer_fg,
        viewer_shadow;
        extra {
            color_theme: ColorThemeId = tokens.color_theme,
            meter_mono: MeterPalette = MeterPalette::from_tokens(tokens.meter_mono),
            meter_classic: MeterPalette = MeterPalette::from_tokens(tokens.meter_classic),
            meter_dark_scope: MeterPalette = MeterPalette::from_tokens(tokens.meter_dark_scope),
            is_dark: bool = is_dark,
        }
    }
}

impl MonoTheme {
    /// Build the palette for `color_theme` and `preference`, honoring the OS appearance when system.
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

    /// The palette chosen by a real-time analyzer's own configuration.
    pub fn meter_palette(&self, choice: MeterPaletteChoice) -> MeterPalette {
        match choice {
            MeterPaletteChoice::Monochrome => self.meter_mono,
            MeterPaletteChoice::Classic => self.meter_classic,
            MeterPaletteChoice::DarkScope => self.meter_dark_scope,
        }
    }

    /// Overlay palette for spectrogram axes, guides, crosshairs, playhead, and wipe handles.
    pub fn spectrogram_overlay(&self, light_plot: bool) -> SpectrogramOverlayPalette {
        let tokens = if self.is_dark {
            ThemeTokens::dark(self.color_theme)
        } else {
            ThemeTokens::light(self.color_theme)
        };
        SpectrogramOverlayPalette::from_tokens(tokens.spectrogram_overlay(light_plot))
    }
}

/// Application-wide GPUI theme, rem scale, font families, and scrollbar policy.
///
/// Dereferences directly to [`MonoTheme`] so downstream components and plugins can pass
/// `ShellTheme::global(cx)` anywhere `&MonoTheme` is expected without `gpui-component`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellTheme {
    pub theme: MonoTheme,
    pub color_theme: ColorThemeId,
    pub preference: ThemePreference,
    pub locale: Locale,
    pub ui_font_size: UiFontSize,
    pub font_size: Pixels,
    pub mono_font_size: Pixels,
    pub font_family: SharedString,
    pub mono_font_family: SharedString,
    pub scrollbar_visibility: ScrollbarVisibilityMode,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

impl Global for ShellTheme {}

impl Deref for ShellTheme {
    type Target = MonoTheme;

    fn deref(&self) -> &Self::Target {
        &self.theme
    }
}

impl Default for ShellTheme {
    fn default() -> Self {
        let color_theme = ColorThemeId::default();
        let preference = ThemePreference::Dark;
        let theme = MonoTheme::resolve(color_theme, preference, true);
        let ui_font_size = UiFontSize::Default;
        Self {
            theme,
            color_theme,
            preference,
            locale: Locale::EnUs,
            ui_font_size,
            font_size: px(ui_font_size.rem_size_px()),
            mono_font_size: px(rv_core::FONT_SIZE_MD * ui_font_size.scale()),
            font_family: SharedString::from(".SystemUIFont"),
            mono_font_family: SharedString::from(".SystemUIFont"),
            scrollbar_visibility: ScrollbarVisibilityMode::current(),
            radius: metrics::RADIUS_MD,
            radius_lg: metrics::RADIUS_LG,
        }
    }
}

impl ShellTheme {
    /// Returns the active [`ShellTheme`] installed in `cx`, or a static archival default.
    pub fn global(cx: &App) -> &Self {
        static FALLBACK: OnceLock<ShellTheme> = OnceLock::new();
        cx.try_global::<Self>()
            .unwrap_or_else(|| FALLBACK.get_or_init(Self::default))
    }
}

/// Extension trait for reading [`ShellTheme`] directly from [`App`].
pub trait ActiveShellTheme {
    fn shell_theme(&self) -> &ShellTheme;
}

impl ActiveShellTheme for App {
    fn shell_theme(&self) -> &ShellTheme {
        ShellTheme::global(self)
    }
}

/// Cached list of installed system font family names so theme changes do not re-enumerate OS fonts.
struct InstalledFontsCache(Arc<[String]>);

impl Global for InstalledFontsCache {}

fn installed_font_names(cx: &App) -> Arc<[String]> {
    if let Some(cached) = cx.try_global::<InstalledFontsCache>() {
        return Arc::clone(&cached.0);
    }
    Arc::from(cx.text_system().all_font_names())
}

/// Safely picks the first installed font family in `candidates` (matched case-insensitively
/// against `installed_names`), returning `fallback` when none are installed so GPUI never panics.
pub fn pick_installed_font_name(
    installed_names: &[String],
    candidates: &[&str],
    fallback: &'static str,
) -> SharedString {
    for candidate in candidates {
        if *candidate == ".SystemUIFont" {
            return SharedString::from(".SystemUIFont");
        }
        if let Some(found) = installed_names
            .iter()
            .find(|installed| installed.eq_ignore_ascii_case(candidate))
        {
            return SharedString::from(found.clone());
        }
    }
    SharedString::from(fallback)
}

/// Safely resolves the first installed font family in `candidates` via `cx.text_system().all_font_names()`.
pub fn resolve_installed_font_family(
    candidates: &[&str],
    fallback: &'static str,
    cx: &App,
) -> SharedString {
    let installed = installed_font_names(cx);
    pick_installed_font_name(&installed, candidates, fallback)
}

/// Resolves the UI / CJK sans-serif font family for `locale` and `platform`, verified against
/// installed system fonts before falling back to `".SystemUIFont"`.
pub fn resolve_ui_font_family(
    locale: Locale,
    platform: SupportedPlatform,
    cx: &App,
) -> SharedString {
    let candidates: &[&str] = match platform {
        SupportedPlatform::Darwin => &[".SystemUIFont"],
        SupportedPlatform::Win32 => match locale {
            Locale::ZhHans => &["Microsoft YaHei UI", "Segoe UI"],
            Locale::Ja => &["Yu Gothic UI", "Meiryo UI", "Segoe UI"],
            Locale::Ko => &["Malgun Gothic", "Segoe UI"],
            _ => &["Segoe UI"],
        },
        SupportedPlatform::Linux => match locale {
            Locale::ZhHans => &[
                "Noto Sans CJK SC",
                "Source Han Sans SC",
                "Inter",
                "Noto Sans",
                "DejaVu Sans",
            ],
            Locale::Ja => &[
                "Noto Sans CJK JP",
                "Source Han Sans JP",
                "Inter",
                "Noto Sans",
                "DejaVu Sans",
            ],
            Locale::Ko => &[
                "Noto Sans CJK KR",
                "Source Han Sans KR",
                "Inter",
                "Noto Sans",
                "DejaVu Sans",
            ],
            _ => &["Inter", "Noto Sans", "Ubuntu", "Cantarell", "DejaVu Sans"],
        },
    };
    resolve_installed_font_family(candidates, ".SystemUIFont", cx)
}

/// Resolves the platform monospace font family, verified against `cx.text_system().all_font_names()`.
pub fn resolve_mono_font_family(platform: SupportedPlatform, cx: &App) -> SharedString {
    let candidates: &[&str] = match platform {
        SupportedPlatform::Darwin => &["SF Mono", "Menlo", "Monaco"],
        SupportedPlatform::Win32 => &["Cascadia Mono", "Consolas", "Courier New"],
        SupportedPlatform::Linux => &[
            "JetBrains Mono",
            "Noto Sans Mono",
            "Ubuntu Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
        ],
    };
    resolve_installed_font_family(candidates, ".SystemUIFont", cx)
}

/// Active UI sans-serif family already verified against installed OS fonts.
pub fn ui_font_family(cx: &App) -> SharedString {
    ShellTheme::global(cx).font_family.clone()
}

/// Active monospace family already verified against installed OS fonts.
pub fn mono_font_family(cx: &App) -> SharedString {
    ShellTheme::global(cx).mono_font_family.clone()
}

/// Convert an 8-bit RGBA token into GPUI's HSLA. Alpha is preserved.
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
    static TNUM: OnceLock<FontFeatures> = OnceLock::new();
    TNUM.get_or_init(|| {
        #[cfg(feature = "gpui-fast")]
        {
            FontFeatures::new([(gpui_kit::FontFeatureTag::expect_valid(*b"tnum"), 1)])
        }
        #[cfg(not(feature = "gpui-fast"))]
        {
            FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)]))
        }
    })
    .clone()
}

/// Builds a [`TextViewStyle`] for rich Markdown text from `mono`.
pub fn markdown_text_style(mono: &MonoTheme) -> TextViewStyle {
    let base = BaseTheme::default();
    TextViewStyle::from_theme(&base)
        .with_foreground(mono.fg)
        .with_muted_foreground(mono.fg_2)
        .with_link(mono.accent)
        .with_link_hover(mono.accent_fill_hover)
        .with_selection(mono.selection_bg)
        .with_code_background(mono.surface_code)
        .with_border(mono.border)
}

struct RegisteredTooltip {
    overlay: WeakEntity<TooltipOverlay>,
    open: Rc<Cell<bool>>,
}

/// Per-window registry mapping [`WindowId`] to the window's [`TooltipOverlay`] entity
/// mounted inside `ShellRootPlugin`.
///
/// Enables `rv-components` tooltips and `cdk::overlay` layers to show, hide, or immediately dismiss active
/// tooltips per window, while falling back cleanly when a test window is opened without `Root`.
#[derive(Default)]
pub struct TooltipRegistry {
    overlays: HashMap<WindowId, RegisteredTooltip>,
}

impl_debug_non_exhaustive!(TooltipRegistry);

impl Global for TooltipRegistry {}

impl TooltipRegistry {
    fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    /// Registers `overlay` for `window_id` and prunes closed windows.
    pub fn register(window_id: WindowId, overlay: WeakEntity<TooltipOverlay>, cx: &mut App) {
        Self::register_internal(window_id, overlay, None, cx);
    }

    fn register_internal(
        window_id: WindowId,
        overlay: WeakEntity<TooltipOverlay>,
        open_flag: Option<Rc<Cell<bool>>>,
        cx: &mut App,
    ) {
        Self::ensure(cx);
        let overlays = &mut cx.global_mut::<Self>().overlays;
        if let Some(existing) = overlays.get_mut(&window_id)
            && existing.overlay.entity_id() == overlay.entity_id()
        {
            if let Some(flag) = open_flag {
                existing.open = flag;
            }
            return;
        }
        overlays.retain(|_, entry| entry.overlay.upgrade().is_some());
        overlays.insert(
            window_id,
            RegisteredTooltip {
                overlay,
                open: open_flag.unwrap_or_else(|| Rc::new(Cell::new(false))),
            },
        );
    }

    /// Returns the live [`TooltipOverlay`] entity for `window`, if mounted via `Root`.
    pub fn overlay(window: &Window, cx: &App) -> Option<Entity<TooltipOverlay>> {
        Self::overlay_for_window(window.window_handle().window_id(), cx)
    }

    /// Returns the live [`TooltipOverlay`] entity for `window_id`, if mounted via `Root`.
    pub fn overlay_for_window(window_id: WindowId, cx: &App) -> Option<Entity<TooltipOverlay>> {
        cx.try_global::<Self>()
            .and_then(|reg| reg.overlays.get(&window_id))
            .and_then(|entry| entry.overlay.upgrade())
    }

    /// Requests showing `request` on `window`'s mounted [`TooltipOverlay`].
    ///
    /// Returns `false` when the window has no `Root`-mounted `TooltipOverlay`, allowing callers
    /// to fall back to GPUI's native `.tooltip(...)` in bare test harnesses.
    pub fn request_show(request: TooltipRequest, window: &mut Window, cx: &mut App) -> bool {
        let Some(overlay) = Self::overlay(window, cx) else {
            return false;
        };
        overlay.update(cx, |overlay, cx| overlay.request_show(request, window, cx));
        true
    }

    /// Requests hiding the active tooltip on `window` after the configured grace period.
    pub fn request_hide(window: &mut Window, cx: &mut App) -> bool {
        let Some(overlay) = Self::overlay(window, cx) else {
            return false;
        };
        overlay.update(cx, |overlay, cx| overlay.request_hide(window, cx));
        true
    }

    /// Immediately dismisses any visible or pending tooltip on `window` without entering grace.
    pub fn hide(window: &Window, cx: &mut App) -> bool {
        let window_id = window.window_handle().window_id();
        let Some(overlay) = Self::overlay_for_window(window_id, cx) else {
            return false;
        };
        if let Some(reg) = cx.try_global::<Self>()
            && let Some(entry) = reg.overlays.get(&window_id)
        {
            entry.open.set(false);
        }
        overlay.update(cx, |overlay, cx| overlay.hide(cx));
        true
    }
}

fn render_shell_tooltip_transition(
    content_view: AnyView,
    transition: TooltipTransition,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !crate::motion::should_animate(cx) {
        return div().child(content_view).into_any_element();
    }
    match transition {
        TooltipTransition::Enter { epoch } => div()
            .child(content_view)
            .with_animation(
                ElementId::NamedInteger("shell-tooltip-enter".into(), epoch as u64),
                crate::motion::enter_animation(crate::motion::dur_micro(), rv_core::EASE_CRISP),
                |this, delta| this.opacity(delta),
            )
            .into_any_element(),
        TooltipTransition::Switch {
            epoch,
            previous,
            current,
        } => {
            if !TooltipDefaults::global(cx).move_transition() {
                return div().child(content_view).into_any_element();
            }
            let rem = window.rem_size();
            let max_dx = metrics::SPACE_32.to_pixels(rem) * 8.0;
            let max_dy = metrics::SPACE_32.to_pixels(rem) * 2.0;
            let dx = previous.center().x - current.center().x;
            let dy = previous.center().y - current.center().y;
            if dx.abs() <= max_dx && dy.abs() <= max_dy && (dx != px(0.) || dy != px(0.)) {
                div()
                    .relative()
                    .child(content_view)
                    .with_animation(
                        ElementId::NamedInteger("shell-tooltip-switch".into(), epoch as u64),
                        crate::motion::enter_animation(
                            crate::motion::dur_snap(),
                            rv_core::EASE_CRISP,
                        ),
                        move |this, delta| {
                            let rest = 1.0 - delta;
                            this.left(dx * rest).top(dy * rest)
                        },
                    )
                    .into_any_element()
            } else {
                div()
                    .child(content_view)
                    .with_animation(
                        ElementId::NamedInteger("shell-tooltip-switch-fade".into(), epoch as u64),
                        crate::motion::enter_animation(
                            crate::motion::dur_snap(),
                            rv_core::EASE_CRISP,
                        ),
                        |this, delta| this.opacity(delta),
                    )
                    .into_any_element()
            }
        }
    }
}

/// Per-window [`RootPlugin`] synchronizing `window.set_rem_size(...)`, root typography,
/// background/foreground paint, RTL text alignment, and per-window [`TooltipOverlay`]
/// without `gpui-component`.
struct ShellRootPlugin {
    tooltip_overlay: Entity<TooltipOverlay>,
    tooltip_open: Rc<Cell<bool>>,
    _tooltip_observer: Subscription,
}

impl ShellRootPlugin {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tooltip_open = Rc::new(Cell::new(false));
        let open_flag = Rc::clone(&tooltip_open);
        let tooltip_overlay = cx.new(|_| {
            TooltipOverlay::new().render_with(move |view, transition, window, cx| {
                open_flag.set(true);
                render_shell_tooltip_transition(view, transition, window, cx)
            })
        });
        let observer_flag = Rc::clone(&tooltip_open);
        let _tooltip_observer = cx.observe(&tooltip_overlay, move |_, _, _| {
            observer_flag.set(false);
        });
        TooltipRegistry::register_internal(
            window.window_handle().window_id(),
            tooltip_overlay.downgrade(),
            Some(Rc::clone(&tooltip_open)),
            cx,
        );
        Self {
            tooltip_overlay,
            tooltip_open,
            _tooltip_observer,
        }
    }
}

impl Render for ShellRootPlugin {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.tooltip_overlay.clone()
    }
}

impl RootPlugin for ShellRootPlugin {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_rem = ShellTheme::global(cx).font_size;
        if window.rem_size() != target_rem {
            window.set_rem_size(target_rem);
        }
        let wid = window.window_handle().window_id();
        let already_registered = cx
            .try_global::<TooltipRegistry>()
            .and_then(|reg| reg.overlays.get(&wid))
            .is_some_and(|entry| entry.overlay.entity_id() == self.tooltip_overlay.entity_id());
        if !already_registered {
            TooltipRegistry::register_internal(
                wid,
                self.tooltip_overlay.downgrade(),
                Some(Rc::clone(&self.tooltip_open)),
                cx,
            );
        }
    }

    fn style(&self, surface: &mut Stateful<Div>, _window: &mut Window, cx: &mut App) {
        let shell = ShellTheme::global(cx).clone();
        let mut next = div().id("shell-root-surface");
        std::mem::swap(surface, &mut next);
        next = next
            .font_family(shell.font_family)
            .bg(shell.theme.bg)
            .text_color(shell.theme.fg);
        if LayoutDirection::global(cx).is_rtl() {
            next = next.text_align(TextAlign::Right);
        }
        *surface = next;
    }

    fn has_open_layers(&self, _cx: &App) -> bool {
        self.tooltip_open.get()
    }
}

/// Ensures `ShellRootPlugin` is registered with [`gpui_kit::base::Root`] for future windows.
pub fn ensure_shell_root_plugin(cx: &mut App) {
    Root::register_plugin::<ShellRootPlugin>(cx, ShellRootPlugin::new);
}

/// Initializes `gpui_kit` (`gpui-base`) and registers `ShellRootPlugin` + default [`ShellTheme`].
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    ensure_shell_root_plugin(cx);
    if !cx.has_global::<InstalledFontsCache>() {
        let fonts = Arc::from(cx.text_system().all_font_names());
        cx.set_global(InstalledFontsCache(fonts));
    }
    if !cx.has_global::<ShellTheme>() {
        apply_theme_to_gpui(
            ColorThemeId::default(),
            ThemePreference::Dark,
            Locale::EnUs,
            true,
            UiFontSize::Default,
            cx,
        );
    }
}

/// Push the resolved archival palette, radii, scrollbar policy, root `rem` size, and RTL
/// direction into GPUI without `gpui-component`.
pub fn apply_theme_to_gpui(
    color_theme: ColorThemeId,
    preference: ThemePreference,
    locale: Locale,
    system_dark: bool,
    ui_font_size: UiFontSize,
    cx: &mut App,
) {
    ensure_shell_root_plugin(cx);
    if !cx.has_global::<InstalledFontsCache>() {
        let fonts = Arc::from(cx.text_system().all_font_names());
        cx.set_global(InstalledFontsCache(fonts));
    }

    let platform = current_platform();
    let mono = MonoTheme::resolve(color_theme, preference, system_dark);
    let font_size = px(ui_font_size.rem_size_px());
    let mono_font_size = px(rv_core::FONT_SIZE_MD * ui_font_size.scale());
    let font_family = resolve_ui_font_family(locale, platform, cx);
    let mono_family = resolve_mono_font_family(platform, cx);
    let scrollbar_visibility = ScrollbarVisibilityMode::for_platform(platform);

    let shell = ShellTheme {
        theme: mono,
        color_theme,
        preference,
        locale,
        ui_font_size,
        font_size,
        mono_font_size,
        font_family: font_family.clone(),
        mono_font_family: mono_family.clone(),
        scrollbar_visibility,
        radius: metrics::RADIUS_MD,
        radius_lg: metrics::RADIUS_LG,
    };
    cx.set_global(shell);

    let base_theme = BaseTheme::global_mut(cx);
    base_theme.appearance = if mono.is_dark {
        ThemeAppearance::Dark
    } else {
        ThemeAppearance::Light
    };
    paint_base_color_tokens(&mut base_theme.tokens.colors, &mono);
    base_theme.tokens.typography.sans = font_family;
    base_theme.tokens.typography.mono = mono_family;
    base_theme.resizable = ResizableTheme::default();
    base_theme.resizable.handle = Some(mono.border);
    base_theme.resizable.active_handle = Some(mono.focus);
    base_theme.scrollbar = ScrollbarTheme::new()
        .with_mode(scrollbar_visibility.to_base_mode())
        .with_motion(
            ScrollbarMotion::default()
                .with_idle(crate::motion::dur_scrollbar_idle())
                .with_enter(crate::motion::dur_snap())
                .with_exit(crate::motion::dur_base()),
        )
        .with_styles(
            ScrollbarStyles::default()
                .track(|t| t.bg(mono.sb_track))
                .track_hover(|t| t.bg(mono.sb_track))
                .track_active(|t| t.bg(mono.sb_track))
                .thumb(|t| t.bg(mono.sb_thumb).radius(metrics::RADIUS_FULL))
                .thumb_hover(|t| t.bg(mono.sb_thumb_hover).radius(metrics::RADIUS_FULL))
                .thumb_active(|t| t.bg(mono.sb_thumb_active).radius(metrics::RADIUS_FULL)),
        );

    let direction = if is_rtl_locale(locale) {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    };
    direction.set_global(cx);
    TooltipDefaults::new()
        .with_show_delay(crate::motion::dur_tooltip_warmup())
        .with_grace_period(crate::motion::dur_tooltip_skip())
        .with_move_transition(true)
        .install(cx);

    // Update `rem_size` immediately on every open window (including raw windows not wrapped in `Root`).
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| {
            window.set_rem_size(font_size);
        });
    }
    cx.refresh_windows();
}

fn paint_base_color_tokens(colors: &mut ColorTokens, mono: &MonoTheme) {
    colors.background = mono.bg;
    colors.foreground = mono.fg;
    colors.surface = mono.bg_elev;
    colors.surface_foreground = mono.fg;
    colors.primary = mono.accent_fill;
    colors.primary_foreground = mono.accent_fill_fg;
    colors.secondary = mono.surface_button;
    colors.secondary_foreground = mono.fg;
    colors.muted = mono.bg_subtle;
    colors.muted_foreground = mono.fg_3;
    colors.accent = mono.surface_menu_hover;
    colors.accent_foreground = mono.fg;
    colors.destructive = mono.err_fill;
    colors.destructive_foreground = mono.err_fill_fg;
    colors.border = mono.border;
    colors.input = mono.input_border;
    colors.ring = mono.focus;
    colors.selection = mono.selection_bg;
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
    use super::*;
    use gpui_kit::TestAppContext;

    #[test]
    fn all_four_archival_themes_project_tokens_one_to_one_with_zero_gloss_rim() {
        assert_eq!(ColorThemeId::ALL.len(), 4);
        for color_theme in ColorThemeId::ALL {
            for preference in [ThemePreference::Light, ThemePreference::Dark] {
                let dark = matches!(preference, ThemePreference::Dark);
                let theme = MonoTheme::resolve(color_theme, preference, dark);
                let tokens = ThemeTokens::for_theme(color_theme, preference, dark);
                assert_eq!(theme.color_theme, color_theme);
                assert_eq!(theme.is_dark, dark);
                for (name, actual, token) in [
                    ("bg_canvas", theme.bg_canvas, tokens.bg_canvas),
                    ("bg", theme.bg, tokens.bg),
                    ("bg_chrome", theme.bg_chrome, tokens.bg_chrome),
                    ("bg_elev", theme.bg_elev, tokens.bg_elev),
                    ("fg", theme.fg, tokens.fg),
                    ("fg_2", theme.fg_2, tokens.fg_2),
                    ("fg_3", theme.fg_3, tokens.fg_3),
                    ("accent", theme.accent, tokens.accent),
                    ("accent_fill", theme.accent_fill, tokens.accent_fill),
                    ("border", theme.border, tokens.border),
                    ("border_strong", theme.border_strong, tokens.border_strong),
                    ("focus", theme.focus, tokens.focus),
                    ("err", theme.err, tokens.err),
                    ("ok", theme.ok, tokens.ok),
                    ("ring_rim", theme.ring_rim, tokens.ring_rim),
                    ("ring_rim_elev", theme.ring_rim_elev, tokens.ring_rim_elev),
                    (
                        "divider_subtle",
                        theme.divider_subtle,
                        tokens.divider_subtle,
                    ),
                ] {
                    assert!(
                        hsla_near(actual, rgba_to_hsla(token)),
                        "{color_theme:?}/{preference:?} {name}: {actual:?} != {:?}",
                        rgba_to_hsla(token)
                    );
                }
            }
        }
    }

    #[test]
    fn scrollbar_visibility_policy_matches_platform_conventions() {
        assert_eq!(
            ScrollbarVisibilityMode::for_platform(SupportedPlatform::Darwin),
            ScrollbarVisibilityMode::AutoFadeOverlay
        );
        assert_eq!(
            ScrollbarVisibilityMode::AutoFadeOverlay.to_base_mode(),
            ScrollbarMode::Scrolling
        );
        for platform in [SupportedPlatform::Win32, SupportedPlatform::Linux] {
            assert_eq!(
                ScrollbarVisibilityMode::for_platform(platform),
                ScrollbarVisibilityMode::HoverExpand
            );
            assert_eq!(
                ScrollbarVisibilityMode::for_platform(platform).to_base_mode(),
                ScrollbarMode::Hover
            );
        }
    }

    #[test]
    fn safe_font_picker_returns_installed_match_or_system_fallback() {
        let installed = vec![
            "Helvetica Neue".to_owned(),
            "JetBrains Mono".to_owned(),
            "Noto Sans CJK SC".to_owned(),
        ];
        assert_eq!(
            pick_installed_font_name(
                &installed,
                &["Missing Font", "jetbrains mono"],
                ".SystemUIFont"
            ),
            SharedString::from("JetBrains Mono")
        );
        assert_eq!(
            pick_installed_font_name(&installed, &["Nonexistent Sans"], ".SystemUIFont"),
            SharedString::from(".SystemUIFont")
        );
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
                let theme = MonoTheme::resolve(color_theme, preference, dark);
                let tokens = if dark {
                    ThemeTokens::dark(color_theme)
                } else {
                    ThemeTokens::light(color_theme)
                };
                for light_plot in [false, true] {
                    let expected = tokens.spectrogram_overlay(light_plot);
                    let palette = theme.spectrogram_overlay(light_plot);
                    assert_eq!(palette.bg, rgba_to_hsla(expected.bg));
                    assert_eq!(palette.playhead, rgba_to_hsla(expected.playhead));
                    assert_eq!(palette.crosshair, rgba_to_hsla(expected.crosshair));
                }
                assert_ne!(
                    theme.spectrogram_overlay(true).crosshair,
                    theme.spectrogram_overlay(false).crosshair
                );
            }
        }
    }

    #[test]
    fn metrics_resolve_design_pixels_at_the_default_rem() {
        let rem = px(rv_core::REM_BASE_PX);
        assert_eq!(metrics::px_at(metrics::BUTTON_H_XS, rem), px(24.));
        assert_eq!(metrics::px_at(metrics::BUTTON_H_SM, rem), px(28.));
        assert_eq!(metrics::px_at(metrics::BUTTON_H_MD, rem), px(32.));
        assert_eq!(metrics::px_at(metrics::MENU_BAR_H, rem), px(28.));
        assert_eq!(metrics::px_at(metrics::MENU_ROW_H, rem), px(28.));
        assert_eq!(metrics::px_at(metrics::FIELD_ROW_H, rem), px(36.));
        assert_eq!(metrics::px_at(metrics::ICON_SIZE_XS, rem), px(12.));
        assert_eq!(metrics::px_at(metrics::ICON_SIZE_SM, rem), px(14.));
        assert_eq!(metrics::px_at(metrics::ICON_SIZE_MD, rem), px(16.));
        assert_eq!(metrics::px_at(metrics::ICON_SIZE_LG, rem), px(20.));
        assert_eq!(metrics::px_at(metrics::ICON_SIZE_XL, rem), px(24.));
    }

    #[gpui_kit::test]
    fn shell_theme_and_ui_font_size_scale_window_rem_across_all_steps(cx: &mut TestAppContext) {
        struct RemProbe;
        impl Render for RemProbe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("rem-probe").size_full()
            }
        }

        cx.update(init);
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(gpui_kit::size(px(320.), px(180.))),
            |_, cx| cx.new(|_| RemProbe),
        );

        for step in UiFontSize::ALL {
            for color_theme in ColorThemeId::ALL {
                cx.update(|cx| {
                    apply_theme_to_gpui(
                        color_theme,
                        ThemePreference::Dark,
                        Locale::ZhHans,
                        true,
                        step,
                        cx,
                    );
                    let shell = ShellTheme::global(cx);
                    assert_eq!(shell.color_theme, color_theme);
                    assert_eq!(shell.font_size, px(step.rem_size_px()));
                    assert_eq!(metrics::app_rem_size(cx), px(step.rem_size_px()));
                    assert!(!ui_font_family(cx).is_empty());
                    assert!(!mono_font_family(cx).is_empty());
                });
                cx.update_window(window, |_, window, cx| {
                    use gpui_kit::test::TestWindowExt as _;
                    window.render_frame(cx);
                    assert_eq!(window.rem_size(), px(step.rem_size_px()));
                })
                .expect("verify window rem size");
            }
        }
    }

    #[gpui_kit::test]
    fn tooltip_defaults_scrollbar_motion_and_shell_tooltip_overlay_are_configured(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Bounds, point, size};

        struct ProbeView;
        impl Render for ProbeView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().id("tooltip-probe-target").size_full()
            }
        }

        cx.update(init);
        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(200.))), |_, cx| {
                cx.new(|_| ProbeView)
            });

        cx.update(|cx| {
            let defaults = TooltipDefaults::global(cx);
            assert_eq!(defaults.show_delay(), crate::motion::dur_tooltip_warmup());
            assert_eq!(defaults.grace_period(), crate::motion::dur_tooltip_skip());
            assert!(defaults.move_transition());
            assert_eq!(
                BaseTheme::global(cx).scrollbar.motion().idle(),
                crate::motion::dur_scrollbar_idle()
            );
        });

        cx.update_window(window, |_, window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);

            let root = Root::read(window, cx);
            let plugin = root
                .plugin::<ShellRootPlugin>()
                .expect("ShellRootPlugin is mounted");
            assert!(
                !plugin.read(cx).has_open_layers(cx),
                "idle ShellRootPlugin must report has_open_layers() == false"
            );
            assert!(
                TooltipRegistry::overlay(window, cx).is_some(),
                "ShellRootPlugin registers per-window TooltipOverlay in TooltipRegistry"
            );

            let req = TooltipRequest::new(
                Bounds::new(point(px(20.), px(20.)), size(px(40.), px(20.))),
                |_, cx| {
                    cx.new(|_| {
                        struct ProbeTip;
                        impl Render for ProbeTip {
                            fn render(
                                &mut self,
                                _: &mut Window,
                                _: &mut Context<Self>,
                            ) -> impl IntoElement {
                                gpui_kit::base::Tooltip::new("probe-shell-tooltip").child("Inspect")
                            }
                        }
                        ProbeTip
                    })
                    .into()
                },
            )
            .with_show_delay(std::time::Duration::ZERO);
            assert!(TooltipRegistry::request_show(req, window, cx));
            window.render_frame(cx);
            assert!(
                plugin.read(cx).has_open_layers(cx),
                "visible tooltip reports has_open_layers() == true"
            );

            assert!(TooltipRegistry::hide(window, cx));
            window.render_frame(cx);
            assert!(
                !plugin.read(cx).has_open_layers(cx),
                "dismissed tooltip immediately clears has_open_layers()"
            );
        })
        .expect("verify per-window tooltip overlay lifecycle");
    }
}
