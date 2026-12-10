//! Pure 5-archetype responsive layout solver for `rv-plugin-player`.
//!
//! `solve_layout` maps a measured inner pane size onto the gap-free responsive matrix
//! from the player redesign spec §5.2: a horizontal bar (`Bar { two_row_center }`), a
//! landscape split deck, a first-class iOS square widget, or a vertical deck card with an
//! uncapped fluid hero cover. Every threshold and pixel budget below is calibrated against
//! the `rv-ui-kit` control heights and is kept in a named const so the solver stays
//! Rule 9 clean.

use gpui_kit::{Pixels, Size, px};
use rv_ui_kit::components::CoverSize;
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

/// Landscape split ceiling. Raised from 280 so wide landscape cards (760x290) never dip
/// into `SquareWidget` before they reach `VerticalCard`.
const SPLIT_MAX_H: f32 = 320.0;
/// Landscape split minimum width.
const SPLIT_MIN_W: f32 = 360.0;
/// Landscape split minimum width/height ratio.
const SPLIT_MIN_ASPECT: f32 = 1.45;
/// Centered outer stage ceiling: the cover + deck never stretch edge-to-edge.
const SPLIT_STAGE_MAX_W: f32 = 760.0;
/// Centered right deck ceiling: keeps the progress bar off ultrawide edges.
const SPLIT_DECK_MAX_W: f32 = 520.0;
/// Minimum right deck width that still fits a header-inline volume row.
const SPLIT_HEADER_INLINE_MIN_RIGHT_W: f32 = 320.0;
/// Right deck width that upgrades the header-inline slider to its wide width.
const SPLIT_HEADER_INLINE_WIDE_RIGHT_W: f32 = 400.0;
/// Narrow header-inline volume slider width.
const SPLIT_HEADER_INLINE_VOLUME_NARROW: f32 = 68.0;
/// Wide header-inline volume slider width.
const SPLIT_HEADER_INLINE_VOLUME_WIDE: f32 = 84.0;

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
/// Full spec pills minimum square width.
const SQUARE_SPECS_MIN_W: f32 = 260.0;
/// Full spec pills minimum square height.
const SQUARE_SPECS_MIN_H: f32 = 240.0;
/// Bitrate pill minimum square width.
const SQUARE_BITRATE_MIN_W: f32 = 300.0;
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
/// Right-zone audio specs start here, and only when the symmetric wing can afford them.
const BAR_SPECS_MIN_W: f32 = 960.0;
/// Bitrate joins the right-zone specs here, after the 3-badge budget already fits.
const BAR_BITRATE_MIN_W: f32 = 1100.0;
/// Two-row bars at or above this width use equal flex wings. Narrower two-row bars
/// keep the asymmetric columns: below this width the right zone has no spec badges,
/// so its width is already stable between idle and playing.
const BAR_SYMMETRIC_MIN_W: f32 = 720.0;
/// Share of the pane width given to the symmetric center before clamping.
const BAR_CENTER_W_RATIO: f32 = 0.33;
/// Floor for the symmetric center column.
const BAR_CENTER_SYM_MIN_W: f32 = 240.0;
/// Ceiling for the symmetric center column.
const BAR_CENTER_SYM_MAX_W: f32 = 440.0;
/// Conservative 16px-base width of 3 standard spec badges (`FLAC | 24-bit | 96 kHz`),
/// including borders and gaps. Scaled by `rem_size / REM_BASE_PX` at solve time.
const BAR_SPECS_3_NOMINAL_W: f32 = 166.0;
/// Conservative 16px-base width of 4 standard spec badges
/// (`FLAC | 24-bit | 96 kHz | 3178 kbps`), including borders and gaps.
const BAR_SPECS_4_NOMINAL_W: f32 = 248.0;
/// Inline volume replaces the popover above this width.
const BAR_INLINE_VOLUME_MIN_W: f32 = 600.0;
/// Wide inline volume slider threshold.
const BAR_INLINE_VOLUME_WIDE_W: f32 = 860.0;
/// Narrow two-row bar inline volume slider width.
const BAR_INLINE_VOLUME_NARROW_W: f32 = 68.0;
/// Wide two-row bar inline volume slider width.
const BAR_INLINE_VOLUME_WIDE: f32 = 84.0;
/// Compact transport buttons below this width.
const BAR_COMPACT_BUTTON_MAX_W: f32 = 560.0;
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
const SLIM_MODE_STOP_MIN_W: f32 = 580.0;
/// Slim bar compact transport ceiling.
const SLIM_COMPACT_BUTTON_MAX_W: f32 = 720.0;
/// Slim bar progress times appear here.
const SLIM_TIMES_MIN_W: f32 = 480.0;
/// Slim bar inline volume replaces the popover here.
const SLIM_INLINE_VOLUME_MIN_W: f32 = 660.0;
/// Slim bar inline volume slider width.
const SLIM_INLINE_VOLUME_W: f32 = 76.0;

/// Split deck tight stage ceiling.
const SPLIT_TIGHT_MAX_H: f32 = 168.0;
/// Split deck mid stage ceiling. At or above this height the deck gets a bottom volume row.
const SPLIT_MID_MAX_H: f32 = 212.0;
/// Split deck tall stage floor (full specs).
const SPLIT_TALL_MAX_H: f32 = 236.0;
/// Split deck cover share of the stage width.
const SPLIT_COVER_W_RATIO: f32 = 0.42;
/// Split deck cover floor.
const SPLIT_COVER_MIN: f32 = 84.0;
/// Gaps between the split cover and the right deck (in `pad` units).
const SPLIT_COVER_GAP_COUNT: f32 = 3.0;
/// Mid split deck upgrades to full specs at this height...
const SPLIT_TIER3_MIN_H: f32 = 232.0;
/// ...when the right deck is at least this wide.
const SPLIT_TIER3_MIN_RIGHT_W: f32 = 230.0;
/// Mid split deck compact transport ceiling for the right deck width.
const SPLIT_COMPACT_RIGHT_W: f32 = 210.0;
/// Split deck inline progress times minimum right deck width.
const SPLIT_INLINE_TIMES_MIN_W: f32 = 140.0;
/// Split deck bitrate pill minimum right deck width. Matches the vertical card's
/// 300px outer gate (268px inner info column): below this the full spec row no
/// longer fits beside the volume trigger and the bitrate pill is dropped first.
const SPLIT_BITRATE_MIN_RIGHT_W: f32 = 260.0;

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
/// Vertical card full-spec tier minimum width.
const VERTICAL_TIER3_MIN_W: f32 = 260.0;
/// Vertical card split artist/album minimum width.
const VERTICAL_TIER2_MIN_W: f32 = 220.0;
/// Vertical card hides the bitrate below this width.
const VERTICAL_COMPACT_SPECS_MIN_W: f32 = 300.0;
/// Vertical card tight reserved height (padding, progress, transport, volume, info).
const VERTICAL_RESERVED_TIGHT: f32 = 188.0;
/// Vertical card split artist/album reserved height.
const VERTICAL_RESERVED_SPLIT: f32 = 240.0;
/// Vertical card full-spec reserved height.
const VERTICAL_RESERVED_FULL: f32 = 276.0;
/// Vertical card full-spec reserved height once the deck is tall enough.
const VERTICAL_RESERVED_FULL_TALL: f32 = 296.0;
/// Vertical card full-spec tall reserved height minimum height.
const VERTICAL_RESERVED_FULL_TALL_MIN_H: f32 = 440.0;
/// Vertical card tight cover floor.
const VERTICAL_COVER_MIN_TIGHT: f32 = 40.0;
/// Vertical card split artist/album cover floor.
const VERTICAL_COVER_MIN_SPLIT: f32 = 56.0;
/// Vertical card full-spec cover floor.
const VERTICAL_COVER_MIN_FULL: f32 = 68.0;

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

/// Progressive track metadata depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum InfoTier {
    TitleOnly = 0,
    CombinedSubtitle = 1,
    SplitArtistAlbum = 2,
    FullWithSpecs = 3,
}

/// Where the volume control lives for a stage.
///
/// `HeaderInline` and `BottomInline` both mount the `[Mute] + [TrackSlider]` row (they
/// collapse into [`VolumeMode::Inline`]); only `Popover` swaps it for the trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolumePlacement {
    /// Inline row at the trailing end of the header row (compact landscape decks).
    HeaderInline,
    /// Dedicated centered bottom volume row (tall split decks and square widgets).
    BottomInline,
    /// Speaker trigger opening the tight-space `AnchoredPopover`.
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
    /// `[Mute] + [TrackSlider]` row in the layout.
    Inline,
    /// Speaker trigger opening the tight-space `AnchoredPopover`.
    Popover,
}

/// Everything a stage renderer needs to know about the current pane size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayoutPlan {
    pub(crate) archetype: PlayerArchetype,
    pub(crate) cover_size: CoverSize,
    pub(crate) info_tier: InfoTier,
    pub(crate) right_zone_specs: bool,
    pub(crate) show_bitrate: bool,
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
///
/// The partition is gap-free and overlap-free: the first matching arm wins, and every
/// `(W > 0, H > 0)` point maps to exactly one archetype.
///
/// `rem_size` is `window.rem_size()` (`UiFontSize` 14/16/18/20). Spec badges scale with
/// it; a plan that only looked at physical pixels would overflow the wing at Large and
/// ExtraLarge.
pub(crate) fn solve_layout(pane_size: Size<Pixels>, rem_size: Pixels) -> LayoutPlan {
    let w = f32::from(pane_size.width);
    let h = f32::from(pane_size.height);

    if h < BAR_MAX_H {
        // Slim bar / two-row bar.
        solve_bar(w, h, rem_size)
    } else if h < WIDE_BANNER_MAX_H && w >= WIDE_BANNER_MIN_W && w >= h * WIDE_BANNER_MIN_ASPECT {
        // Wide banner: a stretched 3-column bar, never a split deck.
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
    if h >= BAR_TWO_ROW_MIN_H && w >= BAR_TWO_ROW_MIN_W {
        let info_tier = if w < BAR_TIER0_MAX_W {
            InfoTier::TitleOnly
        } else if w < BAR_TIER2_MIN_W || h < BAR_TIER2_MIN_H {
            InfoTier::CombinedSubtitle
        } else {
            InfoTier::SplitArtistAlbum
        };
        let inline_volume = w >= BAR_INLINE_VOLUME_MIN_W;
        let inline_volume_w = if w < BAR_INLINE_VOLUME_WIDE_W {
            BAR_INLINE_VOLUME_NARROW_W
        } else {
            BAR_INLINE_VOLUME_WIDE
        };
        let symmetric_bar = w >= BAR_SYMMETRIC_MIN_W;
        let (right_zone_specs, show_bitrate, bar_center_width, bar_wing_width) = if symmetric_bar {
            symmetric_bar_budget(w, rem_size, inline_volume_w)
        } else {
            (false, false, None, None)
        };
        let volume_placement = bar_volume_placement(inline_volume);
        LayoutPlan {
            archetype: PlayerArchetype::Bar {
                two_row_center: true,
            },
            cover_size: CoverSize::custom_px(
                (h - BAR_COVER_INSET).clamp(BAR_COVER_MIN, BAR_COVER_MAX),
            ),
            info_tier,
            right_zone_specs,
            show_bitrate,
            volume_placement,
            volume_mode: volume_placement.mode(),
            inline_volume_width: inline_volume.then_some(px(inline_volume_w)),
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
        let inline_volume = w >= SLIM_INLINE_VOLUME_MIN_W;
        let volume_placement = bar_volume_placement(inline_volume);
        LayoutPlan {
            archetype: PlayerArchetype::Bar {
                two_row_center: false,
            },
            cover_size: CoverSize::custom_px(
                (h - SLIM_COVER_INSET).clamp(SLIM_COVER_MIN, SLIM_COVER_MAX),
            ),
            info_tier,
            right_zone_specs: false,
            show_bitrate: false,
            volume_placement,
            volume_mode: volume_placement.mode(),
            inline_volume_width: inline_volume.then_some(px(SLIM_INLINE_VOLUME_W)),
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

/// Bars place their inline row in the trailing column; the coarse mode is all the bar
/// renderer switches on, so the placement only records that it is inline.
fn bar_volume_placement(inline: bool) -> VolumePlacement {
    if inline {
        VolumePlacement::HeaderInline
    } else {
        VolumePlacement::Popover
    }
}

/// Equal-wing budget for a two-row bar at `W >= BAR_SYMMETRIC_MIN_W`.
///
/// Horizontal chrome matches `bar.rs` once `W >= 720 > PAD_MIN_W (520)`: `SPACE_16` padding
/// and `SPACE_12` outer gaps. Non-compact `MonoButtonSize::Sm` mute width is `CONTROL_H_MD`;
/// `bar.rs` re-checks each track's actual badge labels against the same wing budget.
fn symmetric_bar_budget(
    w: f32,
    rem_size: Pixels,
    inline_volume_w: f32,
) -> (bool, bool, Option<Pixels>, Option<Pixels>) {
    let center_w = (w * BAR_CENTER_W_RATIO).clamp(BAR_CENTER_SYM_MIN_W, BAR_CENTER_SYM_MAX_W);
    let pad_x = f32::from(metrics::SPACE_16.to_pixels(rem_size));
    let outer_gap = f32::from(metrics::SPACE_12.to_pixels(rem_size));
    let wing_w = ((w - 2.0 * pad_x - 2.0 * outer_gap - center_w) / 2.0).max(0.0);
    let scale = f32::from(rem_size) / rv_core::REM_BASE_PX;
    let mute_btn_w = f32::from(metrics::CONTROL_H_MD.to_pixels(rem_size));
    let vol_gap = f32::from(metrics::SPACE_4.to_pixels(rem_size));
    let volume_w = mute_btn_w + vol_gap + inline_volume_w;
    let right_gap = f32::from(metrics::SPACE_8.to_pixels(rem_size));
    let badge_budget = (wing_w - volume_w - right_gap).max(0.0);
    let right_zone_specs = w >= BAR_SPECS_MIN_W && badge_budget >= BAR_SPECS_3_NOMINAL_W * scale;
    let show_bitrate =
        right_zone_specs && w >= BAR_BITRATE_MIN_W && badge_budget >= BAR_SPECS_4_NOMINAL_W * scale;
    (
        right_zone_specs,
        show_bitrate,
        Some(px(center_w)),
        Some(px(wing_w)),
    )
}

fn solve_split(w: f32, h: f32, rem_size: Pixels) -> LayoutPlan {
    // Mirror the renderer's rem-scaled padding: the cover must fit inside `h - 2 * pad`
    // at every `UiFontSize`, not just the 16px default.
    let pad = if h < SPLIT_TIGHT_MAX_H {
        metrics::SPACE_8
    } else if h < SPLIT_MID_MAX_H {
        metrics::SPACE_10
    } else {
        metrics::SPACE_12
    };
    let pad_px = f32::from(pad.to_pixels(rem_size));
    // The stage is centered and capped, so right-deck math runs against `stage_w` rather
    // than the raw pane width. Both the renderer and this solver use the same numbers.
    let stage_w = w.min(SPLIT_STAGE_MAX_W);
    let cover_side = ((h - 2.0 * pad_px).min(stage_w * SPLIT_COVER_W_RATIO)).max(SPLIT_COVER_MIN);
    let right_w = (stage_w - cover_side - SPLIT_COVER_GAP_COUNT * pad_px).min(SPLIT_DECK_MAX_W);
    let stacked = h >= SPLIT_TIGHT_MAX_H;
    let info_tier = if !stacked {
        InfoTier::CombinedSubtitle
    } else if h >= SPLIT_TALL_MAX_H
        || (h >= SPLIT_TIER3_MIN_H && right_w >= SPLIT_TIER3_MIN_RIGHT_W)
    {
        InfoTier::FullWithSpecs
    } else {
        InfoTier::SplitArtistAlbum
    };
    let volume_placement = if h >= SPLIT_MID_MAX_H {
        VolumePlacement::BottomInline
    } else if right_w >= SPLIT_HEADER_INLINE_MIN_RIGHT_W {
        VolumePlacement::HeaderInline
    } else {
        VolumePlacement::Popover
    };
    let inline_volume_width = match volume_placement {
        VolumePlacement::HeaderInline => Some(px(if right_w >= SPLIT_HEADER_INLINE_WIDE_RIGHT_W {
            SPLIT_HEADER_INLINE_VOLUME_WIDE
        } else {
            SPLIT_HEADER_INLINE_VOLUME_NARROW
        })),
        VolumePlacement::BottomInline | VolumePlacement::Popover => None,
    };
    LayoutPlan {
        archetype: PlayerArchetype::LandscapeSplit,
        cover_size: CoverSize::custom_px(cover_side),
        info_tier,
        right_zone_specs: false,
        show_bitrate: info_tier == InfoTier::FullWithSpecs && right_w >= SPLIT_BITRATE_MIN_RIGHT_W,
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
    let info_tier = if w >= SQUARE_SPECS_MIN_W && h >= SQUARE_SPECS_MIN_H {
        InfoTier::FullWithSpecs
    } else if w >= SQUARE_SPLIT_MIN_W && h >= SQUARE_SPLIT_MIN_H {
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
        right_zone_specs: false,
        show_bitrate: info_tier == InfoTier::FullWithSpecs && w >= SQUARE_BITRATE_MIN_W,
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
    let info_tier = if w >= VERTICAL_TIER3_MIN_W && h >= VERTICAL_PAD_WIDE_MIN_H {
        InfoTier::FullWithSpecs
    } else if w >= VERTICAL_TIER2_MIN_W && h >= VERTICAL_TIGHT_MAX_H {
        InfoTier::SplitArtistAlbum
    } else {
        InfoTier::CombinedSubtitle
    };
    let (reserved_h, min_cover) = match info_tier {
        InfoTier::FullWithSpecs => (
            if h >= VERTICAL_RESERVED_FULL_TALL_MIN_H {
                VERTICAL_RESERVED_FULL_TALL
            } else {
                VERTICAL_RESERVED_FULL
            },
            VERTICAL_COVER_MIN_FULL,
        ),
        InfoTier::SplitArtistAlbum => (VERTICAL_RESERVED_SPLIT, VERTICAL_COVER_MIN_SPLIT),
        InfoTier::TitleOnly | InfoTier::CombinedSubtitle => {
            (VERTICAL_RESERVED_TIGHT, VERTICAL_COVER_MIN_TIGHT)
        }
    };
    let cover_side = (w - 2.0 * pad).min(h - reserved_h).max(min_cover);
    LayoutPlan {
        archetype: PlayerArchetype::VerticalCard,
        cover_size: CoverSize::custom_px(cover_side),
        info_tier,
        right_zone_specs: false,
        show_bitrate: info_tier == InfoTier::FullWithSpecs && w >= VERTICAL_COMPACT_SPECS_MIN_W,
        volume_placement: VolumePlacement::BottomInline,
        volume_mode: VolumeMode::Inline,
        inline_volume_width: None,
        compact_buttons: tight,
        show_mode_and_stop: true,
        progress_stacked: true,
        progress_compact: tight,
        progress_show_times: true,
        max_wrap_lines: if info_tier == InfoTier::FullWithSpecs {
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
        InfoTier::CombinedSubtitle | InfoTier::SplitArtistAlbum | InfoTier::FullWithSpecs => {
            WRAP_LINES_STANDARD
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{px, size};

    fn plan(width: f32, height: f32) -> LayoutPlan {
        solve_layout(size(px(width), px(height)), px(rv_core::REM_BASE_PX))
    }

    fn plan_rem(width: f32, rem: f32) -> LayoutPlan {
        solve_layout(size(px(width), px(90.0)), px(rem))
    }

    #[test]
    fn solve_layout_matches_spec_across_all_archetypes() {
        // 1. Minimum slim strip.
        let p = plan(320.0, 56.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: false
            }
        );
        assert_eq!(p.info_tier, InfoTier::TitleOnly);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert!(!p.show_mode_and_stop);
        assert!(!p.progress_show_times);
        assert_eq!(p.cover_size, CoverSize::Custom(40));

        // 2. Half-width two-row bar.
        let p = plan(490.0, 76.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert!(p.show_mode_and_stop);
        assert!(p.progress_show_times);

        // 3. Two-row bar, inline volume, no right-zone specs yet.
        let p = plan(640.0, 84.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert!(!p.right_zone_specs);

        // 4. Wide bar: right-zone specs.
        let p = plan(960.0, 90.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert!(p.right_zone_specs);
        assert!(!p.show_bitrate);

        // 5. ClassicWorkbench: bitrate joins the right-zone specs.
        let p = plan(1266.0, 90.5);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert!(p.right_zone_specs);
        assert!(p.show_bitrate);

        // 6. Wide banner above the bar ceiling stays a 3-column bar with a capped cover.
        let p = plan(1600.0, 130.0);
        assert_eq!(
            p.archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(p.cover_size.side_px(), px(64.));

        // 7. Square widget, inline progress, popover volume.
        let p = plan(240.0, 124.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert!(!p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.cover_size.side_px(), px(48.));

        // 8. Square widget, stacked progress, popover volume.
        let p = plan(240.0, 160.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert!(p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);

        // 9. Square widget, stacked progress, dedicated bottom volume from 230px.
        let p = plan(240.0, 204.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert!(p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        let p = plan(240.0, 230.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);

        // 10. Landscape split, tight: inline progress, popover volume.
        let p = plan(360.0, 124.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert!(!p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);

        // 11. 520x187 split: stacked progress, header-inline volume.
        let p = plan(520.0, 187.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert!(p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::HeaderInline);
        assert_eq!(p.inline_volume_width, Some(px(68.)));
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);

        // 12. 520x220 split: stacked progress, dedicated bottom volume.
        let p = plan(520.0, 220.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert!(p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);

        // 13. Tall split: full specs.
        let p = plan(560.0, 236.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert!(p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);
        assert_eq!(p.info_tier, InfoTier::FullWithSpecs);

        // 14. Narrow square widget: fluid cover floor.
        let p = plan(200.0, 220.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.cover_size.side_px(), px(60.));

        // 15. Minimum square widget with bottom volume.
        let p = plan(200.0, 240.0);
        assert_eq!(p.archetype, PlayerArchetype::SquareWidget);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.cover_size.side_px(), px(60.));

        // 16. Side card: split artist/album.
        let p = plan(270.0, 320.0);
        assert_eq!(p.archetype, PlayerArchetype::VerticalCard);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
        assert_eq!(p.cover_size.side_px(), px(80.));

        // 17. PureListening: full specs, fluid cover.
        let p = plan(470.0, 560.0);
        assert_eq!(p.archetype, PlayerArchetype::VerticalCard);
        assert_eq!(p.volume_mode, VolumeMode::Inline);
        assert_eq!(p.info_tier, InfoTier::FullWithSpecs);
        assert!(p.show_bitrate);
        assert_eq!(p.cover_size.side_px(), px(264.));

        // 18. Extra-large deck: uncapped fluid cover growth.
        let p = plan(580.0, 680.0);
        assert_eq!(p.archetype, PlayerArchetype::VerticalCard);
        assert_eq!(p.info_tier, InfoTier::FullWithSpecs);
        assert_eq!(p.cover_size.side_px(), px(384.));
    }

    #[test]
    fn phase_partition_is_gap_free_and_overlap_free() {
        // SlimBar / WideBar boundary.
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
            plan(419.9, 100.0).archetype,
            PlayerArchetype::Bar {
                two_row_center: false
            }
        );
        assert_eq!(
            plan(420.0, 100.0).archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );

        // Wide banners stay bars; just under 4:1 and just under 720px fall to a split.
        assert_eq!(
            plan(1600.0, 130.0).archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(
            plan(720.0, 180.0).archetype,
            PlayerArchetype::Bar {
                two_row_center: true
            }
        );
        assert_eq!(
            plan(719.9, 180.0).archetype,
            PlayerArchetype::LandscapeSplit
        );
        // 1600x200 is no longer a wide banner: aspect 8 still wins as a split.
        assert_eq!(
            plan(1600.0, 200.0).archetype,
            PlayerArchetype::LandscapeSplit
        );

        // Landscape split floor and ceiling.
        assert_eq!(
            plan(360.0, 248.0).archetype,
            PlayerArchetype::LandscapeSplit
        );
        assert_eq!(plan(359.9, 248.0).archetype, PlayerArchetype::SquareWidget);
        assert_eq!(
            plan(760.0, 290.0).archetype,
            PlayerArchetype::LandscapeSplit
        );
        assert_eq!(plan(700.0, 320.0).archetype, PlayerArchetype::VerticalCard);
        // 400px is below the 1.45 aspect, so just under 320 is a square; 320 is a card.
        assert_eq!(plan(400.0, 319.9).archetype, PlayerArchetype::SquareWidget);
        assert_eq!(plan(400.0, 320.0).archetype, PlayerArchetype::VerticalCard);

        // Square widget iOS sizes.
        for (w, h) in [
            (210.0, 200.0),
            (260.0, 260.0),
            (300.0, 300.0),
            (200.0, 150.0),
        ] {
            assert_eq!(
                plan(w, h).archetype,
                PlayerArchetype::SquareWidget,
                "{w}x{h} must be a square widget"
            );
        }

        // Tall-narrow cards go vertical even below 320px.
        assert_eq!(plan(158.0, 220.0).archetype, PlayerArchetype::VerticalCard);
        assert_eq!(plan(159.0, 220.0).archetype, PlayerArchetype::SquareWidget);

        // Vertical card sizes.
        for (w, h) in [(240.0, 340.0), (380.0, 380.0)] {
            assert_eq!(
                plan(w, h).archetype,
                PlayerArchetype::VerticalCard,
                "{w}x{h} must be a vertical card"
            );
        }
    }

    #[test]
    fn split_volume_placement_covers_all_three_variants() {
        // HeaderInline when the deck is tall enough for an inline row but below 212px.
        let p = plan(700.0, 170.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert_eq!(p.volume_placement, VolumePlacement::HeaderInline);
        assert_eq!(p.inline_volume_width, Some(px(84.)));

        let p = plan(1100.0, 200.0);
        assert_eq!(p.volume_placement, VolumePlacement::HeaderInline);
        assert_eq!(p.inline_volume_width, Some(px(84.)));

        // BottomInline at or above 212px.
        let p = plan(700.0, 240.0);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);
        assert_eq!(p.inline_volume_width, None);

        let p = plan(760.0, 290.0);
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);

        // Popover only when the right deck is too narrow for an inline row.
        let p = plan(400.0, 170.0);
        assert_eq!(p.archetype, PlayerArchetype::LandscapeSplit);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);
    }

    #[test]
    fn square_widget_tiers_follow_width_and_height() {
        let p = plan(210.0, 200.0);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.cover_size.side_px(), px(60.));
        assert!(p.progress_stacked);
        assert!(p.progress_compact);
        assert!(p.compact_buttons);
        assert!(!p.show_mode_and_stop);

        let p = plan(260.0, 260.0);
        assert_eq!(p.info_tier, InfoTier::FullWithSpecs);
        assert!(!p.show_bitrate);
        assert_eq!(p.cover_size.side_px(), px(78.));
        assert_eq!(p.volume_placement, VolumePlacement::BottomInline);
        assert!(!p.compact_buttons);
        assert!(p.show_mode_and_stop);

        let p = plan(300.0, 300.0);
        assert_eq!(p.info_tier, InfoTier::FullWithSpecs);
        assert!(p.show_bitrate);
        assert_eq!(p.cover_size.side_px(), px(90.));

        let p = plan(200.0, 150.0);
        assert_eq!(p.info_tier, InfoTier::CombinedSubtitle);
        assert_eq!(p.cover_size.side_px(), px(48.));
        assert!(!p.progress_stacked);
        assert_eq!(p.volume_placement, VolumePlacement::Popover);

        // Full specs need both width and height.
        let p = plan(260.0, 239.9);
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
        let p = plan(259.9, 260.0);
        assert_eq!(p.info_tier, InfoTier::SplitArtistAlbum);
    }

    #[test]
    fn symmetric_bar_degrades_specs_as_rem_size_grows() {
        let compact = 14.0;
        let default_rem = rv_core::REM_BASE_PX;
        let large = 18.0;
        let extra = 20.0;

        for rem in [compact, default_rem, large, extra] {
            let narrow = plan_rem(719.0, rem);
            assert!(
                !narrow.symmetric_bar,
                "{rem}px at 719 must stay on the asymmetric bar"
            );
            assert_eq!(narrow.bar_center_width, None);
            assert_eq!(narrow.bar_wing_width, None);

            let floor = plan_rem(720.0, rem);
            assert!(floor.symmetric_bar, "{rem}px at 720 must use equal wings");
            assert_eq!(floor.bar_center_width, Some(px(240.0)));
            assert!(floor.bar_wing_width.is_some());
            assert!(!floor.right_zone_specs);
            assert!(!floor.show_bitrate);
        }

        let wide = plan_rem(960.0, default_rem);
        assert!(wide.symmetric_bar);
        assert!(wide.right_zone_specs);
        assert!(!wide.show_bitrate);

        let wide_xl = plan_rem(960.0, extra);
        assert!(wide_xl.symmetric_bar);
        assert!(!wide_xl.right_zone_specs);
        assert!(!wide_xl.show_bitrate);

        let classic = plan_rem(1266.0, default_rem);
        assert!(classic.right_zone_specs);
        assert!(classic.show_bitrate);

        let classic_xl = plan_rem(1266.0, extra);
        assert!(classic_xl.right_zone_specs);
        assert!(
            !classic_xl.show_bitrate,
            "bitrate drops before the three format badges"
        );

        let huge_xl = plan_rem(1600.0, extra);
        assert!(huge_xl.right_zone_specs);
        assert!(huge_xl.show_bitrate);
    }
}
