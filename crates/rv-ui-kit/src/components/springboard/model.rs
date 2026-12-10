//! Domain-agnostic data model for [`super::Springboard`].
//!
//! Everything here is expressed with opaque `String` ids and caller-supplied copy, so the
//! component never knows what a "library", "player" or "track" is.

use std::fmt;
use std::rc::Rc;

use gpui_kit::{Modifiers, SharedString};
use rv_core::{
    CanvasItem, CanvasResizeMode, DELAY_SPRINGBOARD_MERGE_DWELL_MS, DELAY_SPRINGBOARD_REFLOW_MS,
    GridRect, ItemSizeBounds,
};

/// Default outer-edge strip width used to distinguish a deliberate merge from a quick dodge.
const DEFAULT_EDGE_STRIP_MAX_PX: f32 = 22.0;
/// Default edge-strip width as a fraction of the item's smaller dimension.
const DEFAULT_EDGE_STRIP_RATIO: f32 = 0.17;

/// Grid rectangle of a Springboard item. Identical in shape to [`rv_core::GridRect`].
pub type SpringboardRect = GridRect;

/// One resting cell of the grid.
///
/// `Tile` is a standalone block; `Group` is an in-place container of several tabs with a
/// constant-height tab strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpringboardItem {
    /// Standalone single-tab block.
    Tile {
        /// Stable item id.
        id: String,
        /// Mounted tab id hosted by this block.
        tab_id: String,
        /// Grid rectangle.
        rect: SpringboardRect,
    },
    /// Merged container of two or more tabs.
    Group {
        /// Stable item id.
        id: String,
        /// Mounted tab ids in strip order.
        tab_ids: Vec<String>,
        /// Tab currently rendered in the body.
        active_tab_id: String,
        /// Grid rectangle.
        rect: SpringboardRect,
    },
}

impl SpringboardItem {
    /// Stable item id, identical for a tile and for the group it grows into.
    pub fn id(&self) -> &str {
        match self {
            Self::Tile { id, .. } | Self::Group { id, .. } => id,
        }
    }

    /// Current grid rectangle.
    pub const fn rect(&self) -> SpringboardRect {
        match self {
            Self::Tile { rect, .. } | Self::Group { rect, .. } => *rect,
        }
    }

    /// Mutable grid rectangle, used by the solver while carving space.
    pub fn rect_mut(&mut self) -> &mut SpringboardRect {
        match self {
            Self::Tile { rect, .. } | Self::Group { rect, .. } => rect,
        }
    }

    /// Every tab mounted by this item.
    pub fn tab_ids(&self) -> &[String] {
        match self {
            Self::Tile { tab_id, .. } => std::slice::from_ref(tab_id),
            Self::Group { tab_ids, .. } => tab_ids,
        }
    }

    /// Whether this item hosts `tab_id`.
    pub fn contains_tab(&self, tab_id: &str) -> bool {
        self.tab_ids().iter().any(|id| id == tab_id)
    }

    /// Tab rendered in the body right now.
    pub fn active_tab_id(&self) -> &str {
        match self {
            Self::Tile { tab_id, .. } => tab_id,
            Self::Group { active_tab_id, .. } => active_tab_id,
        }
    }

    /// Whether this item is a tab group.
    pub const fn is_group(&self) -> bool {
        matches!(self, Self::Group { .. })
    }
}

impl From<CanvasItem> for SpringboardItem {
    fn from(item: CanvasItem) -> Self {
        match item {
            CanvasItem::Block { id, tab_id, rect } => Self::Tile { id, tab_id, rect },
            CanvasItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => Self::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            },
        }
    }
}

impl From<SpringboardItem> for CanvasItem {
    fn from(item: SpringboardItem) -> Self {
        match item {
            SpringboardItem::Tile { id, tab_id, rect } => Self::Block { id, tab_id, rect },
            SpringboardItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => Self::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            },
        }
    }
}

/// Minimum and comfort-ceiling pixel policy for one tab at one span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileConstraints {
    /// Minimum width in pixels.
    pub min_w: i32,
    /// Minimum height in pixels.
    pub min_h: i32,
    /// Optional comfort height ceiling applied in [`CanvasResizeMode::FollowNoOverflow`].
    pub preferred_max_h: Option<i32>,
}

impl From<ItemSizeBounds> for TileConstraints {
    fn from(bounds: ItemSizeBounds) -> Self {
        Self {
            min_w: bounds.min_w,
            min_h: bounds.min_h,
            preferred_max_h: bounds.preferred_max_h,
        }
    }
}

impl From<TileConstraints> for ItemSizeBounds {
    fn from(constraints: TileConstraints) -> Self {
        Self {
            min_w: constraints.min_w,
            min_h: constraints.min_h,
            preferred_max_h: constraints.preferred_max_h,
        }
    }
}

/// Caller-supplied metadata for one mounted tab.
#[derive(Debug, Clone)]
pub struct SpringboardTabMeta {
    /// Mounted tab id.
    pub id: String,
    /// Localized title.
    pub title: SharedString,
    /// Default `(col_span, row_span)` used when the tab is torn off or re-placed.
    pub default_span: (u16, u16),
}

/// Component configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringboardConfig {
    /// Track scaling policy.
    pub scaling_mode: CanvasResizeMode,
    /// Fixed pixel dimensions used when `scaling_mode == CanvasResizeMode::FixedScroll`.
    pub fixed_canvas_size: Option<rv_core::CanvasSizePx>,
    /// Dwell before a merge core locks (from [`rv_core::DELAY_SPRINGBOARD_MERGE_DWELL_MS`]).
    pub merge_dwell_ms: u64,
    /// Stability window before a reflow with displaced neighbours commits.
    pub reflow_debounce_ms: u64,
    /// Longest outer-edge strip, in pixels.
    pub edge_strip_max_px: f32,
    /// Outer-edge strip as a fraction of the item's smaller dimension.
    pub edge_strip_ratio: f32,
    /// Right-to-left visual direction.
    pub rtl: bool,
    /// Edit mode: every tile body is shielded and shows arrange chrome.
    pub editing: bool,
}

impl Default for SpringboardConfig {
    fn default() -> Self {
        Self {
            scaling_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            merge_dwell_ms: DELAY_SPRINGBOARD_MERGE_DWELL_MS,
            reflow_debounce_ms: DELAY_SPRINGBOARD_REFLOW_MS,
            edge_strip_max_px: DEFAULT_EDGE_STRIP_MAX_PX,
            edge_strip_ratio: DEFAULT_EDGE_STRIP_RATIO,
            rtl: false,
            editing: false,
        }
    }
}

/// 100% localized strings supplied by the host.
///
/// `rv-ui-kit` never contains user-facing prose: every label is passed in through this struct.
#[derive(Clone)]
pub struct SpringboardCopy {
    /// Accessible name for a tile/group drag grip; receives the item title.
    pub block_drag: Rc<dyn Fn(&str) -> SharedString>,
    /// Accessible name for the remove button; receives the item title.
    pub block_remove: Rc<dyn Fn(&str) -> SharedString>,
    /// Accessible name for a group's tab list.
    pub group_tab_list: SharedString,
    /// Accessible name for a group tab's close affordance.
    pub group_close_tab: SharedString,
    /// Accessible name for the ungroup button.
    pub group_ungroup: SharedString,
}

impl fmt::Debug for SpringboardCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SpringboardCopy")
            .field("group_tab_list", &self.group_tab_list)
            .field("group_close_tab", &self.group_close_tab)
            .field("group_ungroup", &self.group_ungroup)
            .finish_non_exhaustive()
    }
}

/// Event emitted to the host. The host owns all state mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpringboardEvent {
    /// Commit a drag/resize result. Guaranteed zero-overlap and in-bounds.
    CommitItems(Vec<SpringboardItem>),
    /// Activate a tab inside a group.
    ActivateTab(String),
    /// Remove a tab from its item (tile removal or group tab close).
    RequestRemoveTab(String),
    /// Ungroup every tab of a group into standalone tiles.
    RequestUngroup(String),
    /// Selection changed.
    SelectItem(Option<String>),
    /// Escape pressed with no active drag/resize.
    RequestExitEditMode,
    /// The empty stage background was pressed.
    BackgroundMouseDown {
        /// Modifier state of the press.
        modifiers: Modifiers,
    },
    /// A tile/group card was pressed.
    CardMouseDown {
        /// Pressed item id.
        item_id: String,
        /// Tab currently rendered in that item.
        active_tab_id: String,
        /// Modifier state of the press.
        modifiers: Modifiers,
    },
}

/// Maps `(tab_id, span)` to the tab's pixel constraints.
pub type ConstraintsResolver = Rc<dyn Fn(&str, (u16, u16)) -> TileConstraints>;
