//! Fine-grid (`48 x 32`) modular canvas schema, presets, and pure layout solvers.

mod presets;
mod solver;

use serde::{Deserialize, Serialize};

pub use presets::build_preset_workspace;
pub use solver::{
    ItemSizeBounds, StageTrackLayout, auto_place_block, compact_to_follow_grid,
    compute_min_stage_pixels, extract_from_group, hit_test_merge_target, merge_into_item,
    rect_pixel_bounds, solve_grid_dodge, solve_grid_dodge_nearest, solve_grid_resize,
    solve_stage_tracks, solve_stage_tracks_bounded, stage_cell_metrics,
};

pub const GRID_COLS: u16 = 48;
pub const GRID_ROWS: u16 = 32;
pub const MAX_SCROLL_GRID_COLS: u16 = 192;
pub const MAX_SCROLL_GRID_ROWS: u16 = 128;
pub const GRID_GAP_PX: i32 = 4;
pub const STAGE_PADDING_PX: i32 = 6;
pub const GROUP_HEADER_HEIGHT_PX: i32 = 34;

/// Horizontal non-cell chrome across [`GRID_COLS`] (`47 * 4 + 2 * 6 = 200 px`).
pub const H_CHROME_PX: i32 = (GRID_COLS as i32 - 1) * GRID_GAP_PX + 2 * STAGE_PADDING_PX;
/// Vertical non-cell chrome across [`GRID_ROWS`] (`31 * 4 + 2 * 6 = 136 px`).
pub const V_CHROME_PX: i32 = (GRID_ROWS as i32 - 1) * GRID_GAP_PX + 2 * STAGE_PADDING_PX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CanvasResizeMode {
    /// Mode 1 (Default): 48x32 grid scales with viewport; zero overflow; enforces dynamic min window size.
    #[default]
    FollowNoOverflow,
    /// Mode 2: Grid uses fixed reference pixel dimensions; viewport scrolls when smaller than canvas.
    FixedScroll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSizePx {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GridRect {
    pub col: u16,
    pub row: u16,
    pub col_span: u16,
    pub row_span: u16,
}

impl GridRect {
    pub const fn new(col: u16, row: u16, col_span: u16, row_span: u16) -> Self {
        Self {
            col,
            row,
            col_span,
            row_span,
        }
    }

    pub const fn right(self) -> u16 {
        self.col.saturating_add(self.col_span)
    }

    pub const fn bottom(self) -> u16 {
        self.row.saturating_add(self.row_span)
    }

    pub const fn span(self) -> (u16, u16) {
        (self.col_span, self.row_span)
    }

    pub const fn fits_in(self, max_cols: u16, max_rows: u16) -> bool {
        self.col_span >= 1
            && self.row_span >= 1
            && (self.col as u32) + (self.col_span as u32) <= (max_cols as u32)
            && (self.row as u32) + (self.row_span as u32) <= (max_rows as u32)
    }

    pub const fn overlaps(self, other: Self) -> bool {
        if self.col_span == 0 || self.row_span == 0 || other.col_span == 0 || other.row_span == 0 {
            return false;
        }
        (self.col as u32) < (other.col as u32) + (other.col_span as u32)
            && (other.col as u32) < (self.col as u32) + (self.col_span as u32)
            && (self.row as u32) < (other.row as u32) + (other.row_span as u32)
            && (other.row as u32) < (self.row as u32) + (self.row_span as u32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizeDir {
    N,
    S,
    E,
    W,
    Nw,
    Ne,
    Sw,
    Se,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutPresetId {
    ClassicWorkbench,
    PureListening,
    AcousticMastering,
    Blank,
}

impl LayoutPresetId {
    pub const ALL: [Self; 4] = [
        Self::ClassicWorkbench,
        Self::PureListening,
        Self::AcousticMastering,
        Self::Blank,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClassicWorkbench => "classic-workbench",
            Self::PureListening => "pure-listening",
            Self::AcousticMastering => "acoustic-mastering",
            Self::Blank => "blank",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CanvasItem {
    /// Standalone single block — rendered with zero outer tab-strip chrome.
    Block {
        id: String,
        tab_id: String,
        rect: GridRect,
    },
    /// Merged container of >= 2 blocks — rendered with a 34px in-place switcher strip.
    Group {
        id: String,
        tab_ids: Vec<String>,
        active_tab_id: String,
        rect: GridRect,
    },
}

impl CanvasItem {
    pub fn id(&self) -> &str {
        match self {
            Self::Block { id, .. } | Self::Group { id, .. } => id,
        }
    }

    pub const fn rect(&self) -> GridRect {
        match self {
            Self::Block { rect, .. } | Self::Group { rect, .. } => *rect,
        }
    }

    pub fn rect_mut(&mut self) -> &mut GridRect {
        match self {
            Self::Block { rect, .. } | Self::Group { rect, .. } => rect,
        }
    }

    pub fn tab_ids(&self) -> &[String] {
        match self {
            Self::Block { tab_id, .. } => std::slice::from_ref(tab_id),
            Self::Group { tab_ids, .. } => tab_ids.as_slice(),
        }
    }

    pub fn contains_tab(&self, tab_id: &str) -> bool {
        self.tab_ids().iter().any(|id| id == tab_id)
    }

    pub fn active_tab_id(&self) -> &str {
        match self {
            Self::Block { tab_id, .. } => tab_id,
            Self::Group { active_tab_id, .. } => active_tab_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabRecord {
    /// Immutable host mount slot ID (UUID), used by canvas items, ToolWindows, TabRuntime, and GPUI element IDs.
    pub id: String,
    /// Registered `PluginEntry` ID (e.g. `"lyrics.live"`, `"lyrics.track"`, `"chat"`).
    pub plugin: String,
    /// Plugin-assigned runtime instance ID, unique per `plugin` across the entire workspace.
    pub run_id: String,
    /// Optional dynamic tab title. When `None` (or whitespace-only), the host renders localized `EntryManifest.name_key`.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub state: serde_json::Value,
}

#[cfg(test)]
mod tests;
