//! Four WCAG-AA-verified archival matte built-in primitive palettes:
//! - [`ColorThemeId::ArchivalStone`] (`矿物棉纸`)
//! - [`ColorThemeId::SilverGelatin`] (`银盐暗房`)
//! - [`ColorThemeId::WalnutBrass`] (`胡桃黄铜`)
//! - [`ColorThemeId::PrussianTitanium`] (`钛灰青黛`)

use crate::ids::ColorThemeId;

use super::primitives::{AccentPrimitives, NeutralPrimitives, ThemePaletteSpec};

/// 矿物棉纸 — Archival Cotton Paper (`#DFDDD8 -> #FAF9F6 -> #FFFFFF` Light / `#070707 -> #1A1A19 -> #242422` Dark) & Matte Vermilion.
const ARCHIVAL_STONE: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xdfddd8, 0xfaf9f6, 0xeceae5, 0xffffff, 0xf5f3ee, 0xf3f1ed, 0xe5e2dc, 0xe2dfd9, 0xffffff,
        0xf2efea, 0xe5e2dc, 0xedeae4, 0xdad6ce, 0xc7c3bb, 0xb3aea5, 0x9e998f, 0x8a857c, 0x121211,
        0x45433f, 0x5e5b55,
    ]),
    light_accent: AccentPrimitives::light(
        0xb8411f,
        0xfaf9f6,
        [0xc24522, 0xab3b1b, 0x913014],
        0xfaf9f6,
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x070707, 0x0b0b0a, 0x111110, 0x141413, 0x1a1a19, 0x1e1d1b, 0x22211f, 0x242422, 0x2a2926,
        0x282725, 0x32312e, 0x343330, 0x32312e, 0x3d3b37, 0x262523, 0x33322f, 0x474540, 0x3d3b37,
        0x65625c, 0xf2f0ec, 0xa8a49d, 0x93908a,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xdd6e4f,
        0x121211,
        [0xc24826, 0xae3e1e, 0x963317],
        0xfaf9f6,
        [0.13, 0.07, 0.14, 0.28],
    ),
};

/// 银盐暗房 — High-contrast Baryta Silver Gelatin Paper & Deep Selenium Charcoal.
const SILVER_GELATIN: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xd6d6d6, 0xfbfbfb, 0xeaeaea, 0xffffff, 0xf4f4f4, 0xf3f3f3, 0xe2e2e2, 0xdedede, 0xffffff,
        0xf0f0f0, 0xe2e2e2, 0xe8e8e8, 0xd6d6d6, 0xbdbdbd, 0xa8a8a8, 0x969696, 0x828282, 0x0a0a0a,
        0x404040, 0x595959,
    ]),
    light_accent: AccentPrimitives::light(
        0x141414,
        0xffffff,
        [0x141414, 0x262626, 0x383838],
        0xffffff,
        [0.12, 0.07, 0.08, 0.18],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x040404, 0x0a0a0a, 0x0f0f0f, 0x121212, 0x161616, 0x1b1b1b, 0x1e1e1e, 0x242424, 0x2a2a2a,
        0x282828, 0x323232, 0x363636, 0x323232, 0x3a3a3a, 0x262626, 0x333333, 0x474747, 0x3d3d3d,
        0x666666, 0xf5f5f5, 0xa3a3a3, 0x929292,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xececec,
        0x111111,
        [0xececec, 0xd9d9d9, 0xc4c4c4],
        0x111111,
        [0.11, 0.07, 0.12, 0.22],
    ),
};

/// 胡桃黄铜 — Warm Linen Parchment, Smoked Walnut Cabinet & Antique Oxidized Brass.
const WALNUT_BRASS: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xdad1c2, 0xfaf6ee, 0xede6da, 0xfffdf9, 0xf4eee3, 0xf3eee5, 0xe4dccf, 0xdfd6c7, 0xfffdf9,
        0xf0e9dc, 0xe4dccf, 0xe9e2d5, 0xd4cbb9, 0xc2b7a5, 0xaea28e, 0x9c907c, 0x887c69, 0x1c1610,
        0x524538, 0x5e5448,
    ]),
    light_accent: AccentPrimitives::light(
        0x8c5814,
        0xfffdf9,
        [0x8c5814, 0x784a0f, 0x633c0b],
        0xfffdf9,
        [0.14, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0b0806, 0x120d0a, 0x17110d, 0x1a140f, 0x211a14, 0x251e19, 0x271f18, 0x2f251d, 0x352a21,
        0x33281f, 0x3d3025, 0x423428, 0x3d3025, 0x47382b, 0x32271e, 0x3f3227, 0x544335, 0x4a3b2e,
        0x716152, 0xf5efe4, 0xb5a795, 0x9e9488,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xcfa052,
        0x14100b,
        [0x95631b, 0x825516, 0x6e4711],
        0xfaf6ee,
        [0.12, 0.07, 0.13, 0.25],
    ),
};

/// 钛灰青黛 — Cool Titanium Mineral Paper & Deep Prussian Indigo Ink.
const PRUSSIAN_TITANIUM: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xd2d8df, 0xf7f9fb, 0xe7ecf1, 0xffffff, 0xf1f4f8, 0xeff3f7, 0xdde3e9, 0xd7dfe7, 0xffffff,
        0xedf1f6, 0xdde3e9, 0xe4e9f0, 0xccd5df, 0xb5c0cb, 0x9faab8, 0x8c98a7, 0x7a8696, 0x0f161e,
        0x3e4b59, 0x505c6a,
    ]),
    light_accent: AccentPrimitives::light(
        0x234b73,
        0xffffff,
        [0x234b73, 0x1c3e60, 0x16314d],
        0xffffff,
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x06090c, 0x0b1016, 0x0f161d, 0x121a22, 0x161e27, 0x1a222c, 0x1c2631, 0x212d3a, 0x263444,
        0x263342, 0x2f3f52, 0x34465b, 0x2f3f52, 0x384b61, 0x24303d, 0x2e3d4d, 0x415468, 0x38495c,
        0x607184, 0xedf2f7, 0x9aa8b8, 0x95a0ac,
    ]),
    dark_accent: AccentPrimitives::dark(
        0x73a2cc,
        0x0f161e,
        [0x2c5b87, 0x244c72, 0x1d3e5e],
        0xf5f8fb,
        [0.12, 0.07, 0.13, 0.25],
    ),
};

pub(super) const fn palette_spec(color_theme: ColorThemeId) -> &'static ThemePaletteSpec {
    match color_theme {
        ColorThemeId::ArchivalStone => &ARCHIVAL_STONE,
        ColorThemeId::SilverGelatin => &SILVER_GELATIN,
        ColorThemeId::WalnutBrass => &WALNUT_BRASS,
        ColorThemeId::PrussianTitanium => &PRUSSIAN_TITANIUM,
    }
}
