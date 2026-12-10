//! Modular canvas workspace state, presets, and validation invariants.

use crate::canvas::{
    CanvasItem, CanvasResizeMode, CanvasSizePx, GRID_COLS, GRID_ROWS, GridRect, LayoutPresetId,
    MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS, TabRecord, build_preset_workspace,
};
use crate::{MIN_STAGE_HEIGHT, MIN_STAGE_WIDTH};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowBounds {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

/// Schema version of the grid dimensions on [`WorkspaceState`].
///
/// Version `2` corresponds to the `48 × 32` (`FollowNoOverflow`) / `192 × 128` (`FixedScroll`)
/// fine grid. Older persisted payloads (`gridVersion` omitted / `0` / `1`) are scaled `×2`
/// automatically upon deserialization.
pub const CURRENT_GRID_VERSION: u8 = 2;

const LEGACY_GRID_COLS: u16 = 24;
const LEGACY_GRID_ROWS: u16 = 16;
const LEGACY_MAX_SCROLL_GRID_COLS: u16 = 96;
const LEGACY_MAX_SCROLL_GRID_ROWS: u16 = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "WorkspaceStateWire")]
pub struct WorkspaceState {
    #[serde(default)]
    pub resize_mode: CanvasResizeMode,
    /// Reference stage pixel dimensions used when `resize_mode == FixedScroll`.
    #[serde(default)]
    pub fixed_canvas_size: Option<CanvasSizePx>,
    pub items: Vec<CanvasItem>,
    /// Canvas-placed tab records only (`ToolWindow`s are session-ephemeral and live outside `WorkspaceState`).
    pub tabs: BTreeMap<String, TabRecord>,
    #[serde(default)]
    pub active_worklist_id: Option<i64>,
    #[serde(default)]
    pub main_window_bounds: Option<WindowBounds>,
    #[serde(default)]
    pub grid_version: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceStateWire {
    #[serde(default)]
    resize_mode: CanvasResizeMode,
    #[serde(default)]
    fixed_canvas_size: Option<CanvasSizePx>,
    items: Vec<CanvasItem>,
    tabs: BTreeMap<String, TabRecord>,
    #[serde(default)]
    active_worklist_id: Option<i64>,
    #[serde(default)]
    main_window_bounds: Option<WindowBounds>,
    #[serde(default)]
    grid_version: u8,
}

impl From<WorkspaceStateWire> for WorkspaceState {
    fn from(wire: WorkspaceStateWire) -> Self {
        let mut state = Self {
            resize_mode: wire.resize_mode,
            fixed_canvas_size: wire.fixed_canvas_size,
            items: wire.items,
            tabs: wire.tabs,
            active_worklist_id: wire.active_worklist_id,
            main_window_bounds: wire.main_window_bounds,
            grid_version: wire.grid_version,
        };
        state.upgrade_legacy_grid();
        state
    }
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self::from_preset(LayoutPresetId::ClassicWorkbench)
    }
}

fn bounds_are_usable(bounds: &WindowBounds) -> bool {
    bounds.width >= 320 && bounds.height >= 260
}

/// Why [`WorkspaceState::validate`] rejects a workspace document.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WorkspaceError {
    #[error("fixed canvas size must be at least 360x220")]
    FixedCanvasTooSmall,
    #[error("window bounds must be at least 320x260")]
    WindowTooSmall,
    #[error("{field} must be positive")]
    NonPositiveId { field: &'static str },
    #[error("empty tab key")]
    EmptyTabKey,
    #[error("tab id mismatch for \"{0}\"")]
    TabIdMismatch(String),
    #[error("empty plugin id for tab \"{0}\"")]
    EmptyPlugin(String),
    #[error("empty run_id for tab \"{0}\"")]
    EmptyRunId(String),
    #[error("duplicate run_id \"{run_id}\" for plugin \"{plugin}\"")]
    DuplicateRunId { plugin: String, run_id: String },
    #[error("empty canvas item id")]
    EmptyItemId,
    #[error("duplicate canvas item id \"{0}\"")]
    DuplicateItemId(String),
    #[error("canvas item \"{id}\" rect {rect:?} is out of grid bounds")]
    ItemOutOfBounds { id: String, rect: GridRect },
    #[error("canvas items \"{first}\" and \"{second}\" overlap")]
    ItemOverlap { first: String, second: String },
    #[error("canvas group \"{0}\" must contain at least two tabs")]
    GroupTooFewTabs(String),
    #[error("active tab of canvas group \"{0}\" is not in tab_ids")]
    InvalidActiveTab(String),
    #[error("canvas item \"{0}\" references an empty tab id")]
    EmptyPlacedTab(String),
    #[error("missing tab record \"{0}\"")]
    MissingTabRecord(String),
    #[error("tab \"{0}\" is placed more than once")]
    DuplicatePlacedTab(String),
    #[error("tab \"{0}\" has no canvas item")]
    UnplacedTab(String),
}

impl WorkspaceState {
    pub fn from_preset(preset: LayoutPresetId) -> Self {
        build_preset_workspace(preset)
    }

    pub fn find_tab_by_run_id(&self, plugin: &str, run_id: &str) -> Option<&TabRecord> {
        self.tabs
            .values()
            .find(|tab| tab.plugin == plugin && tab.run_id == run_id)
    }

    pub fn has_run_id(&self, plugin: &str, run_id: &str) -> bool {
        self.find_tab_by_run_id(plugin, run_id).is_some()
    }

    /// Upgrades legacy `24×16` / `96×64` workspace coordinates (`×2`) to [`CURRENT_GRID_VERSION`].
    pub fn upgrade_legacy_grid(&mut self) {
        if self.grid_version >= CURRENT_GRID_VERSION {
            return;
        }
        let (legacy_cols, legacy_rows) = match self.resize_mode {
            CanvasResizeMode::FollowNoOverflow => (LEGACY_GRID_COLS, LEGACY_GRID_ROWS),
            CanvasResizeMode::FixedScroll => {
                (LEGACY_MAX_SCROLL_GRID_COLS, LEGACY_MAX_SCROLL_GRID_ROWS)
            }
        };
        if self
            .items
            .iter()
            .all(|item| item.rect().fits_in(legacy_cols, legacy_rows))
        {
            for item in &mut self.items {
                let r = item.rect();
                *item.rect_mut() = GridRect::new(
                    r.col.saturating_mul(2),
                    r.row.saturating_mul(2),
                    r.col_span.saturating_mul(2),
                    r.row_span.saturating_mul(2),
                );
            }
        }
        self.grid_version = CURRENT_GRID_VERSION;
    }

    /// Unwraps any 1-tab `Group` into `CanvasItem::Block` and removes any 0-tab item.
    pub fn normalize(&mut self) {
        self.upgrade_legacy_grid();
        let existing = std::mem::take(&mut self.items);
        self.items = existing
            .into_iter()
            .filter_map(|item| match item {
                CanvasItem::Block { id, tab_id, rect } => {
                    (!tab_id.is_empty()).then_some(CanvasItem::Block { id, tab_id, rect })
                }
                CanvasItem::Group {
                    id,
                    tab_ids,
                    active_tab_id,
                    rect,
                } => {
                    let mut unique = Vec::with_capacity(tab_ids.len());
                    for tab_id in tab_ids {
                        if !tab_id.is_empty() && !unique.contains(&tab_id) {
                            unique.push(tab_id);
                        }
                    }
                    match unique.len() {
                        0 => None,
                        1 => Some(CanvasItem::Block {
                            id,
                            tab_id: unique.remove(0),
                            rect,
                        }),
                        _ => {
                            let next_active = if unique.contains(&active_tab_id) {
                                active_tab_id
                            } else {
                                unique[0].clone()
                            };
                            Some(CanvasItem::Group {
                                id,
                                tab_ids: unique,
                                active_tab_id: next_active,
                                rect,
                            })
                        }
                    }
                }
            })
            .collect();
    }

    /// Checks bounds, grid bounds, zero overlap, group invariants, and `items` ↔ `tabs` bijection.
    ///
    /// Saved documents still deserialize when a field is out of range.
    /// Callers reject those documents here instead of inside `Deserialize`.
    pub fn validate(&self) -> Result<(), WorkspaceError> {
        if let Some(size) = self.fixed_canvas_size
            && (size.width < MIN_STAGE_WIDTH || size.height < MIN_STAGE_HEIGHT)
        {
            return Err(WorkspaceError::FixedCanvasTooSmall);
        }
        if let Some(bounds) = &self.main_window_bounds
            && !bounds_are_usable(bounds)
        {
            return Err(WorkspaceError::WindowTooSmall);
        }
        if self.active_worklist_id.is_some_and(|id| id <= 0) {
            return Err(WorkspaceError::NonPositiveId {
                field: "active_worklist_id",
            });
        }

        let mut seen_run_ids: HashSet<(&str, &str)> = HashSet::with_capacity(self.tabs.len());
        for (key, tab) in &self.tabs {
            if key.is_empty() {
                return Err(WorkspaceError::EmptyTabKey);
            }
            if tab.id != *key {
                return Err(WorkspaceError::TabIdMismatch(key.clone()));
            }
            if tab.plugin.is_empty() {
                return Err(WorkspaceError::EmptyPlugin(key.clone()));
            }
            if tab.run_id.is_empty() {
                return Err(WorkspaceError::EmptyRunId(key.clone()));
            }
            if !seen_run_ids.insert((tab.plugin.as_str(), tab.run_id.as_str())) {
                return Err(WorkspaceError::DuplicateRunId {
                    plugin: tab.plugin.clone(),
                    run_id: tab.run_id.clone(),
                });
            }
        }

        let (max_cols, max_rows) = match self.resize_mode {
            CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
            CanvasResizeMode::FixedScroll => (MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS),
        };

        let mut seen_item_ids: HashSet<&str> = HashSet::with_capacity(self.items.len());
        let mut placed_tabs: HashSet<&str> = HashSet::with_capacity(self.tabs.len());

        for (idx, item) in self.items.iter().enumerate() {
            let item_id = item.id();
            if item_id.is_empty() {
                return Err(WorkspaceError::EmptyItemId);
            }
            if !seen_item_ids.insert(item_id) {
                return Err(WorkspaceError::DuplicateItemId(item_id.to_owned()));
            }
            let rect = item.rect();
            if !rect.fits_in(max_cols, max_rows) {
                return Err(WorkspaceError::ItemOutOfBounds {
                    id: item_id.to_owned(),
                    rect,
                });
            }
            for other in self.items.iter().skip(idx + 1) {
                if rect.overlaps(other.rect()) {
                    return Err(WorkspaceError::ItemOverlap {
                        first: item_id.to_owned(),
                        second: other.id().to_owned(),
                    });
                }
            }

            if let CanvasItem::Group {
                tab_ids,
                active_tab_id,
                ..
            } = item
            {
                if tab_ids.len() < 2 {
                    return Err(WorkspaceError::GroupTooFewTabs(item_id.to_owned()));
                }
                if !tab_ids.contains(active_tab_id) {
                    return Err(WorkspaceError::InvalidActiveTab(item_id.to_owned()));
                }
            }

            for tab_id in item.tab_ids() {
                if tab_id.is_empty() {
                    return Err(WorkspaceError::EmptyPlacedTab(item_id.to_owned()));
                }
                if !self.tabs.contains_key(tab_id) {
                    return Err(WorkspaceError::MissingTabRecord(tab_id.clone()));
                }
                if !placed_tabs.insert(tab_id.as_str()) {
                    return Err(WorkspaceError::DuplicatePlacedTab(tab_id.clone()));
                }
            }
        }

        for id in self.tabs.keys() {
            if !placed_tabs.contains(id.as_str()) {
                return Err(WorkspaceError::UnplacedTab(id.clone()));
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(width: i64, height: i64) -> WindowBounds {
        WindowBounds {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn assert_invalid(token: &str, mutate: impl FnOnce(&mut WorkspaceState)) {
        let mut state = WorkspaceState::default();
        mutate(&mut state);
        let err = state.validate().expect_err(token).to_string();
        assert!(err.contains(token), "{err}");
    }

    #[test]
    fn default_workspace_matches_classic_workbench_and_validates() {
        let state = WorkspaceState::default();
        assert_eq!(
            state,
            WorkspaceState::from_preset(LayoutPresetId::ClassicWorkbench)
        );
        assert_eq!(state.resize_mode, CanvasResizeMode::FollowNoOverflow);
        assert!(state.fixed_canvas_size.is_none());
        assert_eq!(state.items.len(), 3);
        assert_eq!(state.tabs.len(), 4);
        assert!(state.validate().is_ok());
        assert_eq!(
            state
                .find_tab_by_run_id("library", "main")
                .map(|t| t.id.as_str()),
            Some("tab-library-main")
        );
        assert!(state.has_run_id("chat", "new"));
        assert!(!state.has_run_id("chat", "session:99"));
    }

    #[test]
    fn legacy_dock_json_does_not_parse() {
        let legacy = r#"{
            "docks": {
                "left": {"open":false,"size":300,"root":null,"activeGroupId":null},
                "right": {"open":true,"size":360,"root":null,"activeGroupId":null},
                "bottom": {"open":false,"size":240,"root":null,"activeGroupId":null}
            },
            "tabs": {},
            "popouts": {}
        }"#;
        assert!(serde_json::from_str::<WorkspaceState>(legacy).is_err());
    }

    #[test]
    fn validate_rejects_every_broken_invariant() {
        assert_invalid("fixed canvas size", |state| {
            state.fixed_canvas_size = Some(CanvasSizePx {
                width: 359,
                height: 220,
            });
        });
        assert_invalid("fixed canvas size", |state| {
            state.fixed_canvas_size = Some(CanvasSizePx {
                width: 360,
                height: 219,
            });
        });
        assert_invalid("window bounds", |state| {
            state.main_window_bounds = Some(bounds(319, 260));
        });
        assert_invalid("window bounds", |state| {
            state.main_window_bounds = Some(bounds(320, 259));
        });
        assert_invalid("active_worklist_id", |state| {
            state.active_worklist_id = Some(0);
        });
        assert_invalid("active_worklist_id", |state| {
            state.active_worklist_id = Some(-4);
        });
        assert_invalid("empty tab key", |state| {
            let tab = state.tabs.values().next().unwrap().clone();
            state.tabs.insert(String::new(), tab);
        });
        assert_invalid("tab id mismatch", |state| {
            state.tabs.get_mut("tab-library-main").unwrap().id = "other".to_owned();
        });
        assert_invalid("empty plugin id", |state| {
            state
                .tabs
                .get_mut("tab-library-main")
                .unwrap()
                .plugin
                .clear();
        });
        assert_invalid("empty run_id", |state| {
            state
                .tabs
                .get_mut("tab-library-main")
                .unwrap()
                .run_id
                .clear();
        });
        assert_invalid("duplicate run_id", |state| {
            let chat = state.tabs.get_mut("tab-chat-new").unwrap();
            chat.plugin = "library".to_owned();
            chat.run_id = "main".to_owned();
        });
        assert_invalid("empty canvas item id", |state| {
            *match &mut state.items[0] {
                CanvasItem::Block { id, .. } | CanvasItem::Group { id, .. } => id,
            } = String::new();
        });
        assert_invalid("duplicate canvas item id", |state| {
            let first_id = state.items[0].id().to_owned();
            *match &mut state.items[2] {
                CanvasItem::Block { id, .. } | CanvasItem::Group { id, .. } => id,
            } = first_id;
        });
        assert_invalid("out of grid bounds", |state| {
            *state.items[0].rect_mut() = GridRect::new(40, 0, 16, 28);
        });
        assert_invalid("overlap", |state| {
            *state.items[0].rect_mut() = GridRect::new(0, 0, 36, 28);
        });
        assert_invalid("at least two tabs", |state| {
            let CanvasItem::Group { tab_ids, .. } = &mut state.items[1] else {
                panic!("expected group");
            };
            tab_ids.pop();
        });
        assert_invalid("active tab", |state| {
            let CanvasItem::Group { active_tab_id, .. } = &mut state.items[1] else {
                panic!("expected group");
            };
            *active_tab_id = "missing".to_owned();
        });
        assert_invalid("missing tab record", |state| {
            state.tabs.remove("tab-player-live");
        });
        assert_invalid("placed more than once", |state| {
            let CanvasItem::Group { tab_ids, .. } = &mut state.items[1] else {
                panic!("expected group");
            };
            tab_ids.push("tab-player-live".to_owned());
        });
        assert_invalid("has no canvas item", |state| {
            state.items.pop();
        });
    }

    #[test]
    fn fixed_scroll_allows_192x128_and_rejects_beyond() {
        let mut ws = WorkspaceState::from_preset(LayoutPresetId::PureListening);
        ws.resize_mode = CanvasResizeMode::FixedScroll;
        ws.fixed_canvas_size = Some(CanvasSizePx {
            width: 360,
            height: 220,
        });
        *ws.items[3].rect_mut() = GridRect::new(60, 36, 20, 12);
        assert!(ws.validate().is_ok());

        *ws.items[3].rect_mut() = GridRect::new(186, 124, 10, 6);
        assert!(matches!(
            ws.validate(),
            Err(WorkspaceError::ItemOutOfBounds { .. })
        ));
    }

    #[test]
    fn legacy_24x16_workspace_migrates_to_48x32_on_deserialize() {
        let legacy_json = serde_json::json!({
            "resizeMode": "follow-no-overflow",
            "items": [
                {
                    "type": "block",
                    "id": "lib",
                    "tabId": "tab-library-main",
                    "rect": { "col": 0, "row": 0, "colSpan": 16, "rowSpan": 14 }
                },
                {
                    "type": "block",
                    "id": "player",
                    "tabId": "tab-player-live",
                    "rect": { "col": 0, "row": 14, "colSpan": 24, "rowSpan": 2 }
                }
            ],
            "tabs": {
                "tab-library-main": { "id": "tab-library-main", "plugin": "library", "runId": "main", "state": {} },
                "tab-player-live": { "id": "tab-player-live", "plugin": "player", "runId": "live", "state": {} }
            }
        });
        let migrated: WorkspaceState =
            serde_json::from_value(legacy_json).expect("deserialize legacy 24x16 workspace");
        assert_eq!(migrated.grid_version, CURRENT_GRID_VERSION);
        assert_eq!(migrated.items[0].rect(), GridRect::new(0, 0, 32, 28));
        assert_eq!(migrated.items[1].rect(), GridRect::new(0, 28, 48, 4));
        assert!(migrated.validate().is_ok());
    }

    #[test]
    fn normalize_unwraps_one_tab_group_and_drops_empty_items() {
        let mut ws = WorkspaceState::default();
        ws.items.push(CanvasItem::Group {
            id: "empty-group".to_owned(),
            tab_ids: Vec::new(),
            active_tab_id: String::new(),
            rect: GridRect::new(0, 0, 4, 4),
        });
        if let CanvasItem::Group { tab_ids, .. } = &mut ws.items[1] {
            tab_ids.pop();
        }
        ws.tabs.remove("tab-chat-new");

        ws.normalize();
        assert_eq!(ws.items.len(), 3);
        assert!(matches!(
            &ws.items[1],
            CanvasItem::Block { id, tab_id, .. } if id == "preset-classic-right" && tab_id == "tab-lyrics-live"
        ));
        assert!(ws.validate().is_ok());
    }

    #[test]
    fn lenient_deserialize_succeeds_before_validate_rejects() {
        let mut value = serde_json::to_value(WorkspaceState::default()).unwrap();
        value["items"][0]["rect"]["colSpan"] = serde_json::json!(99);
        let state: WorkspaceState = serde_json::from_value(value).expect("lenient deserialize");
        assert_eq!(state.items[0].rect().col_span, 99);
        assert!(state.validate().is_err());
    }
}
