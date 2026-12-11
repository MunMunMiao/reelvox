//! Ten WCAG-AA-verified built-in primitive palettes.

use crate::ids::ColorThemeId;

use super::primitives::{AccentPrimitives, NeutralPrimitives, ThemePaletteSpec, hex};

const STUDIO_STONE: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives {
        menu_hover: hex(0xe9e6df),
        bubble: hex(0xf1efe9),
        code: hex(0xf6f4f0),
        send_disabled_fg: hex(0x8a867d),
        ..NeutralPrimitives::light_ramp([
            0xe5e2da, 0xf4f2ed, 0xfaf9f6, 0xeceae4, 0xe6e3dc, 0xe0ddd5, 0xd5d1c8, 0xe8e5de,
            0xd5d1c8, 0xd2cec4, 0xb5b1a7, 0x8e8a80, 0x191816, 0x4e4c47, 0x625f58,
        ])
    },
    light_accent: AccentPrimitives::light(
        0xb2441a,
        [0xc24d1f, 0xac421a, 0x963915],
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives {
        bubble: hex(0x21201d),
        tab_hover: hex(0x252320),
        menu_hover: hex(0x2d2b27),
        send_disabled_bg: hex(0x312f2b),
        send_disabled_fg: hex(0x7d7970),
        ..NeutralPrimitives::dark_ramp([
            0x0b0b0a, 0x100f0e, 0x151413, 0x1c1b19, 0x22211e, 0x23221f, 0x262421, 0x282623,
            0x32302c, 0x3b3834, 0x3a3733, 0x272522, 0x32302c, 0x3d3a35, 0x524f49, 0x635f58,
            0xf5f3ef, 0xbdb9b0, 0x9a968d,
        ])
    },
    dark_accent: AccentPrimitives::dark(
        0xf07e50,
        0x151413,
        [0xc24d1f, 0xae441b, 0x9a3b17],
        [0.13, 0.07, 0.14, 0.28],
    ),
};

const MINERAL_SLATE: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe2e5ec, 0xf2f4f7, 0xf8f9fb, 0xeaecf0, 0xe3e6ec, 0xdce0e7, 0xcfd4dd, 0xe5e8ef, 0xcfd4df,
        0xcbd0dc, 0xaeb5c2, 0x88909e, 0x12151c, 0x464c58, 0x5a616f,
    ]),
    light_accent: AccentPrimitives::light(
        0xb2441a,
        [0xc24d1f, 0xac421a, 0x963915],
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x090b0e, 0x0e1115, 0x13161b, 0x191d24, 0x20252e, 0x212630, 0x242a34, 0x252b35, 0x303744,
        0x394150, 0x363e4c, 0x242a34, 0x2e3542, 0x394150, 0x4c5568, 0x5d677b, 0xf2f4f8, 0xb6bcc8,
        0x959dab,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xf07e50,
        0x13161b,
        [0xc24d1f, 0xae441b, 0x9a3b17],
        [0.13, 0.07, 0.14, 0.28],
    ),
};

const GRAPHITE_COBALT: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe5e5e5, 0xf3f3f3, 0xfafafa, 0xececec, 0xe6e6e6, 0xdfdfdf, 0xd4d4d4, 0xe6e6e6, 0xd4d4d4,
        0xcfcfcf, 0xb3b3b3, 0x8c8c8c, 0x171717, 0x4d4d4d, 0x606060,
    ]),
    light_accent: AccentPrimitives::light(
        0x1b54c4,
        [0x1e5ad4, 0x194db8, 0x15419c],
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0a0a0a, 0x0f0f0f, 0x141414, 0x1b1b1b, 0x212121, 0x232323, 0x252525, 0x272727, 0x313131,
        0x3a3a3a, 0x383838, 0x262626, 0x303030, 0x3b3b3b, 0x505050, 0x626262, 0xf5f5f5, 0xbdbdbd,
        0x9c9c9c,
    ]),
    dark_accent: AccentPrimitives::dark(
        0x78aaff,
        0x141414,
        [0x225ed8, 0x1d52bd, 0x1846a3],
        [0.13, 0.07, 0.14, 0.26],
    ),
};

const VINYL_GOLD: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe6e1d6, 0xf5f2eb, 0xfbf9f5, 0xede9df, 0xe7e2d8, 0xe0dacf, 0xd5cec2, 0xe8e3d9, 0xd5cec1,
        0xcfc7b9, 0xb5aea0, 0x8f887b, 0x1b1814, 0x504b42, 0x635d53,
    ]),
    light_accent: AccentPrimitives::light(
        0x855300,
        [0x915b00, 0x7d4e00, 0x694100],
        [0.14, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0d0b09, 0x120f0d, 0x171411, 0x1f1b17, 0x25201c, 0x26211d, 0x29241f, 0x2b2621, 0x352f29,
        0x3f3831, 0x3e362f, 0x2a2520, 0x352f29, 0x403932, 0x574e45, 0x695e54, 0xf6f3ec, 0xc0b9ad,
        0xa39b8e,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xf2b84b,
        0x171411,
        [0x965e00, 0x825100, 0x6e4400],
        [0.12, 0.07, 0.13, 0.25],
    ),
};

const PHOSPHOR_JADE: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xdfe6e3, 0xf0f4f2, 0xf7faf9, 0xe7ecea, 0xe0e7e4, 0xd8e0dd, 0xcbd5d1, 0xe2e8e5, 0xcbd5d1,
        0xc4d0cb, 0xaab6b1, 0x84918c, 0x121916, 0x45524d, 0x586660,
    ]),
    light_accent: AccentPrimitives::light(
        0x0d694a,
        [0x0f7351, 0x0c6144, 0x094f37],
        [0.12, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x080d0b, 0x0c1210, 0x111715, 0x17201d, 0x1e2824, 0x1f2a26, 0x222e29, 0x24302b, 0x2e3d37,
        0x374841, 0x35463f, 0x232e2a, 0x2d3b35, 0x374841, 0x4a5e56, 0x5b7369, 0xeff6f3, 0xb4c2bc,
        0x95a69f,
    ]),
    dark_accent: AccentPrimitives::dark(
        0x46d9a3,
        0x111715,
        [0x117855, 0x0e6648, 0x0b543b],
        [0.12, 0.07, 0.13, 0.25],
    ),
};

const NORDIC_FJORD: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xdfe6ee, 0xf0f4f8, 0xf7fafc, 0xe7ecf2, 0xe0e7ef, 0xd7e0ea, 0xcad4e0, 0xe2e8f0, 0xcad4e0,
        0xc3cedb, 0xa9b5c4, 0x8390a0, 0x11171f, 0x444f5c, 0x576371,
    ]),
    light_accent: AccentPrimitives::light(
        0x0b637a,
        [0x0d6d86, 0x0a5c72, 0x084b5d],
        [0.13, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x090d12, 0x0d1219, 0x121820, 0x18202a, 0x1e2834, 0x202a36, 0x232e3b, 0x25303e, 0x2f3d4e,
        0x38485c, 0x36465a, 0x232e3b, 0x2d3a4a, 0x38485c, 0x4a5b70, 0x5b6f87, 0xf0f5fa, 0xb4c0ce,
        0x95a3b4,
    ]),
    dark_accent: AccentPrimitives::dark(
        0x58c7e3,
        0x121820,
        [0x0e728c, 0x0b6077, 0x094f62],
        [0.12, 0.07, 0.13, 0.25],
    ),
};

const TOKYO_VIOLET: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe4e3ee, 0xf3f2f8, 0xf9f8fc, 0xeceaf3, 0xe5e3ef, 0xdddce9, 0xd1cfe0, 0xe6e5f0, 0xd1cfe0,
        0xcac7db, 0xb1afc4, 0x8b899e, 0x161420, 0x4b485c, 0x5e5b70,
    ]),
    light_accent: AccentPrimitives::light(
        0x6133c4,
        [0x6b38d6, 0x5b2fb8, 0x4b2799],
        [0.12, 0.08, 0.09, 0.20],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0b0a10, 0x100e16, 0x15131d, 0x1c1a27, 0x222030, 0x242132, 0x272436, 0x292639, 0x333047,
        0x3d3954, 0x3b3752, 0x272436, 0x322e44, 0x3d3954, 0x514c6b, 0x635d82, 0xf3f2fa, 0xbbb8cc,
        0x9e9ab2,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xb79cff,
        0x15131d,
        [0x6b38d6, 0x5c30b8, 0x4d289a],
        [0.12, 0.07, 0.13, 0.25],
    ),
};

const SAKURA_ROSE: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xeae2e4, 0xf6f1f3, 0xfbf8f9, 0xefe9eb, 0xe9e2e4, 0xe2d9dc, 0xd7cdd0, 0xebe4e6, 0xd7cdd0,
        0xd0c5c8, 0xb8acb0, 0x918589, 0x1c1417, 0x54474b, 0x685a5e,
    ]),
    light_accent: AccentPrimitives::light(
        0xa82552,
        [0xb8295a, 0x9e224d, 0x851c40],
        [0.12, 0.08, 0.09, 0.20],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0e0a0c, 0x130e10, 0x181315, 0x211a1d, 0x282024, 0x292125, 0x2d2428, 0x2f262a, 0x3a2f34,
        0x45383e, 0x43363c, 0x2d2428, 0x392e33, 0x45383e, 0x5c4b52, 0x705c64, 0xf8f2f4, 0xc4b6bb,
        0xa7979d,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xf783ac,
        0x181315,
        [0xb8295a, 0xa1234e, 0x8a1e43],
        [0.12, 0.07, 0.13, 0.25],
    ),
};

const KYOTO_MATCHA: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe3e5dc, 0xf2f4ee, 0xf9faf7, 0xeaece4, 0xe3e6dd, 0xdbdcd2, 0xcfd2c5, 0xe5e7df, 0xcfd2c5,
        0xc8cbbf, 0xafb3a4, 0x898d7e, 0x161813, 0x4b4f45, 0x5e6357,
    ]),
    light_accent: AccentPrimitives::light(
        0x39661b,
        [0x40721e, 0x366119, 0x2c4f14],
        [0.14, 0.08, 0.09, 0.22],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x0b0c09, 0x0f110d, 0x141612, 0x1b1e18, 0x21251e, 0x23271f, 0x262a22, 0x282d24, 0x32382d,
        0x3b4236, 0x394034, 0x262a22, 0x31372c, 0x3b4236, 0x505949, 0x616c59, 0xf3f5ef, 0xbac0b2,
        0x9ca394,
    ]),
    dark_accent: AccentPrimitives::dark(
        0x96d96a,
        0x141612,
        [0x40721e, 0x366119, 0x2c4f14],
        [0.12, 0.07, 0.13, 0.24],
    ),
};

const OBSIDIAN_MONO: ThemePaletteSpec = ThemePaletteSpec {
    light_neutral: NeutralPrimitives::light_ramp([
        0xe4e4e7, 0xf4f4f5, 0xfafafa, 0xececee, 0xe5e5e8, 0xdedee2, 0xd3d3d8, 0xe6e6e9, 0xd3d3d8,
        0xccccd2, 0xb2b2b9, 0x8c8c94, 0x141417, 0x4a4a52, 0x5e5e67,
    ]),
    light_accent: AccentPrimitives::light(
        0x27272a,
        [0x18181b, 0x27272a, 0x3f3f46],
        [0.13, 0.08, 0.07, 0.18],
    ),
    dark_neutral: NeutralPrimitives::dark_ramp([
        0x09090b, 0x0e0e11, 0x131316, 0x1a1a1e, 0x202025, 0x222227, 0x25252b, 0x27272d, 0x313138,
        0x3a3a43, 0x383841, 0x25252b, 0x303037, 0x3a3a43, 0x4f4f59, 0x61616d, 0xf4f4f6, 0xbcbcc4,
        0x9e9ea8,
    ]),
    dark_accent: AccentPrimitives::dark(
        0xe4e4e7,
        0x131316,
        [0x52525b, 0x3f3f46, 0x27272a],
        [0.11, 0.07, 0.12, 0.21],
    ),
};

pub(super) const fn palette_spec(color_theme: ColorThemeId) -> &'static ThemePaletteSpec {
    match color_theme {
        ColorThemeId::StudioStone => &STUDIO_STONE,
        ColorThemeId::MineralSlate => &MINERAL_SLATE,
        ColorThemeId::GraphiteCobalt => &GRAPHITE_COBALT,
        ColorThemeId::VinylGold => &VINYL_GOLD,
        ColorThemeId::PhosphorJade => &PHOSPHOR_JADE,
        ColorThemeId::NordicFjord => &NORDIC_FJORD,
        ColorThemeId::TokyoViolet => &TOKYO_VIOLET,
        ColorThemeId::SakuraRose => &SAKURA_ROSE,
        ColorThemeId::KyotoMatcha => &KYOTO_MATCHA,
        ColorThemeId::ObsidianMono => &OBSIDIAN_MONO,
    }
}
