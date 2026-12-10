use crate::{
    CURRENT_GRID_VERSION, CanvasItem, CanvasResizeMode, GridRect, LayoutPresetId, TabRecord,
    WorkspaceState,
};
use serde_json::json;
use std::collections::BTreeMap;

fn make_tab(id: &str, plugin: &str, run_id: &str) -> (String, TabRecord) {
    (
        id.to_owned(),
        TabRecord {
            id: id.to_owned(),
            plugin: plugin.to_owned(),
            run_id: run_id.to_owned(),
            title: None,
            state: json!({}),
        },
    )
}

fn block(id: &str, tab_id: &str, col: u16, row: u16, col_span: u16, row_span: u16) -> CanvasItem {
    CanvasItem::Block {
        id: id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: GridRect::new(col, row, col_span, row_span),
    }
}

pub fn build_preset_workspace(preset: LayoutPresetId) -> WorkspaceState {
    match preset {
        LayoutPresetId::ClassicWorkbench => WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: vec![
                block("preset-classic-library", "tab-library-main", 0, 0, 32, 28),
                CanvasItem::Group {
                    id: "preset-classic-right".to_owned(),
                    tab_ids: vec!["tab-lyrics-live".to_owned(), "tab-chat-new".to_owned()],
                    active_tab_id: "tab-lyrics-live".to_owned(),
                    rect: GridRect::new(32, 0, 16, 28),
                },
                block("preset-classic-player", "tab-player-live", 0, 28, 48, 4),
            ],
            tabs: BTreeMap::from([
                make_tab("tab-library-main", "library", "main"),
                make_tab("tab-lyrics-live", "lyrics.live", "live"),
                make_tab("tab-chat-new", "chat", "new"),
                make_tab("tab-player-live", "player", "live"),
            ]),
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: CURRENT_GRID_VERSION,
        },
        LayoutPresetId::PureListening => WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: vec![
                block("preset-pure-player", "tab-player-live", 0, 0, 18, 24),
                block("preset-pure-lyrics", "tab-lyrics-live", 18, 0, 30, 24),
                block("preset-pure-spectrum", "tab-spectrum-live", 0, 24, 34, 8),
                block("preset-pure-peak", "tab-peak-meter-live", 34, 24, 14, 8),
            ],
            tabs: BTreeMap::from([
                make_tab("tab-player-live", "player", "live"),
                make_tab("tab-lyrics-live", "lyrics.live", "live"),
                make_tab("tab-spectrum-live", "spectrum", "live"),
                make_tab("tab-peak-meter-live", "peak-meter", "live"),
            ]),
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: CURRENT_GRID_VERSION,
        },
        LayoutPresetId::AcousticMastering => WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: vec![
                block("preset-master-player", "tab-player-live", 0, 0, 48, 4),
                block("preset-master-library", "tab-library-main", 0, 4, 28, 20),
                block(
                    "preset-master-spectrogram",
                    "tab-spectrogram-live",
                    28,
                    4,
                    20,
                    20,
                ),
                block("preset-master-spectrum", "tab-spectrum-live", 0, 24, 18, 8),
                block(
                    "preset-master-oscilloscope",
                    "tab-oscilloscope-live",
                    18,
                    24,
                    16,
                    8,
                ),
                block("preset-master-peak", "tab-peak-meter-live", 34, 24, 14, 8),
            ],
            tabs: BTreeMap::from([
                make_tab("tab-player-live", "player", "live"),
                make_tab("tab-library-main", "library", "main"),
                make_tab("tab-spectrogram-live", "spectrogram.live", "live"),
                make_tab("tab-spectrum-live", "spectrum", "live"),
                make_tab("tab-oscilloscope-live", "oscilloscope", "live"),
                make_tab("tab-peak-meter-live", "peak-meter", "live"),
            ]),
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: CURRENT_GRID_VERSION,
        },
        LayoutPresetId::Blank => WorkspaceState {
            resize_mode: CanvasResizeMode::FollowNoOverflow,
            fixed_canvas_size: None,
            items: Vec::new(),
            tabs: BTreeMap::new(),
            active_worklist_id: None,
            main_window_bounds: None,
            grid_version: CURRENT_GRID_VERSION,
        },
    }
}
