//! GPUI projections of the [`rv_core`] archival matte elevation and focus-ring primitives.
//!
//! Every drop shadow and keyboard focus ring in the application resolves here, so surfaces
//! share one zero-gloss archival material ladder and colours never leave [`MonoTheme`].

use gpui_kit::base::animation::Lerp;
use gpui_kit::{BoxShadow, Hsla, Pixels, px};
use rv_core::{ElevationLevel, FOCUS_HALO_SPEC};

use crate::theme::MonoTheme;

/// Solid zero-blur `Focus-Visible` keyboard ring thickness (`1.5px`).
pub const FOCUS_VISIBLE_RING_PX: Pixels = px(1.5);

/// Graphite pointer-focus border thickness (`1.0px`) for active inputs and selects.
pub const POINTER_FOCUS_BORDER_PX: Pixels = px(1.0);

/// Non-layout `0.5px` outer stroke spread painted via zero-blur [`BoxShadow`] on top of a
/// constant `1px` border for validation statuses, drop highlights, and selected cards (`0px` jitter).
pub const EMPHASIS_RING_SPREAD_PX: Pixels = px(0.5);

/// Semantic `1px` graphite border color when an interactive field holds pointer focus.
pub const fn pointer_focus_border_color(theme: &MonoTheme) -> Hsla {
    theme.border_strong
}

/// Semantic vermilion border color when an interactive field is in an error state.
pub const fn error_border_color(theme: &MonoTheme) -> Hsla {
    theme.err
}

/// Zero-blur `0.5px` non-inset outer stroke shadow layered over a constant `1px` border so
/// validation status or drop highlights never shift layout by `0.5px`.
pub fn status_ring_shadows(color: Hsla, alpha: f32) -> Vec<BoxShadow> {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return Vec::new();
    }
    vec![
        BoxShadow::new(px(0.), px(0.), color.opacity(alpha))
            .blur_radius(px(0.))
            .spread_radius(EMPHASIS_RING_SPREAD_PX),
    ]
}

/// Contact and ambient matte drop shadows for `level` with **zero top gloss** (`inset_rim` = none).
///
/// [`ElevationLevel::Flat`] paints nothing; [`ElevationLevel::ViewerStage`] paints a single
/// deep ambient shadow tuned against the always-dark viewer surround.
pub fn elevation_shadows(level: ElevationLevel, theme: &MonoTheme) -> Vec<BoxShadow> {
    let spec = level.spec(theme.is_dark);
    match level {
        ElevationLevel::Flat => Vec::new(),
        ElevationLevel::ViewerStage => vec![
            BoxShadow::new(
                px(0.),
                px(spec.ambient_y),
                theme.viewer_shadow.opacity(0.52),
            )
            .blur_radius(px(spec.ambient_blur)),
        ],
        _ => {
            let ambient = match level {
                ElevationLevel::ComposerFocus | ElevationLevel::Popover => theme.shadow_ambient_md,
                ElevationLevel::Modal => theme.shadow_ambient_lg,
                _ => theme.shadow_ambient_sm,
            };
            vec![
                BoxShadow::new(px(0.), px(spec.contact_y), theme.shadow_contact)
                    .blur_radius(px(spec.contact_blur)),
                BoxShadow::new(px(0.), px(spec.ambient_y), ambient)
                    .blur_radius(px(spec.ambient_blur))
                    .spread_radius(px(spec.ambient_spread)),
            ]
        }
    }
}

/// Clean `1.5px` solid zero-blur `Focus-Visible` outer ring for bordered and transparent controls.
///
/// Zero inset gap and zero outer blurred glow; callers should avoid painting a second `theme.focus`
/// inner border on top of this ring. For solid filled controls (`Primary`/`Danger`/`Accent`), use
/// [`focus_ring_solid`] or [`focus_ring_solid_on_surface`].
pub fn focus_ring_shadows(theme: &MonoTheme, _surface_bg: Hsla) -> Vec<BoxShadow> {
    let ring_px = if FOCUS_HALO_SPEC.ring_spread_px > 0.0 {
        px(FOCUS_HALO_SPEC.ring_spread_px)
    } else {
        FOCUS_VISIBLE_RING_PX
    };
    vec![
        BoxShadow::new(px(0.), px(0.), theme.focus)
            .blur_radius(px(0.))
            .spread_radius(ring_px),
    ]
}

/// Clean `1.5px` solid zero-blur focus ring for bordered or transparent controls on `theme.bg`.
pub fn focus_ring_on_surface(theme: &MonoTheme) -> Vec<BoxShadow> {
    focus_ring_shadows(theme, theme.bg)
}

/// Two-layer non-inset `Focus-Visible` ring for solid filled controls (`Primary`/`Danger`/`Accent`).
///
/// Paints the outer `3.0px` `theme.focus` spread first and the inner `1.5px` `surface_bg` gap
/// spread on top (both zero blur, zero `.inset()`), producing a crisp `1.5px` surface separation
/// gap plus a `1.5px` solid focus ring outside the control bounds.
pub fn focus_ring_solid(theme: &MonoTheme, surface_bg: Hsla) -> Vec<BoxShadow> {
    let gap_px = if FOCUS_HALO_SPEC.inner_gap_px > 0.0 {
        FOCUS_HALO_SPEC.inner_gap_px
    } else {
        1.5
    };
    let ring_px = if FOCUS_HALO_SPEC.ring_spread_px > 0.0 {
        FOCUS_HALO_SPEC.ring_spread_px
    } else {
        1.5
    };
    vec![
        BoxShadow::new(px(0.), px(0.), theme.focus)
            .blur_radius(px(0.))
            .spread_radius(px(gap_px + ring_px)),
        BoxShadow::new(px(0.), px(0.), surface_bg)
            .blur_radius(px(0.))
            .spread_radius(px(gap_px)),
    ]
}

/// Two-layer non-inset `Focus-Visible` ring for solid filled controls sitting on `theme.bg`.
pub fn focus_ring_solid_on_surface(theme: &MonoTheme) -> Vec<BoxShadow> {
    focus_ring_solid(theme, theme.bg)
}

/// Composer elevation interpolated from resting (`t = 0.0`) to focused (`t = 1.0`) with zero top gloss.
pub fn composer_shadows_lerp(t: f32, theme: &MonoTheme) -> Vec<BoxShadow> {
    let t = t.clamp(0.0, 1.0);
    let rest = ElevationLevel::ComposerRest.spec(theme.is_dark);
    let focus = ElevationLevel::ComposerFocus.spec(theme.is_dark);
    let lerp = |a: f32, b: f32| a.lerp(&b, t);
    let ambient = theme.shadow_ambient_sm.lerp(&theme.shadow_ambient_md, t);
    vec![
        BoxShadow::new(
            px(0.),
            px(lerp(rest.contact_y, focus.contact_y)),
            theme.shadow_contact,
        )
        .blur_radius(px(lerp(rest.contact_blur, focus.contact_blur))),
        BoxShadow::new(px(0.), px(lerp(rest.ambient_y, focus.ambient_y)), ambient)
            .blur_radius(px(lerp(rest.ambient_blur, focus.ambient_blur)))
            .spread_radius(px(lerp(rest.ambient_spread, focus.ambient_spread))),
    ]
}

/// Interpolates resting [`ElevationLevel::Card`] shadows toward a compressed pressed contact
/// state (`press_t = 0.0` at rest -> `1.0` fully depressed), with zero top-edge gloss.
pub fn attenuated_card_shadows(theme: &MonoTheme, press_t: f32) -> Vec<BoxShadow> {
    let t = press_t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return elevation_shadows(ElevationLevel::Card, theme);
    }
    let rest = ElevationLevel::Card.spec(theme.is_dark);
    let lerp = |a: f32, b: f32| a.lerp(&b, t);
    let contact_color = theme.shadow_contact.opacity(lerp(1.0, 0.75));
    let ambient_color = theme.shadow_ambient_sm.opacity(lerp(1.0, 0.35));
    vec![
        BoxShadow::new(px(0.), px(lerp(rest.contact_y, 0.5)), contact_color)
            .blur_radius(px(lerp(rest.contact_blur, 1.0))),
        BoxShadow::new(px(0.), px(lerp(rest.ambient_y, 0.5)), ambient_color)
            .blur_radius(px(lerp(rest.ambient_blur, 1.5)))
            .spread_radius(px(rest.ambient_spread)),
    ]
}

/// Matte elevation shadows for `SelectableCard`, adding a crisp
/// zero-blur `0.5px` non-inset outer stroke when selected/highlighted so borders keep a constant
/// `1px` layout box with zero layout jitter.
pub fn selectable_card_shadows(
    theme: &MonoTheme,
    ring_color: Hsla,
    ring_alpha: f32,
    press_t: f32,
) -> Vec<BoxShadow> {
    let mut shadows = attenuated_card_shadows(theme, press_t);
    shadows.extend(status_ring_shadows(ring_color, ring_alpha));
    shadows
}

#[cfg(test)]
mod tests {
    use super::*;
    use rv_core::{ColorThemeId, ThemePreference};

    fn theme(dark: bool) -> MonoTheme {
        let preference = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false)
    }

    #[test]
    fn flat_paints_nothing_and_viewer_stage_uses_the_viewer_shadow() {
        let light = theme(false);
        assert!(elevation_shadows(ElevationLevel::Flat, &light).is_empty());

        let stage = elevation_shadows(ElevationLevel::ViewerStage, &light);
        assert_eq!(stage.len(), 1);
        assert_eq!(stage[0].color, light.viewer_shadow.opacity(0.52));
        assert!(!stage[0].inset);
    }

    #[test]
    fn light_and_dark_levels_paint_matte_drop_shadows_with_zero_inset_gloss() {
        for dark in [false, true] {
            let palette = theme(dark);
            for level in [
                ElevationLevel::Card,
                ElevationLevel::ComposerRest,
                ElevationLevel::ComposerFocus,
                ElevationLevel::Popover,
                ElevationLevel::Modal,
            ] {
                let shadows = elevation_shadows(level, &palette);
                assert_eq!(shadows.len(), 2, "dark={dark} {level:?}");
                assert!(
                    shadows.iter().all(|shadow| !shadow.inset),
                    "dark={dark} {level:?} must never paint a top gloss inset rim"
                );
            }
        }
    }

    #[test]
    fn focus_ring_paints_solid_zero_blur_ring_and_border_tokens() {
        for dark in [false, true] {
            let palette = theme(dark);
            let bordered = focus_ring_shadows(&palette, palette.bg);
            assert_eq!(bordered.len(), 1);
            assert!(!bordered[0].inset);
            assert_eq!(bordered[0].blur_radius, px(0.));
            assert_eq!(bordered[0].spread_radius, px(1.5));
            assert_eq!(bordered[0].color, palette.focus);
            assert_eq!(
                focus_ring_on_surface(&palette),
                focus_ring_shadows(&palette, palette.bg)
            );

            let solid = focus_ring_solid(&palette, palette.bg);
            assert_eq!(solid.len(), 2);
            assert!(
                solid
                    .iter()
                    .all(|shadow| !shadow.inset && shadow.blur_radius == px(0.)),
                "solid focus ring must paint two non-inset zero-blur layers"
            );
            assert_eq!(solid[0].color, palette.focus);
            assert_eq!(solid[0].spread_radius, px(3.0));
            assert_eq!(solid[1].color, palette.bg);
            assert_eq!(solid[1].spread_radius, px(1.5));
            assert_eq!(
                focus_ring_solid_on_surface(&palette),
                focus_ring_solid(&palette, palette.bg)
            );

            assert_eq!(POINTER_FOCUS_BORDER_PX, px(1.0));
            assert_eq!(EMPHASIS_RING_SPREAD_PX, px(0.5));
            assert_eq!(pointer_focus_border_color(&palette), palette.border_strong);
            assert_eq!(error_border_color(&palette), palette.err);
            assert!(status_ring_shadows(palette.err, 0.005).is_empty());
            let err_ring = status_ring_shadows(palette.err, 1.0);
            assert_eq!(err_ring.len(), 1);
            assert!(!err_ring[0].inset);
            assert_eq!(err_ring[0].blur_radius, px(0.));
            assert_eq!(err_ring[0].spread_radius, EMPHASIS_RING_SPREAD_PX);
            assert_eq!(err_ring[0].color, palette.err.opacity(1.0));
        }
    }

    #[test]
    fn composer_lerp_endpoints_match_the_catalog_and_the_midpoint_sits_between() {
        for dark in [false, true] {
            let palette = theme(dark);
            assert_eq!(
                composer_shadows_lerp(0.0, &palette),
                elevation_shadows(ElevationLevel::ComposerRest, &palette)
            );
            assert_eq!(
                composer_shadows_lerp(1.0, &palette),
                elevation_shadows(ElevationLevel::ComposerFocus, &palette)
            );

            let mid = composer_shadows_lerp(0.5, &palette);
            let rest = elevation_shadows(ElevationLevel::ComposerRest, &palette);
            let focus = elevation_shadows(ElevationLevel::ComposerFocus, &palette);
            assert_eq!(mid.len(), rest.len());
            assert!(mid.iter().all(|shadow| !shadow.inset));
            assert!(rest[0].offset.y <= mid[0].offset.y);
            assert!(mid[0].offset.y <= focus[0].offset.y);
            assert_eq!(composer_shadows_lerp(-1.0, &palette), rest);
            assert_eq!(composer_shadows_lerp(2.0, &palette), focus);
        }
    }

    #[test]
    fn attenuated_card_shadows_compress_resting_card_elevation_without_gloss() {
        for dark in [false, true] {
            let palette = theme(dark);
            let rest = elevation_shadows(ElevationLevel::Card, &palette);
            assert_eq!(attenuated_card_shadows(&palette, 0.0), rest);
            assert_eq!(attenuated_card_shadows(&palette, -0.5), rest);

            let mid = attenuated_card_shadows(&palette, 0.5);
            let pressed = attenuated_card_shadows(&palette, 1.0);
            assert_eq!(attenuated_card_shadows(&palette, 2.0), pressed);
            assert_eq!(pressed.len(), 2);
            assert!(mid.iter().all(|s| !s.inset));
            assert!(pressed.iter().all(|s| !s.inset));

            assert!(pressed[0].offset.y <= mid[0].offset.y && mid[0].offset.y <= rest[0].offset.y);
            assert!(
                pressed[1].blur_radius < mid[1].blur_radius
                    && mid[1].blur_radius < rest[1].blur_radius
            );
            assert!(pressed[1].color.a < mid[1].color.a && mid[1].color.a < rest[1].color.a);
        }
    }

    #[test]
    fn selectable_card_shadows_add_zero_blur_outer_ring_only_when_visible() {
        for dark in [false, true] {
            let palette = theme(dark);
            let base = attenuated_card_shadows(&palette, 0.0);
            assert_eq!(
                selectable_card_shadows(&palette, palette.accent, 0.0, 0.0),
                base
            );
            assert_eq!(
                selectable_card_shadows(&palette, palette.accent, 0.005, 0.0),
                base
            );

            let selected = selectable_card_shadows(&palette, palette.accent, 1.0, 0.0);
            assert_eq!(selected.len(), base.len() + 1);
            let ring = selected.last().unwrap();
            assert!(!ring.inset);
            assert_eq!(ring.blur_radius, px(0.));
            assert_eq!(ring.spread_radius, EMPHASIS_RING_SPREAD_PX);
            assert_eq!(ring.color, palette.accent.opacity(1.0));
        }
    }
}
