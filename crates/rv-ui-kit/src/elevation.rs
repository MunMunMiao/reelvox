//! GPUI projections of the [`rv_core`] elevation and focus-halo primitives.
//!
//! Every drop shadow, dark inset rim, and focus halo in the application resolves here, so
//! surfaces share one material ladder and colours never leave [`MonoTheme`].

use gpui_kit::base::animation::Lerp;
use gpui_kit::{BoxShadow, Hsla, px};
use rv_core::{ElevationLevel, FOCUS_HALO_SPEC};

use crate::theme::MonoTheme;

/// Contact, ambient, and (in Dark mode) inset-rim shadows for `level`.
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
            let mut shadows = vec![
                BoxShadow::new(px(0.), px(spec.contact_y), theme.shadow_contact)
                    .blur_radius(px(spec.contact_blur)),
                BoxShadow::new(px(0.), px(spec.ambient_y), ambient)
                    .blur_radius(px(spec.ambient_blur))
                    .spread_radius(px(spec.ambient_spread)),
            ];
            if spec.inset_rim_px > 0.0 {
                let rim = match level {
                    ElevationLevel::Popover | ElevationLevel::Modal => theme.ring_rim_elev,
                    _ => theme.ring_rim,
                };
                shadows.push(
                    BoxShadow::new(px(0.), px(0.), rim)
                        .spread_radius(px(spec.inset_rim_px))
                        .inset(),
                );
            }
            shadows
        }
    }
}

/// The 3-layer keyboard focus treatment: inner gap, accent ring, and outer halo.
///
/// `surface_bg` fills the gap so the ring reads against the control's own fill rather
/// than the surrounding canvas.
pub fn focus_ring_shadows(theme: &MonoTheme, surface_bg: Hsla) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.), px(0.), surface_bg)
            .spread_radius(px(FOCUS_HALO_SPEC.inner_gap_px))
            .inset(),
        BoxShadow::new(px(0.), px(0.), theme.focus)
            .spread_radius(px(FOCUS_HALO_SPEC.ring_spread_px)),
        BoxShadow::new(px(0.), px(0.), theme.focus_halo)
            .blur_radius(px(FOCUS_HALO_SPEC.halo_blur_px))
            .spread_radius(px(FOCUS_HALO_SPEC.halo_spread_px)),
    ]
}

/// Focus halo for a control that sits directly on the window background.
pub fn focus_ring_on_surface(theme: &MonoTheme) -> Vec<BoxShadow> {
    focus_ring_shadows(theme, theme.bg)
}

/// Composer elevation interpolated from resting (`t = 0.0`) to focused (`t = 1.0`).
///
/// Preserves the Dark inset rim so both endpoints match [`ElevationLevel::ComposerRest`]
/// and [`ElevationLevel::ComposerFocus`] exactly.
pub fn composer_shadows_lerp(t: f32, theme: &MonoTheme) -> Vec<BoxShadow> {
    let t = t.clamp(0.0, 1.0);
    let rest = ElevationLevel::ComposerRest.spec(theme.is_dark);
    let focus = ElevationLevel::ComposerFocus.spec(theme.is_dark);
    let lerp = |a: f32, b: f32| a.lerp(&b, t);
    let ambient = theme.shadow_ambient_sm.lerp(&theme.shadow_ambient_md, t);
    let mut shadows = vec![
        BoxShadow::new(
            px(0.),
            px(lerp(rest.contact_y, focus.contact_y)),
            theme.shadow_contact,
        )
        .blur_radius(px(lerp(rest.contact_blur, focus.contact_blur))),
        BoxShadow::new(px(0.), px(lerp(rest.ambient_y, focus.ambient_y)), ambient)
            .blur_radius(px(lerp(rest.ambient_blur, focus.ambient_blur)))
            .spread_radius(px(lerp(rest.ambient_spread, focus.ambient_spread))),
    ];
    let rim_px = lerp(rest.inset_rim_px, focus.inset_rim_px);
    if rim_px > 0.0 {
        shadows.push(
            BoxShadow::new(px(0.), px(0.), theme.ring_rim)
                .spread_radius(px(rim_px))
                .inset(),
        );
    }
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
        MonoTheme::resolve(ColorThemeId::StudioStone, preference, false)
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
    fn light_levels_paint_two_drop_shadows_and_no_rim() {
        let light = theme(false);
        for level in [
            ElevationLevel::Card,
            ElevationLevel::ComposerRest,
            ElevationLevel::ComposerFocus,
            ElevationLevel::Popover,
            ElevationLevel::Modal,
        ] {
            let shadows = elevation_shadows(level, &light);
            assert_eq!(shadows.len(), 2, "{level:?}");
            assert!(shadows.iter().all(|shadow| !shadow.inset), "{level:?}");
        }
    }

    #[test]
    fn dark_levels_add_a_one_pixel_inset_rim_with_the_expected_polarity() {
        let dark = theme(true);
        for (level, rim) in [
            (ElevationLevel::Card, dark.ring_rim),
            (ElevationLevel::ComposerRest, dark.ring_rim),
            (ElevationLevel::ComposerFocus, dark.ring_rim),
            (ElevationLevel::Popover, dark.ring_rim_elev),
            (ElevationLevel::Modal, dark.ring_rim_elev),
        ] {
            let shadows = elevation_shadows(level, &dark);
            assert_eq!(shadows.len(), 3, "{level:?}");
            let inset = &shadows[2];
            assert!(inset.inset, "{level:?}");
            assert_eq!(inset.spread_radius, px(1.), "{level:?}");
            assert_eq!(inset.color, rim, "{level:?}");
            assert!(shadows[..2].iter().all(|shadow| !shadow.inset));
        }

        // The rim is a lit top edge: white in Dark, absent in Light.
        assert!(dark.ring_rim.l > 0.5);
        assert_eq!(theme(false).ring_rim.a, 0.0);
    }

    #[test]
    fn focus_ring_paints_gap_ring_and_halo() {
        let dark = theme(true);
        let shadows = focus_ring_shadows(&dark, dark.bg);
        assert_eq!(shadows.len(), 3);

        assert!(shadows[0].inset);
        assert_eq!(shadows[0].spread_radius, px(FOCUS_HALO_SPEC.inner_gap_px));
        assert_eq!(shadows[0].color, dark.bg);

        assert!(!shadows[1].inset);
        assert_eq!(shadows[1].spread_radius, px(FOCUS_HALO_SPEC.ring_spread_px));
        assert_eq!(shadows[1].color, dark.focus);

        assert!(!shadows[2].inset);
        assert_eq!(shadows[2].blur_radius, px(FOCUS_HALO_SPEC.halo_blur_px));
        assert_eq!(shadows[2].spread_radius, px(FOCUS_HALO_SPEC.halo_spread_px));
        assert_eq!(shadows[2].color, dark.focus_halo);

        assert_eq!(
            focus_ring_on_surface(&dark),
            focus_ring_shadows(&dark, dark.bg)
        );
    }

    #[test]
    fn composer_lerp_endpoints_match_the_catalog_and_the_midpoint_sits_between() {
        for dark in [false, true] {
            let theme = theme(dark);
            assert_eq!(
                composer_shadows_lerp(0.0, &theme),
                elevation_shadows(ElevationLevel::ComposerRest, &theme)
            );
            assert_eq!(
                composer_shadows_lerp(1.0, &theme),
                elevation_shadows(ElevationLevel::ComposerFocus, &theme)
            );

            let mid = composer_shadows_lerp(0.5, &theme);
            let rest = elevation_shadows(ElevationLevel::ComposerRest, &theme);
            let focus = elevation_shadows(ElevationLevel::ComposerFocus, &theme);
            assert_eq!(mid.len(), rest.len());
            // Contact offset climbs from rest towards focus.
            assert!(rest[0].offset.y <= mid[0].offset.y);
            assert!(mid[0].offset.y <= focus[0].offset.y);
            // Out-of-range inputs clamp to the endpoints.
            assert_eq!(composer_shadows_lerp(-1.0, &theme), rest);
            assert_eq!(composer_shadows_lerp(2.0, &theme), focus);
        }
    }
}
