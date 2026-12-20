//! Pure 5-archetype responsive layout solver for `rv-plugin-player`.
//!
//! `solve_layout` maps a measured inner pane size onto the gap-free responsive matrix
//! from the player redesign spec §5.2: a horizontal bar (`Bar { two_row_center }`), a
//! landscape split deck, a first-class iOS square widget, or a vertical deck card with an
//! uncapped fluid hero cover. Signal/format chain details live exclusively in the permanent
//! 24px bottom status bar, never inside the player block.

use gpui_kit::{Pixels, Size, px};
use rv_components::CoverSize;
use rv_ui_kit::theme::metrics;

/// Bar archetype ceiling (`H < 124`).
const BAR_MAX_H: f32 = 124.0;
/// Two-row center bar minimum height.
const BAR_TWO_ROW_MIN_H: f32 = 72.0;
/// Two-row center bar minimum width.
const BAR_TWO_ROW_MIN_W: f32 = 420.0;

/// Wide-banner ceiling: bars may extend this tall while keeping the 3-column layout.
const WIDE_BANNER_MAX_H: f32 = 200.0;
/// Wide-banner minimum width.
const WIDE_BANNER_MIN_W: f32 = 720.0;
/// Wide-banner minimum width/height ratio. A 1600x130 banner stays a bar, never a split.
const WIDE_BANNER_MIN_ASPECT: f32 = 4.0;

/// Wide/narrow horizontal volume breakpoint (`>= 520px` inline `88px` graphite slider;
/// `< 520px` upward `AnchoredPopover`).
pub(crate) const WIDE_VOLUME_MIN_W: f32 = 520.0;
/// Standard inline graphite volume slider width (`88px`).
pub(crate) const INLINE_VOLUME_WIDTH_PX: f32 = 88.0;

/// Landscape split ceiling.
const SPLIT_MAX_H: f32 = 320.0;
/// Landscape split minimum width.
const SPLIT_MIN_W: f32 = 360.0;
/// Landscape split minimum width/height ratio.
const SPLIT_MIN_ASPECT: f32 = 1.45;
/// Centered outer stage ceiling: the cover + deck never stretch edge-to-edge.
const SPLIT_STAGE_MAX_W: f32 = 760.0;
/// Centered right deck ceiling: keeps the progress bar off ultrawide edges.
const SPLIT_DECK_MAX_W: f32 = 520.0;
/// Minimum right deck width that fits a header-inline `88px` volume row.
const SPLIT_HEADER_INLINE_MIN_RIGHT_W: f32 = 280.0;

/// Square widget ceiling. `H >= SQUARE_MAX_H` is always a vertical card.
const SQUARE_MAX_H: f32 = 320.0;
/// Tall-narrow vertical-card height floor.
const VERTICAL_TALL_NARROW_MIN_H: f32 = 220.0;
/// Tall-narrow vertical-card maximum width/height ratio.
const VERTICAL_TALL_NARROW_MAX_ASPECT: f32 = 0.72;
/// Fluid square cover share of `min(W, H)`.
const SQUARE_COVER_RATIO: f32 = 0.30;
/// Fluid square cover floor.
const SQUARE_COVER_MIN: f32 = 48.0;
/// Fluid square cover ceiling.
const SQUARE_COVER_MAX: f32 = 96.0;
/// Square widget dedicated bottom volume row minimum height.
const SQUARE_BOTTOM_VOLUME_MIN_H: f32 = 230.0;
/// Split artist/album minimum square width.
const SQUARE_SPLIT_MIN_W: f32 = 230.0;
/// Split artist/album minimum square height.
const SQUARE_SPLIT_MIN_H: f32 = 190.0;
/// Combined subtitle minimum square width.
const SQUARE_SUBTITLE_MIN_W: f32 = 170.0;
/// Square compact transport ceiling (width).
const SQUARE_COMPACT_BUTTON_MAX_W: f32 = 240.0;
/// Square compact transport ceiling (height).
const SQUARE_COMPACT_BUTTON_MAX_H: f32 = 190.0;
/// Mode and stop buttons join the square transport above this width.
const SQUARE_MODE_STOP_MIN_W: f32 = 220.0;
/// Square stacked progress minimum height.
const SQUARE_STACKED_MIN_H: f32 = 156.0;
/// Square compact progress ceiling.
const SQUARE_COMPACT_PROGRESS_MAX_W: f32 = 240.0;
/// Square inline progress times minimum width.
const SQUARE_TIMES_MIN_W: f32 = 200.0;

/// Two-row bar cover inset from the pane height.
const BAR_COVER_INSET: f32 = 22.0;
/// Two-row bar cover floor.
const BAR_COVER_MIN: f32 = 40.0;
/// Two-row bar cover ceiling. Capped so wide banners never bloat the cover.
const BAR_COVER_MAX: f32 = 64.0;
/// Below this width the two-row bar shows the title only.
const BAR_TIER0_MAX_W: f32 = 460.0;
/// Split artist/album needs this width.
const BAR_TIER2_MIN_W: f32 = 720.0;
/// Split artist/album needs this height.
const BAR_TIER2_MIN_H: f32 = 80.0;
/// Two-row bars at or above this width use equal flex wings.
const BAR_SYMMETRIC_MIN_W: f32 = 720.0;
/// Share of the pane width given to the symmetric center before clamping.
const BAR_CENTER_W_RATIO: f32 = 0.33;
/// Floor for the symmetric center column.
const BAR_CENTER_SYM_MIN_W: f32 = 240.0;
/// Ceiling for the symmetric center column.
const BAR_CENTER_SYM_MAX_W: f32 = 440.0;
/// Compact transport buttons below this width.
const BAR_COMPACT_BUTTON_MAX_W: f32 = 580.0;
/// Mode and stop buttons appear above this width.
const BAR_MODE_STOP_MIN_W: f32 = 480.0;

/// Slim bar cover inset from the pane height.
const SLIM_COVER_INSET: f32 = 16.0;
/// Slim bar cover floor.
const SLIM_COVER_MIN: f32 = 32.0;
/// Slim bar cover ceiling.
const SLIM_COVER_MAX: f32 = 40.0;
/// Slim bar subtitle tier minimum width.
const SLIM_TIER1_MIN_W: f32 = 460.0;
/// Slim bar subtitle tier minimum height.
const SLIM_TIER1_MIN_H: f32 = 58.0;
/// Slim bar mode and stop buttons appear here.
const SLIM_MODE_STOP_MIN_W: f32 = 620.0;
/// Slim bar compact transport ceiling.
const SLIM_COMPACT_BUTTON_MAX_W: f32 = 720.0;
/// Slim bar progress times appear here.
const SLIM_TIMES_MIN_W: f32 = 480.0;

/// Split deck tight stage ceiling.
const SPLIT_TIGHT_MAX_H: f32 = 168.0;
/// Split deck mid stage ceiling. At or above this height the deck gets a bottom volume row.
const SPLIT_MID_MAX_H: f32 = 212.0;
/// Split deck cover share of the stage width.
const SPLIT_COVER_W_RATIO: f32 = 0.42;
/// Split deck cover floor.
const SPLIT_COVER_MIN: f32 = 84.0;
/// Gaps between the split cover and the right deck (in `pad` units).
const SPLIT_COVER_GAP_COUNT: f32 = 3.0;
/// Mid split deck compact transport ceiling for the right deck width.
const SPLIT_COMPACT_RIGHT_W: f32 = 210.0;
/// Split deck inline progress times minimum right deck width.
const SPLIT_INLINE_TIMES_MIN_W: f32 = 140.0;

/// Vertical card tight stage ceiling (width).
const VERTICAL_TIGHT_MAX_W: f32 = 240.0;
/// Vertical card tight stage ceiling (height).
const VERTICAL_TIGHT_MAX_H: f32 = 285.0;
/// Vertical card tight padding.
const VERTICAL_PAD_TIGHT: f32 = 8.0;
/// Vertical card mid padding.
const VERTICAL_PAD_MID: f32 = 12.0;
/// Vertical card wide padding.
const VERTICAL_PAD_WIDE: f32 = 16.0;
/// Vertical card wide padding minimum height.
const VERTICAL_PAD_WIDE_MIN_H: f32 = 360.0;
/// Vertical card spacious wrap minimum width.
const VERTICAL_SPACIOUS_MIN_W: f32 = 260.0;
/// Vertical card split artist/album minimum width.
const VERTICAL_TIER2_MIN_W: f32 = 220.0;
/// Vertical card tight reserved height (padding, progress, transport, volume, info).
const VERTICAL_RESERVED_TIGHT: f32 = 188.0;
/// Vertical card split artist/album reserved height.
const VERTICAL_RESERVED_SPLIT: f32 = 240.0;
/// Vertical card spacious reserved height.
const VERTICAL_RESERVED_SPACIOUS: f32 = 264.0;
/// Vertical card spacious tall reserved height.
const VERTICAL_RESERVED_SPACIOUS_TALL: f32 = 284.0;
/// Vertical card spacious tall reserved height minimum height.
const VERTICAL_RESERVED_SPACIOUS_TALL_MIN_H: f32 = 440.0;
/// Vertical card tight cover floor.
const VERTICAL_COVER_MIN_TIGHT: f32 = 40.0;
/// Vertical card split artist/album cover floor.
const VERTICAL_COVER_MIN_SPLIT: f32 = 56.0;
/// Vertical card spacious cover floor.
const VERTICAL_COVER_MIN_SPACIOUS: f32 = 68.0;

/// Wrapped line cap for title-only info.
const WRAP_LINES_NONE: usize = 0;
/// Wrapped line cap for bars, square widgets and split stages.
const WRAP_LINES_STANDARD: usize = 2;
/// Wrapped line cap for spacious vertical decks.
const WRAP_LINES_SPACIOUS: usize = 3;

/// The five responsive player archetypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlayerArchetype {
    /// Horizontal bar (`two_row_center` when `H >= 72 && W >= 420`), including the
    /// wide banner (`124 <= H < 200 && W >= 720 && W >= H * 4`).
    Bar { two_row_center: bool },
    /// `124 <= H < 320 && W >= 360 && W >= H * 1.45`: fluid cover + right deck.
    LandscapeSplit,
    /// `124 <= H < 320` (and neither a bar/split nor a tall-narrow card): iOS square.
    SquareWidget,
    /// `H >= 320` or a tall-narrow `H >= 220 && W < H * 0.72`: vertical deck card.
    VerticalCard,
}

/// Progressive track metadata depth (title, combined subtitle, or split artist + album).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum InfoTier {
    TitleOnly = 0,
    CombinedSubtitle = 1,
    SplitArtistAlbum = 2,
}

/// Where the volume control lives for a stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolumePlacement {
    /// Inline row at the trailing end of the bar or header row (`>= 520px`).
    HeaderInline,
    /// Dedicated centered bottom volume row (tall split decks, square widgets, vertical cards).
    BottomInline,
    /// Speaker trigger opening the upward `AnchoredPopover` (`< 520px`).
    Popover,
}

impl VolumePlacement {
    /// The coarse presentation mode every renderer switches on.
    pub(crate) fn mode(self) -> VolumeMode {
        match self {
            Self::HeaderInline | Self::BottomInline => VolumeMode::Inline,
            Self::Popover => VolumeMode::Popover,
        }
    }
}

/// Coarse volume presentation shared by the bar and card renderers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolumeMode {
    /// `[Mute] + [88px Graphite TrackSlider]` row in the layout.
    Inline,
    /// Speaker trigger opening the upward `AnchoredPopover`.
    Popover,
}

/// Everything a stage renderer needs to know about the current pane size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayoutPlan {
    pub(crate) archetype: PlayerArchetype,
    pub(crate) cover_size: CoverSize,
    pub(crate) info_tier: InfoTier,
    pub(crate) volume_placement: VolumePlacement,
    pub(crate) volume_mode: VolumeMode,
    pub(crate) inline_volume_width: Option<Pixels>,
    pub(crate) compact_buttons: bool,
    pub(crate) show_mode_and_stop: bool,
    pub(crate) progress_stacked: bool,
    pub(crate) progress_compact: bool,
    pub(crate) progress_show_times: bool,
    pub(crate) max_wrap_lines: usize,
    /// Equal flex wings with a fixed center. Only the wide two-row bar sets this.
    pub(crate) symmetric_bar: bool,
    /// Fixed center width when [`Self::symmetric_bar`] is set.
    pub(crate) bar_center_width: Option<Pixels>,
    /// Each wing's share of the free width when [`Self::symmetric_bar`] is set.
    pub(crate) bar_wing_width: Option<Pixels>,
}

/// Resolves the responsive plan for a measured inner pane size.
pub(crate) fn solve_layout(pane_size: Size<Pixels>, rem_size: Pixels) -> LayoutPlan {
    let w = f32::from(pane_size.width);
    let h = f32::from(pane_size.height);

    if h < BAR_MAX_H
        || (h < WIDE_BANNER_MAX_H && w >= WIDE_BANNER_MIN_W && w >= h * WIDE_BANNER_MIN_ASPECT)
    {
        solve_bar(w, h, rem_size)
    } else if h < SPLIT_MAX_H && w >= SPLIT_MIN_W && w >= h * SPLIT_MIN_ASPECT {
        solve_split(w, h, rem_size)
    } else if h < SQUARE_MAX_H
        && !(h >= VERTICAL_TALL_NARROW_MIN_H && w < h * VERTICAL_TALL_NARROW_MAX_ASPECT)
    {
        solve_square_widget(w, h)
    } else {
        solve_vertical_card(w, h)
    }
}

fn solve_bar(w: f32, h: f32, rem_size: Pixels) -> LayoutPlan {
    let inline_volume = w >= WIDE_VOLUME_MIN_W;
    let volume_placement = bar_volume_placement(inline_volume);
    let inline_volume_width = inline_volume.then_some(px(INLINE_VOLUME_WIDTH_PX));

    if h >= BAR_TWO_ROW_MIN_H && w >= BAR_TWO_ROW_MIN_W {
        let info_tier = if w < BAR_TIER0_MAX_W {
            InfoTier::TitleOnly
        } else if w < BAR_TIER2_MIN_W || h < BAR_TIER2_MIN_H {
            InfoTier::CombinedSubtitle
        } else {
            InfoTier::SplitArtistAlbum
        };
        let symmetric_bar = w >= BAR_SYMMETRIC_MIN_W;
        let (bar_center_width, bar_wing_width) = if symmetric_bar {
            symmetric_bar_budget(w, rem_size)
        } else {
            (None, None)
        };
        LayoutPlan {
            archetype: PlayerArchetype::Bar {
                two_row_center: true,
            },
            cover_size: CoverSize::custom_px(
                (h - BAR_COVER_INSET).clamp(BAR_COVER_MIN, BAR_COVER_MAX),
            ),
            info_tier,
            volume_placement,
            volume_mode: volume_placement.mode(),
            inline_volume_width,
            compact_buttons: w < BAR_COMPACT_BUTTON_MAX_W,
            show_mode_and_stop: w >= BAR_MODE_STOP_MIN_W,
            progress_stacked: false,
            progress_compact: w < BAR_COMPACT_BUTTON_MAX_W,
            progress_show_times: true,
            max_wrap_lines: wrap_lines(info_tier),
            symmetric_bar,
            bar_center_width,
            bar_wing_width,
        }
    } else {
        let info_tier = if w >= SLIM_TIER1_MIN_W && h >= SLIM_TIER1_MIN_H {
            InfoTier::CombinedSubtitle
        } else {
            InfoTier::TitleOnly
        };
        LayoutPlan {
            archetype: PlayerArchetype::Bar {
                two_row_center: false,
            },
            cover_size: CoverSize::custom_px(
                (h - SLIM_COVER_INSET).clamp(SLIM_COVER_MIN, SLIM_COVER_MAX),
            ),
            info_tier,
            volume_placement,
            volume_mode: volume_placement.mode(),
            inline_volume_width,
            compact_buttons: w < SLIM_COMPACT_BUTTON_MAX_W,
            show_mode_and_stop: w >= SLIM_MODE_STOP_MIN_W,
            progress_stacked: false,
            progress_compact: true,
            progress_show_times: w >= SLIM_TIMES_MIN_W,
            max_wrap_lines: wrap_lines(info_tier),
            symmetric_bar: false,
            bar_center_width: None,
            bar_wing_width: None,
        }
    }
}

fn bar_volume_placement(inline: bool) -> VolumePlacement {
    if inline {
        VolumePlacement::HeaderInline
    } else {
        VolumePlacement::Popover
    }
}

fn symmetric_bar_budget(w: f32, rem_size: Pixels) -> (Option<Pixels>, Option<Pixels>) {
    let center_w = (w * BAR_CENTER_W_RATIO).clamp(BAR_CENTER_SYM_MIN_W, BAR_CENTER_SYM_MAX_W);
    let pad_x = f32::from(metrics::SPACE_16.to_pixels(rem_size));
    let outer_gap = f32::from(metrics::SPACE_12.to_pixels(rem_size));
    let wing_w = ((w - 2.0 * pad_x - 2.0 * outer_gap - center_w) / 2.0).max(0.0);
    (Some(px(center_w)), Some(px(wing_w)))
}

fn solve_split(w: f32, h: f32, rem_size: Pixels) -> LayoutPlan {
    let pad = if h < SPLIT_TIGHT_MAX_H {
        metrics::SPACE_8
    } else if h < SPLIT_MID_MAX_H {
        metrics::SPACE_10
    } else {
        metrics::SPACE_12
    };
    let pad_px = f32::from(pad.to_pixels(rem_size));
    let stage_w = w.min(SPLIT_STAGE_MAX_W);
    let cover_side = ((h - 2.0 * pad_px).min(stage_w * SPLIT_COVER_W_RATIO)).max(SPLIT_COVER_MIN);
    let right_w = (stage_w - cover_side - SPLIT_COVER_GAP_COUNT * pad_px).min(SPLIT_DECK_MAX_W);
    let stacked = h >= SPLIT_TIGHT_MAX_H;
    let info_tier = if !stacked {
        InfoTier::CombinedSubtitle
    } else {
        InfoTier::SplitArtistAlbum
    };
    let volume_placement = if h >= SPLIT_MID_MAX_H {
        VolumePlacement::BottomInline
    } else if w >= WIDE_VOLUME_MIN_W && right_w >= SPLIT_HEADER_INLINE_MIN_RIGHT_W {
        VolumePlacement::HeaderInline
    } else {
        VolumePlacement::Popover
    };
    let inline_volume_width = match volume_placement {
        VolumePlacement::HeaderInline => Some(px(INLINE_VOLUME_WIDTH_PX)),
        VolumePlacement::BottomInline | VolumePlacement::Popover => None,
    };
    LayoutPlan {
        archetype: PlayerArchetype::LandscapeSplit,
        cover_size: CoverSize::custom_px(cover_side),
        info_tier,
        volume_placement,
        volume_mode: volume_placement.mode(),
        inline_volume_width,
        compact_buttons: !stacked || right_w < SPLIT_COMPACT_RIGHT_W,
        show_mode_and_stop: true,
        progress_stacked: stacked,
        progress_compact: !stacked,
        progress_show_times: stacked || right_w >= SPLIT_INLINE_TIMES_MIN_W,
        max_wrap_lines: WRAP_LINES_STANDARD,
        symmetric_bar: false,
        bar_center_width: None,
        bar_wing_width: None,
    }
}

fn solve_square_widget(w: f32, h: f32) -> LayoutPlan {
    let info_tier = if w >= SQUARE_SPLIT_MIN_W && h >= SQUARE_SPLIT_MIN_H {
        InfoTier::SplitArtistAlbum
    } else if w >= SQUARE_SUBTITLE_MIN_W {
        InfoTier::CombinedSubtitle
    } else {
        InfoTier::TitleOnly
    };
    let volume_placement = if h >= SQUARE_BOTTOM_VOLUME_MIN_H {
        VolumePlacement::BottomInline
    } else {
        VolumePlacement::Popover
    };
    LayoutPlan {
        archetype: PlayerArchetype::SquareWidget,
        cover_size: CoverSize::custom_px(
            (w.min(h) * SQUARE_COVER_RATIO).clamp(SQUARE_COVER_MIN, SQUARE_COVER_MAX),
        ),
        info_tier,
        volume_placement,
        volume_mode: volume_placement.mode(),
        inline_volume_width: None,
        compact_buttons: w < SQUARE_COMPACT_BUTTON_MAX_W || h < SQUARE_COMPACT_BUTTON_MAX_H,
        show_mode_and_stop: w >= SQUARE_MODE_STOP_MIN_W,
        progress_stacked: h >= SQUARE_STACKED_MIN_H,
        progress_compact: w < SQUARE_COMPACT_PROGRESS_MAX_W,
        progress_show_times: w >= SQUARE_TIMES_MIN_W || h >= SQUARE_STACKED_MIN_H,
        max_wrap_lines: WRAP_LINES_STANDARD,
        symmetric_bar: false,
        bar_center_width: None,
        bar_wing_width: None,
    }
}

fn solve_vertical_card(w: f32, h: f32) -> LayoutPlan {
    let tight = w < VERTICAL_TIGHT_MAX_W || h < VERTICAL_TIGHT_MAX_H;
    let pad = if tight {
        VERTICAL_PAD_TIGHT
    } else if h < VERTICAL_PAD_WIDE_MIN_H {
        VERTICAL_PAD_MID
    } else {
        VERTICAL_PAD_WIDE
    };
    let spacious = w >= VERTICAL_SPACIOUS_MIN_W && h >= VERTICAL_PAD_WIDE_MIN_H;
    let info_tier = if spacious || (w >= VERTICAL_TIER2_MIN_W && h >= VERTICAL_TIGHT_MAX_H) {
        InfoTier::SplitArtistAlbum
    } else {
        InfoTier::CombinedSubtitle
    };
    let (reserved_h, min_cover) = if spacious {
        (
            if h >= VERTICAL_RESERVED_SPACIOUS_TALL_MIN_H {
                VERTICAL_RESERVED_SPACIOUS_TALL
            } else {
                VERTICAL_RESERVED_SPACIOUS
            },
            VERTICAL_COVER_MIN_SPACIOUS,
        )
    } else if info_tier == InfoTier::SplitArtistAlbum {
        (VERTICAL_RESERVED_SPLIT, VERTICAL_COVER_MIN_SPLIT)
    } else {
        (VERTICAL_RESERVED_TIGHT, VERTICAL_COVER_MIN_TIGHT)
    };
    let cover_side = (w - 2.0 * pad).min(h - reserved_h).max(min_cover);
    LayoutPlan {
        archetype: PlayerArchetype::VerticalCard,
        cover_size: CoverSize::custom_px(cover_side),
        info_tier,
        volume_placement: VolumePlacement::BottomInline,
        volume_mode: VolumeMode::Inline,
        inline_volume_width: None,
        compact_buttons: tight,
        show_mode_and_stop: true,
        progress_stacked: true,
        progress_compact: tight,
        progress_show_times: true,
        max_wrap_lines: if spacious {
            WRAP_LINES_SPACIOUS
        } else {
            WRAP_LINES_STANDARD
        },
        symmetric_bar: false,
        bar_center_width: None,
        bar_wing_width: None,
    }
}

fn wrap_lines(tier: InfoTier) -> usize {
    match tier {
        InfoTier::TitleOnly => WRAP_LINES_NONE,
        InfoTier::CombinedSubtitle | InfoTier::SplitArtistAlbum => WRAP_LINES_STANDARD,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{px, size};

    fn plan(width: f32, height: f32) -> LayoutPlan {
        solve_layout(size(px(width), px(height)), px(rv_core::REM_BASE_PX))
    }

    #[test]
    fn solve_layout_enforces_520px_volume_breakpoint_and_five_archetypes() {
        // 1. Minimum slim strip (< 520px -> upward popover volume).
        let p = plan(320.0, 56.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: false
            }
        );
        assert_eq!(p.info_tier, InfoTier::TitleOnly);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert_eq!(p.inline_volume_width, None);

        // 2. Narrow two-row bar (< 520px -> upward popover volume).
        let p = plan(519.0, 76.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert_eq!(p.inline_volume_width, None);

        // 3. Exact 520px wide threshold -> 88px inline graphite volume slider!
        for h in [56.0, 76.0, 90.0] {
            let p = plan(520.0, h);
            assert_eq!(p.volume_mode, VolumeMode::Inline);
            assert_eq!(p.inline_volume_width, Some(px(88.0)));
        }

        // 4. Wide bar: symmetric wings, 88px inline volume, split artist/album.
        let p = plan(960.0, 90.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert_eq!(p.inline_volume_width, Some(px(88.0)));
        assert!(p.symmetric_bar);

        // 5. Wide banner above bar ceiling stays a 3-column bar with a capped cover.
        let p = plan(1600.0, 130.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.cover_size.side_px(), px(64.));

        // 6. Landscape split at 520x187 -> HeaderInline 88px.
        let p = plan(520.0, 187.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert_eq!(p.volume_placement, VolumePlacement::HeaderInline);
        assert_eq!(p.inline_volume_width, Some(px(88.0)));

        // 7. Square widget & Vertical card.
        let p = plan(240.0, 160.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);

        let p = plan(240.0, 230.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);

        let p = plan(470.0, 560.0);
        assert_eq!(p.archetype, PlayerArchetype::VerticalCard);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
    }

    #[test]
    fn phase_partition_is_gap_free_and_overlap_free() {
        assert_eq!(
            plan(480.0, 71.9).archetype,
            PlayerArchetype::Bar {
                two_row_center: false
            }
        );
        assert_eq!(
            plan(480.0, 72.0).archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(
            plan(360.0, 124.0).archetype,
            PlayerArchetype::LandscapeSplit
        );
        assert_eq!(plan(240.0, 124.0).archetype, PlayerArchetype::SquareWidget);
        assert_eq!(plan(240.0, 320.0).archetype, PlayerArchetype::VerticalCard);
    }
}
