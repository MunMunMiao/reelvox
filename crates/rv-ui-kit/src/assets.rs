//! Embedded Reelvox identity and Studio icon overrides.

use gpui_kit::{AssetSource, Result, SharedString};
use std::borrow::Cow;

pub const BRAND_REEL_PATH: &str = "brand/reelvox-reel.svg";
pub const BRAND_HUB_PATH: &str = "brand/reelvox-hub.svg";

const EMBEDDED: &[(&str, &[u8])] = &[
    (
        BRAND_REEL_PATH,
        include_bytes!("../assets/brand/reelvox-reel.svg"),
    ),
    (
        BRAND_HUB_PATH,
        include_bytes!("../assets/brand/reelvox-hub.svg"),
    ),
    ("icons/play.svg", include_bytes!("../assets/icons/play.svg")),
    (
        "icons/pause.svg",
        include_bytes!("../assets/icons/pause.svg"),
    ),
    (
        "icons/square.svg",
        include_bytes!("../assets/icons/square.svg"),
    ),
    (
        "icons/skip-back.svg",
        include_bytes!("../assets/icons/skip-back.svg"),
    ),
    (
        "icons/skip-forward.svg",
        include_bytes!("../assets/icons/skip-forward.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../assets/icons/search.svg"),
    ),
    ("icons/plus.svg", include_bytes!("../assets/icons/plus.svg")),
    ("icons/x.svg", include_bytes!("../assets/icons/x.svg")),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "icons/panel-left.svg",
        include_bytes!("../assets/icons/panel-left.svg"),
    ),
    (
        "icons/panel-right.svg",
        include_bytes!("../assets/icons/panel-right.svg"),
    ),
    (
        "icons/panel-bottom.svg",
        include_bytes!("../assets/icons/panel-bottom.svg"),
    ),
    (
        "icons/arrow-up.svg",
        include_bytes!("../assets/icons/arrow-up.svg"),
    ),
    (
        "icons/arrow-up-right.svg",
        include_bytes!("../assets/icons/arrow-up-right.svg"),
    ),
    (
        "icons/volume-2.svg",
        include_bytes!("../assets/icons/volume-2.svg"),
    ),
    (
        "icons/volume-x.svg",
        include_bytes!("../assets/icons/volume-x.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        "icons/chevron-right.svg",
        include_bytes!("../assets/icons/chevron-right.svg"),
    ),
    (
        "icons/chevron-left.svg",
        include_bytes!("../assets/icons/chevron-left.svg"),
    ),
];

/// Reelvox brand and Studio icons, with the complete Lucide catalog as fallback.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReelvoxAssets;

impl AssetSource for ReelvoxAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let canonical = match path {
            "icons/stop.svg" => "icons/square.svg",
            "icons/sliders.svg" => "icons/sliders-horizontal.svg",
            "icons/more-horizontal.svg" => "icons/ellipsis.svg",
            "icons/more-vertical.svg" => "icons/ellipsis-vertical.svg",
            other => other,
        };
        if let Some((_, bytes)) = EMBEDDED.iter().find(|(name, _)| *name == canonical) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(canonical)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::AllAssets.list(path)?;
        paths.extend(
            EMBEDDED
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AssetSource, DevicePixels, SvgRenderer, SvgSize, size};
    use std::sync::Arc;

    #[test]
    fn reelvox_assets_loads_brand_studio_overrides_and_lucide_fallback() {
        for path in [BRAND_REEL_PATH, BRAND_HUB_PATH, "icons/sparkles.svg"] {
            assert!(ReelvoxAssets.load(path).unwrap().is_some(), "{path}");
        }
        for (path, expected) in [
            ("icons/play.svg", "fill=\"currentColor\""),
            ("icons/search.svg", "stroke-width=\"1.65\""),
        ] {
            let bytes = ReelvoxAssets.load(path).unwrap().unwrap();
            assert!(std::str::from_utf8(&bytes).unwrap().contains(expected));
        }
        for prefix in ["", "brand/", "icons/", "missing/"] {
            let paths = ReelvoxAssets.list(prefix).unwrap();
            assert!(paths.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(paths.iter().all(|path| path.starts_with(prefix)));
            for path in paths {
                assert!(ReelvoxAssets.load(&path).unwrap().is_some());
            }
        }
        assert_eq!(ReelvoxAssets.list("brand/").unwrap().len(), 2);
    }

    #[test]
    fn gpui_rasterizes_rounded_reel_windows_and_hollow_hub() {
        let renderer = SvgRenderer::new(Arc::new(ReelvoxAssets));
        let render = |path| {
            let bytes = ReelvoxAssets.load(path).unwrap().unwrap();
            let parsed = renderer.parse_svg(&bytes).unwrap();
            renderer
                .render_parsed(
                    &parsed,
                    SvgSize::ExactSize(size(DevicePixels(512), DevicePixels(512))),
                )
                .unwrap()
        };
        let reel = render(BRAND_REEL_PATH);
        let hub = render(BRAND_HUB_PATH);
        let alpha = |image: &gpui_kit::RenderImage, x: usize, y: usize| {
            image.as_bytes(0).unwrap()[(y * 512 + x) * 4 + 3]
        };
        for (x, y) in [(32, 20), (42, 38), (22, 38), (32, 32), (4, 4)] {
            assert_eq!(alpha(&reel, x * 8, y * 8), 0, "cutout at {x},{y}");
        }
        for (x, y) in [(32, 13), (50, 32), (32, 48)] {
            assert_eq!(alpha(&reel, x * 8, y * 8), 255, "flange at {x},{y}");
        }
        assert_eq!(alpha(&hub, 256, 256), 0);
        assert_eq!(alpha(&hub, 288, 256), 255);
        assert_eq!(alpha(&hub, 304, 256), 0);
    }
}
